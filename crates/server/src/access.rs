//! Which Tailscale devices may use the HTTP endpoint (`[access]` in the
//! config): every request on the port is checked, whatever its route.
//!
//! This machine always passes, over loopback or its own Tailscale address, so
//! local callers (Marvin, this host's agents) need no entry. Anyone else is
//! looked up in the local tailscaled, which knows the device behind an address
//! by a stable ID. In `log` mode a device outside the list is logged and let
//! through; in `enforce` it gets a 403, as does one tailscaled can't identify.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use switchyard_core::config::{self, AccessMode, Config};

/// Overrides `[access] mode`, to get back to `log` without a deployment.
const MODE_VAR: &str = "SWITCHYARD_ACCESS_MODE";

/// tailscaled's local API socket on Linux.
const TAILSCALED: &str = "/run/tailscale/tailscaled.sock";

/// The longest a request waits on each step of a lookup.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(1);

/// How long an identified device is remembered.
const KNOWN_FOR: Duration = Duration::from_mins(5);

/// How long to wait before asking again about an address that has no answer.
const RETRY_AFTER: Duration = Duration::from_secs(10);

/// How long the same device, route and reason stays out of the log.
const QUIET_FOR: Duration = Duration::from_hours(1);

/// The routes the log names. Others share one label, so a caller can't fill
/// the log (or write to it) by making up paths.
const ROUTES: &[&str] = &["/mcp", "/api/snapshot", "/api/subscribe", "/api/rpc"];

#[derive(Debug, Clone, PartialEq)]
struct Device {
    id: String,
    name: String,
}

/// The device at an address; Ok(None) when tailscaled knows of none.
type Lookup = fn(IpAddr) -> Result<Option<Device>, String>;

struct Cached {
    device: Result<Device, String>,
    until: Instant,
}

pub struct Access {
    mode: AccessMode,
    /// Device names by stable ID.
    allowed: HashMap<String, String>,
    lookup: Lookup,
    cache: Mutex<HashMap<IpAddr, Cached>>,
    /// When each address, route and "was it identified" was last logged.
    logged: Mutex<HashMap<(IpAddr, &'static str, bool), Instant>>,
}

/// The config `read` gave, or the defaults when it failed. A missing file has
/// no device list, but one at `path` that can't be used may have had one, so
/// then only this machine is let in.
pub fn config_or_closed(read: Result<Config, String>, path: &Path) -> Config {
    read.unwrap_or_else(|e| {
        let mut cfg = Config::default();
        // Not `exists`, which misses a link to a file that's gone.
        let missing = path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
        if missing {
            crate::log(&format!("{e}; using the defaults"));
        } else {
            cfg.access.mode = AccessMode::Enforce;
            crate::log(&format!(
                "access: the config can't be used, so only this machine gets in until \
                 it's fixed, or {MODE_VAR}=log is set, and the server restarted: {e}"
            ));
        }
        cfg
    })
}

impl Default for Access {
    fn default() -> Self {
        Self::new(&config::Access::default(), whois)
    }
}

impl Access {
    /// The configured list, in the mode `SWITCHYARD_ACCESS_MODE` or else the
    /// config gives.
    pub fn from_config(cfg: &config::Access) -> Self {
        let mut access = Self::new(cfg, whois);
        access.override_mode(std::env::var(MODE_VAR).ok().as_deref());
        crate::log(&format!(
            "access: mode {:?}, {} devices listed",
            access.mode,
            access.allowed.len()
        ));
        access
    }

    fn override_mode(&mut self, value: Option<&str>) {
        let Some(value) = value else { return };
        match AccessMode::parse(value) {
            Some(mode) => self.mode = mode,
            None => crate::log(&format!("access: ignoring {MODE_VAR}={value:?}")),
        }
    }

    fn new(cfg: &config::Access, lookup: Lookup) -> Self {
        Self {
            mode: cfg.mode,
            allowed: cfg
                .devices
                .iter()
                .map(|(name, id)| (id.clone(), name.clone()))
                .collect(),
            lookup,
            cache: Mutex::default(),
            logged: Mutex::default(),
        }
    }

    /// Whether to answer a request for `path` from `peer`, received on this
    /// machine's address `local`. Logs a caller outside the list.
    pub fn admits(&self, peer: IpAddr, local: IpAddr, path: &str) -> bool {
        let (admitted, line) = self.check(peer, local, path, Instant::now());
        if let Some(line) = line {
            crate::log(&line);
        }
        admitted
    }

    fn check(
        &self,
        peer: IpAddr,
        local: IpAddr,
        path: &str,
        now: Instant,
    ) -> (bool, Option<String>) {
        let (peer, local) = (peer.to_canonical(), local.to_canonical());
        if self.mode == AccessMode::Off || peer.is_loopback() || peer == local {
            return (true, None);
        }
        let device = self.device(peer, now);
        if device
            .as_ref()
            .is_ok_and(|d| self.allowed.contains_key(&d.id))
        {
            return (true, None);
        }
        let admitted = self.mode == AccessMode::Log;
        let route = ROUTES
            .iter()
            .find(|r| **r == path)
            .copied()
            .unwrap_or("an unknown path");
        if !self.log_due((peer, route, device.is_ok()), now) {
            return (admitted, None);
        }
        let verb = if admitted { "would refuse" } else { "refused" };
        let line = match device {
            Ok(Device { id, name }) => {
                format!("access: {verb} {name} ({id}, {peer}) on {route}: not in the device list")
            }
            Err(e) => {
                format!("access: {verb} {peer} on {route}: Tailscale can't identify it ({e})")
            }
        };
        (admitted, Some(line))
    }

    fn log_due(&self, key: (IpAddr, &'static str, bool), now: Instant) -> bool {
        let mut logged = self.logged.lock().unwrap_or_else(PoisonError::into_inner);
        if logged
            .get(&key)
            .is_some_and(|at| now.duration_since(*at) < QUIET_FOR)
        {
            return false;
        }
        logged.insert(key, now);
        true
    }

    /// The device at `ip`, remembered for a while. While tailscaled doesn't
    /// answer, a device already identified stays identified.
    fn device(&self, ip: IpAddr, now: Instant) -> Result<Device, String> {
        let lock = || self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(c) = lock().get(&ip).filter(|c| now < c.until) {
            return c.device.clone();
        }
        // Not under the lock, so a slow lookup holds up only this caller.
        let found = (self.lookup)(ip);
        let mut cache = lock();
        let (device, ttl) = match found {
            Ok(Some(device)) => (Ok(device), KNOWN_FOR),
            Ok(None) => (Err("no such device".to_string()), RETRY_AFTER),
            Err(e) => {
                let known = cache.get(&ip).and_then(|c| c.device.clone().ok());
                (known.ok_or(e), RETRY_AFTER)
            }
        };
        cache.insert(
            ip,
            Cached {
                device: device.clone(),
                until: now + ttl,
            },
        );
        device
    }
}

/// Ask the local tailscaled whose address `ip` is.
fn whois(ip: IpAddr) -> Result<Option<Device>, String> {
    let ask = || -> io::Result<String> {
        let mut stream = UnixStream::connect(TAILSCALED)?;
        stream.set_read_timeout(Some(LOOKUP_TIMEOUT))?;
        stream.set_write_timeout(Some(LOOKUP_TIMEOUT))?;
        // HTTP/1.0, for a plain body ended by the close.
        write!(
            stream,
            "GET /localapi/v0/whois?addr={} HTTP/1.0\r\nHost: local-tailscaled.sock\r\n\r\n",
            SocketAddr::new(ip, 1)
        )?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply)?;
        Ok(reply)
    };
    parse_whois(&ask().map_err(|e| format!("tailscaled: {e}"))?)
}

fn parse_whois(reply: &str) -> Result<Option<Device>, String> {
    let (head, body) = reply
        .split_once("\r\n\r\n")
        .ok_or("tailscaled: incomplete reply")?;
    match head.split_whitespace().nth(1) {
        Some("200") => {}
        Some("404") => return Ok(None),
        status => return Err(format!("tailscaled: status {}", status.unwrap_or("?"))),
    }
    let body: Value = serde_json::from_str(body).map_err(|e| format!("tailscaled: {e}"))?;
    let node = &body["Node"];
    let id = node["StableID"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("tailscaled: no device ID")?;
    Ok(Some(Device {
        id: id.to_string(),
        name: node["ComputedName"].as_str().unwrap_or("?").to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const LOCAL: &str = "100.64.0.1";
    const MAC: &str = "100.64.0.2";
    const NAS: &str = "100.64.0.3";
    const STRANGER: &str = "100.64.0.4";

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn fake(addr: IpAddr) -> Result<Option<Device>, String> {
        let device = |id: &str, name: &str| {
            Ok(Some(Device {
                id: id.into(),
                name: name.into(),
            }))
        };
        match addr.to_string().as_str() {
            MAC => device("nMac", "mac"),
            NAS => device("nNas", "nas"),
            STRANGER => Ok(None),
            _ => Err("down".into()),
        }
    }

    fn access(mode: AccessMode, lookup: Lookup) -> Access {
        let devices = HashMap::from([("mac".to_string(), "nMac".to_string())]);
        Access::new(&config::Access { mode, devices }, lookup)
    }

    fn check(a: &Access, peer: &str, path: &str) -> (bool, Option<String>) {
        a.check(ip(peer), ip(LOCAL), path, Instant::now())
    }

    #[test]
    fn this_machine_and_listed_devices_pass_in_every_mode() {
        for mode in [AccessMode::Off, AccessMode::Log, AccessMode::Enforce] {
            let a = access(mode, fake);
            for peer in ["127.0.0.1", "::ffff:127.0.0.1", LOCAL, MAC] {
                assert_eq!(check(&a, peer, "/mcp"), (true, None), "{mode:?} {peer}");
            }
        }
    }

    #[test]
    fn an_unlisted_or_unidentified_caller_is_refused_only_when_enforcing() {
        // STRANGER is unknown to tailscaled; for 100.64.0.5 it doesn't answer.
        for (peer, who) in [
            (NAS, "nas (nNas, 100.64.0.3)"),
            (STRANGER, STRANGER),
            ("100.64.0.5", "100.64.0.5"),
        ] {
            let off = access(AccessMode::Off, fake);
            assert_eq!(check(&off, peer, "/mcp"), (true, None));
            for (mode, admitted, verb) in [
                (AccessMode::Log, true, "would refuse"),
                (AccessMode::Enforce, false, "refused"),
            ] {
                let (ok, line) = check(&access(mode, fake), peer, "/api/rpc");
                assert_eq!(ok, admitted, "{mode:?} {peer}");
                let line = line.unwrap();
                let start = format!("access: {verb} {who} on /api/rpc: ");
                assert!(line.starts_with(&start), "{line}");
            }
        }
    }

    #[test]
    fn an_unusable_config_admits_only_this_machine_until_overridden() {
        let broken = || Err("bad TOML".to_string());
        // A directory stands in for a file that's there but can't be used.
        let cfg = config_or_closed(broken(), &std::env::temp_dir());
        let mut a = Access::new(&cfg.access, fake);
        assert!(check(&a, "127.0.0.1", "/mcp").0 && check(&a, LOCAL, "/mcp").0);
        assert!(!check(&a, MAC, "/mcp").0);
        a.override_mode(Some("log"));
        assert!(check(&a, MAC, "/mcp").0);

        let cfg = config_or_closed(broken(), Path::new("/nonexistent/config.toml"));
        assert_eq!(cfg.access.mode, AccessMode::Off);
    }

    #[test]
    fn repeats_stay_out_of_the_log_and_made_up_paths_count_as_one() {
        let a = access(AccessMode::Log, fake);
        let now = Instant::now();
        let line = |path: &str, at| a.check(ip(NAS), ip(LOCAL), path, at).1;
        assert!(line("/mcp", now).is_some());
        assert!(line("/mcp", now).is_none());
        assert!(
            line("/x\u{1b}[2J", now)
                .unwrap()
                .contains("an unknown path")
        );
        assert!(line("/y", now).is_none());
        assert!(line("/mcp", now + QUIET_FOR).is_some());
    }

    #[test]
    fn lookups_are_cached_and_outlive_a_tailscaled_outage() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn once(addr: IpAddr) -> Result<Option<Device>, String> {
            match CALLS.fetch_add(1, Ordering::Relaxed) {
                0 => fake(addr),
                _ => Err("down".into()),
            }
        }
        let a = access(AccessMode::Enforce, once);
        let now = Instant::now();
        let admitted = |at| a.check(ip(MAC), ip(LOCAL), "/mcp", at).0;
        assert!(admitted(now) && admitted(now));
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
        assert!(admitted(now + KNOWN_FOR));
        assert_eq!(CALLS.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn reads_tailscaled_replies() {
        let ok = "HTTP/1.0 200 OK\r\nA: b\r\n\r\n{\"Node\":{\"StableID\":\"n1\",\"ComputedName\":\"mac\"}}";
        assert_eq!(parse_whois(ok).unwrap().unwrap().id, "n1");
        assert_eq!(
            parse_whois("HTTP/1.0 404 Not Found\r\n\r\nno match"),
            Ok(None)
        );
        assert!(parse_whois("HTTP/1.0 500 Oops\r\n\r\n").is_err());
        assert!(parse_whois("HTTP/1.0 200 OK\r\n\r\n{}").is_err());
    }
}
