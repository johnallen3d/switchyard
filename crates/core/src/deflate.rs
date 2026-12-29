//! Compression for the control plane's HTTP API (see `server`), which a
//! client asks for with `Accept-Encoding: deflate` (zlib's format, as HTTP
//! means it). The local socket never uses it.

use std::io::{self, BufRead, Read, Write};

use flate2::write::ZlibEncoder;
use flate2::{Compression, Decompress, FlushDecompress, Status};

/// A writer that compresses into `out`. Flushing sends everything written so
/// far in a form the other end can read at once.
pub fn writer<W: Write>(out: W) -> ZlibEncoder<W> {
    ZlibEncoder::new(out, Compression::default())
}

/// `body` compressed.
///
/// # Errors
///
/// Never in practice: it writes to memory.
pub fn compress(body: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = writer(Vec::new());
    out.write_all(body)?;
    out.finish()
}

/// Reads what `writer` or `compress` wrote. Unlike flate2's own readers, it
/// never waits for more input while it still has output to give: on a stream,
/// that would hold an update back until the next one.
pub struct Inflate<R> {
    inner: R,
    state: Decompress,
    /// The last read filled its buffer, so there may be more output already.
    more: bool,
}

impl<R: BufRead> Inflate<R> {
    pub fn new(inner: R) -> Self {
        Inflate {
            inner,
            state: Decompress::new(true),
            more: false,
        }
    }
}

impl<R: BufRead> Read for Inflate<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let input = if self.more {
                &[]
            } else {
                self.inner.fill_buf()?
            };
            let ended = !self.more && input.is_empty();
            let (total_in, total_out) = (self.state.total_in(), self.state.total_out());
            let status = self
                .state
                .decompress(input, out, FlushDecompress::None)
                .map_err(io::Error::other)?;
            let size = |n: u64| usize::try_from(n).map_err(io::Error::other);
            let used = size(self.state.total_in() - total_in)?;
            let read = size(self.state.total_out() - total_out)?;
            self.inner.consume(used);
            self.more = read == out.len();
            if read > 0 || ended || status == Status::StreamEnd {
                return Ok(read);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    #[test]
    fn a_flushed_line_arrives_whole_before_the_next_is_written() {
        let (tx, rx) = UnixStream::pair().unwrap();
        // A read that waits for more fails instead.
        rx.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut out = writer(tx);
        let mut lines = BufReader::new(Inflate::new(BufReader::new(rx))).lines();
        // Short, and compressing so well that much output follows no input.
        for line in ["a".to_string(), "x".repeat(300_000), String::new()] {
            writeln!(out, "{line}").unwrap();
            out.flush().unwrap();
            assert_eq!(lines.next().unwrap().unwrap(), line);
        }
        out.finish().unwrap();
        assert!(lines.next().is_none());
    }
}
