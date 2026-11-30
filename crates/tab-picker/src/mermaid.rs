//! Render fenced Mermaid diagrams as Unicode box-drawing lines styled with
//! Switchyard's palette, fitting the preview's column width.
//!
//! Uses `merman`'s headless terminal renderer (`ascii` + `all-diagrams`),
//! trying truecolor layout first and falling back to `merman`'s narrow
//! typed fallback when a diagram is wider than the pane. Invalid or
//! incomplete diagrams (such as while an agent is still streaming one)
//! return `None` so `preview::markdown` shows the raw code block instead.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use merman::ascii::{
    AsciiColorMode, AsciiColorTheme, AsciiLayoutProfile, AsciiRenderOptions, AsciiRgb,
    AsciiTerminalPalette, AsciiViewportPolicy, OverflowPolicy,
};
use merman::{AsciiRequest, OperationControl, RenderError, RenderOutput, RenderRequest, Renderer};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use switchyard_ui::Palette;
use switchyard_ui::draw::str_width;

/// Minimum usable columns inside a diagram band before giving up and
/// letting the raw code block wrap instead.
const MIN_INNER_WIDTH: usize = 8;

/// Maximum cached diagram renders (keyed by source, width, and palette).
const CACHE_LIMIT: usize = 64;

type PaletteKey = [(u8, u8, u8); 5];
type CacheKey = (String, usize, PaletteKey);

#[derive(Default)]
struct Cache {
    entries: HashMap<CacheKey, Option<Vec<Line<'static>>>>,
    order: VecDeque<CacheKey>,
}

impl Cache {
    fn get(&self, key: &CacheKey) -> Option<&Option<Vec<Line<'static>>>> {
        self.entries.get(key)
    }

    fn insert(&mut self, key: CacheKey, value: Option<Vec<Line<'static>>>) {
        if let Some(slot) = self.entries.get_mut(&key) {
            *slot = value;
            return;
        }
        while self.entries.len() >= CACHE_LIMIT {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

/// Render `source` as styled lines filling a `p.surface` band `width`
/// columns wide (one column of padding either side). Returns `None` when
/// `source` cannot be parsed or rendered within `width`, so the caller can
/// fall back to showing the raw fenced code block.
pub(crate) fn render(source: &str, width: usize, p: &Palette) -> Option<Vec<Line<'static>>> {
    let inner = width.saturating_sub(2);
    if source.trim().is_empty() || inner < MIN_INNER_WIDTH {
        return None;
    }
    let key = (source.to_string(), width, palette_key(p));
    if let Ok(guard) = cache().lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }
    let rendered = render_uncached(source, width, inner, p);
    if let Ok(mut guard) = cache().lock() {
        guard.insert(key, rendered.clone());
    }
    rendered
}

fn render_uncached(
    source: &str,
    width: usize,
    inner: usize,
    p: &Palette,
) -> Option<Vec<Line<'static>>> {
    let renderer = Renderer::new();
    let theme = color_theme(p);
    let viewport_strict =
        AsciiViewportPolicy::with_max_width(inner).overflow(OverflowPolicy::Error);

    // 1. Try truecolor Unicode layout, preferring Auto -> Canonical -> Compact.
    let truecolor_profiles = [
        AsciiLayoutProfile::Auto,
        AsciiLayoutProfile::Canonical,
        AsciiLayoutProfile::Compact,
    ];
    for profile in truecolor_profiles {
        let options = AsciiRenderOptions::unicode()
            .with_layout_profile(profile)
            .with_color_mode(AsciiColorMode::TrueColor)
            .with_color_theme(theme);
        match render_once(&renderer, source, options, viewport_strict) {
            Ok(Some(text)) => return format_band(&text, width, inner, p, true),
            Err(RenderError::Ascii(_)) => {}
            Ok(None) | Err(_) => return None,
        }
    }

    // 2. Diagram is wider than `inner`: use merman's narrow typed fallback
    //    (only admitted in Plain mode) and tint its glyphs with the palette.
    let options = AsciiRenderOptions::unicode()
        .with_layout_profile(AsciiLayoutProfile::Canonical)
        .with_color_mode(AsciiColorMode::Plain);
    let viewport_fallback =
        AsciiViewportPolicy::with_max_width(inner).overflow(OverflowPolicy::Fallback);
    match render_once(&renderer, source, options, viewport_fallback) {
        Ok(Some(text)) => format_band(&text, width, inner, p, false),
        Ok(None) | Err(_) => None,
    }
}

fn render_once(
    renderer: &Renderer,
    source: &str,
    options: AsciiRenderOptions,
    viewport: AsciiViewportPolicy,
) -> Result<Option<String>, RenderError> {
    let request = AsciiRequest {
        options,
        viewport,
        ..Default::default()
    };
    let output = renderer.render(RenderRequest::ascii(
        source,
        OperationControl::new(),
        request,
    ))?;
    match output {
        RenderOutput::Ascii(Some(report)) => Ok(Some(report.text)),
        _ => Ok(None),
    }
}

/// Convert rendered diagram lines into full-width `p.surface` band rows.
fn format_band(
    text: &str,
    width: usize,
    inner: usize,
    p: &Palette,
    ansi: bool,
) -> Option<Vec<Line<'static>>> {
    let mut raw: Vec<&str> = text.lines().collect();
    while raw.first().is_some_and(|l| strip_ansi(l).trim().is_empty()) {
        raw.remove(0);
    }
    while raw.last().is_some_and(|l| strip_ansi(l).trim().is_empty()) {
        raw.pop();
    }
    if raw.is_empty() {
        return None;
    }

    let bg = p.surface;
    let mut out = Vec::with_capacity(raw.len());
    for line in raw {
        let mut spans = if ansi {
            parse_ansi_line(line, p.text, bg)
        } else {
            tint_plain_line(line, p, bg)
        };
        clip_spans(&mut spans, inner);
        let used: usize = spans.iter().map(|s| str_width(&s.content)).sum();
        let pad_right = width.saturating_sub(used + 1);
        let pad_style = Style::new().bg(bg);
        let mut row = Vec::with_capacity(spans.len() + 2);
        row.push(Span::styled(" ", pad_style));
        row.extend(spans);
        if pad_right > 0 {
            row.push(Span::styled(" ".repeat(pad_right), pad_style));
        }
        out.push(Line::from(row));
    }
    Some(out)
}

fn rgb(c: Color, fallback: (u8, u8, u8)) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => fallback,
    }
}

fn palette_key(p: &Palette) -> PaletteKey {
    [
        rgb(p.text, (0xe0, 0xde, 0xf4)),
        rgb(p.surface, (0x1f, 0x1d, 0x2e)),
        rgb(p.subtle, (0x90, 0x8c, 0xaa)),
        rgb(p.muted, (0x6e, 0x6a, 0x86)),
        rgb(p.foam, (0x9c, 0xcf, 0xd8)),
    ]
}

fn to_ascii_rgb((r, g, b): (u8, u8, u8)) -> AsciiRgb {
    AsciiRgb::new(r, g, b)
}

fn color_theme(p: &Palette) -> AsciiColorTheme {
    let [text, surface, subtle, muted, foam] = palette_key(p);
    let palette = AsciiTerminalPalette::new(to_ascii_rgb(text), to_ascii_rgb(surface))
        .with_line(to_ascii_rgb(subtle))
        .with_accent(to_ascii_rgb(foam))
        .with_muted(to_ascii_rgb(muted))
        .with_surface(to_ascii_rgb(surface))
        .with_border(to_ascii_rgb(muted));
    AsciiColorTheme::from_terminal_palette(palette)
}

/// Parse truecolor/basic ANSI SGR escapes from one line into styled spans.
fn parse_ansi_line(line: &str, default_fg: Color, bg: Color) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut style = Style::new().fg(default_fg).bg(bg);
    let mut buf = String::new();
    let bytes = line.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'[') {
            if !buf.is_empty() {
                push_span(&mut out, std::mem::take(&mut buf), style);
            }
            i += 2;
            let start = i;
            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() {
                let final_byte = bytes[i];
                let params = &line[start..i];
                i += 1;
                if final_byte == b'm' {
                    apply_sgr(params, &mut style, default_fg, bg);
                }
            }
            continue;
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        buf.push(ch);
        i += ch.len_utf8();
    }

    if !buf.is_empty() {
        push_span(&mut out, buf, style);
    }
    out
}

fn apply_sgr(params: &str, style: &mut Style, ink: Color, surface: Color) {
    if params.is_empty() {
        *style = Style::new().fg(ink).bg(surface);
        return;
    }
    let codes: Vec<u16> = params
        .split(';')
        .map(|s| s.parse::<u16>().unwrap_or(0))
        .collect();
    let mut idx = 0;
    while idx < codes.len() {
        match codes[idx] {
            0 => *style = Style::new().fg(ink).bg(surface),
            1 => *style = style.add_modifier(Modifier::BOLD),
            2 => *style = style.add_modifier(Modifier::DIM),
            3 => *style = style.add_modifier(Modifier::ITALIC),
            4 => *style = style.add_modifier(Modifier::UNDERLINED),
            22 => *style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => *style = style.remove_modifier(Modifier::ITALIC),
            24 => *style = style.remove_modifier(Modifier::UNDERLINED),
            38 if codes.get(idx + 1) == Some(&2) && idx + 4 < codes.len() => {
                let r = u8::try_from(codes[idx + 2]).unwrap_or(0);
                let g = u8::try_from(codes[idx + 3]).unwrap_or(0);
                let b = u8::try_from(codes[idx + 4]).unwrap_or(0);
                *style = style.fg(Color::Rgb(r, g, b));
                idx += 4;
            }
            39 => *style = style.fg(ink),
            48 if codes.get(idx + 1) == Some(&2) && idx + 4 < codes.len() => {
                let r = u8::try_from(codes[idx + 2]).unwrap_or(0);
                let g = u8::try_from(codes[idx + 3]).unwrap_or(0);
                let b = u8::try_from(codes[idx + 4]).unwrap_or(0);
                *style = style.bg(Color::Rgb(r, g, b));
                idx += 4;
            }
            49 => *style = style.bg(surface),
            _ => {}
        }
        idx += 1;
    }
}

/// Tint a plain (non-ANSI) fallback diagram line using Switchyard's palette.
fn tint_plain_line(line: &str, p: &Palette, bg: Color) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = Vec::new();
    for ch in line.chars() {
        let fg = if is_arrow(ch) {
            p.foam
        } else if is_box_drawing(ch) {
            p.muted
        } else {
            p.text
        };
        let style = Style::new().fg(fg).bg(bg);
        match out.last_mut() {
            Some(last) if last.style == style => last.content.to_mut().push(ch),
            _ => out.push(Span::styled(ch.to_string(), style)),
        }
    }
    out
}

fn is_box_drawing(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{257f}')
}

fn is_arrow(ch: char) -> bool {
    matches!(
        ch,
        '▲' | '▼'
            | '◄'
            | '►'
            | '◀'
            | '▶'
            | '△'
            | '▽'
            | '◁'
            | '▷'
            | '↑'
            | '↓'
            | '←'
            | '→'
            | '◆'
            | '◇'
    )
}

fn push_span(out: &mut Vec<Span<'static>>, text: String, style: Style) {
    match out.last_mut() {
        Some(last) if last.style == style => last.content.to_mut().push_str(&text),
        _ => out.push(Span::styled(text, style)),
    }
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'[') {
            i += 2;
            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Clip `spans` in place so their combined display width never exceeds `limit`.
fn clip_spans(spans: &mut Vec<Span<'static>>, limit: usize) {
    let mut used = 0;
    let mut keep = 0;
    for span in spans.iter_mut() {
        let w = str_width(&span.content);
        if used + w <= limit {
            used += w;
            keep += 1;
            continue;
        }
        let mut clipped = String::new();
        for ch in span.content.chars() {
            let cw = str_width(ch.encode_utf8(&mut [0; 4]));
            if used + cw > limit {
                break;
            }
            clipped.push(ch);
            used += cw;
        }
        if !clipped.is_empty() {
            span.content = clipped.into();
            keep += 1;
        }
        break;
    }
    spans.truncate(keep);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn renders_flowchart_within_width_without_ansi_leaks() {
        let p = Palette::load();
        let src = "flowchart LR\n  A[Start] --> B[Done]";
        let lines = render(src, 44, &p).expect("flowchart should render");
        assert!(lines.len() >= 3, "expected box lines, got {lines:?}");
        for line in &lines {
            let text = line_text(line);
            assert!(!text.contains('\x1b'), "ANSI leaked into line: {text:?}");
            assert_eq!(
                str_width(&text),
                44,
                "line should fill band width: {text:?}"
            );
            assert!(
                line.spans.iter().all(|s| s.style.bg.is_some()),
                "every span should carry a background"
            );
        }
        let joined = lines.iter().map(line_text).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("Start"), "{joined}");
        assert!(joined.contains("Done"), "{joined}");
        assert!(
            joined.chars().any(is_box_drawing),
            "expected Unicode box-drawing chars:\n{joined}"
        );
    }

    #[test]
    fn renders_sequence_and_state_diagrams() {
        let p = Palette::load();
        let seq = "sequenceDiagram\n  Alice->>Bob: Hello\n  Bob-->>Alice: Hi";
        let lines = render(seq, 60, &p).expect("sequence diagram should render");
        let joined = lines.iter().map(line_text).collect::<Vec<_>>().join("\n");
        assert!(
            joined.contains("Alice") && joined.contains("Bob"),
            "{joined}"
        );
        assert!(lines.iter().all(|l| str_width(&line_text(l)) == 60));

        let state = "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running";
        let lines = render(state, 50, &p).expect("state diagram should render");
        let joined = lines.iter().map(line_text).collect::<Vec<_>>().join("\n");
        assert!(
            joined.contains("Idle") && joined.contains("Running"),
            "{joined}"
        );
        assert!(lines.iter().all(|l| str_width(&line_text(l)) == 50));
    }

    #[test]
    fn narrow_pane_uses_fallback_and_never_overflows() {
        let p = Palette::load();
        let src = "flowchart LR\n  A[First Service] --> B[Second Service] --> C[Third Service] --> D[Fourth Service]";
        let lines = render(src, 26, &p).expect("narrow flowchart should still render");
        for line in &lines {
            let text = line_text(line);
            assert!(!text.contains('\x1b'));
            assert_eq!(str_width(&text), 26, "overflowed narrow width: {text:?}");
        }
    }

    #[test]
    fn invalid_or_empty_source_returns_none() {
        let p = Palette::load();
        assert!(render("", 40, &p).is_none());
        assert!(render("   \n  ", 40, &p).is_none());
        assert!(render("not a valid mermaid diagram {{{", 40, &p).is_none());
        assert!(render("flowchart LR\n  A --> B", 6, &p).is_none());
    }
}
