//! libghostty-vt behind `Engine`, through the grid-reference API (one cell
//! at a time, which suits an 80x24 serial console).

use crate::engine::{CellInfo, Colour, Engine};
use libghostty_vt::screen::{CellContentTag, CellWide, GridRef};
use libghostty_vt::style::{StyleColor, Underline};
use libghostty_vt::terminal::{Mode, Options, Point, PointCoordinate, ScrollViewport};
use std::sync::{Arc, Mutex};

const MAX_REPLIES: usize = 4096;

/// The crate calls `max_scrollback` lines, but Ghostty takes it as bytes. This
/// keeps over `SCROLLBACK` lines of ordinary text at every width up to 512.
const SCROLLBACK_BYTES: usize = 32 << 20;

pub struct Ghostty {
    term: libghostty_vt::Terminal<'static, 'static>,
    replies: Arc<Mutex<Vec<u8>>>,
}

// The library is not thread safe, but every call comes through the one lock
// that guards the `Terminal`, so a hand-off between threads is sequential.
unsafe impl Send for Ghostty {}

impl Ghostty {
    pub fn new(rows: u16, cols: u16) -> Self {
        let mut term = libghostty_vt::Terminal::new(Options {
            cols: cols.max(1),
            rows: rows.max(1),
            max_scrollback: SCROLLBACK_BYTES,
        })
        // xtask looks for this text in the stripped Android library to tell the engine is in it.
        .expect("ghostty_terminal_new");
        let replies = Arc::new(Mutex::new(Vec::new()));
        let out = replies.clone();
        term.on_pty_write(move |_, data: &[u8]| {
            let mut out = out.lock().unwrap();
            // Replies are drained after every feed; this bounds a flood of queries.
            if out.len() + data.len() <= MAX_REPLIES {
                out.extend_from_slice(data);
            }
        })
        .expect("reply callback");
        Ghostty { term, replies }
    }

    fn at(&self, row: u16, col: u16) -> Option<GridRef<'_>> {
        let (rows, cols) = self.size();
        if row >= rows || col >= cols {
            return None;
        }
        let p = PointCoordinate {
            x: col,
            y: row.into(),
        };
        self.term.grid_ref(Point::Viewport(p)).ok()
    }
}

fn colour(c: StyleColor) -> Colour {
    match c {
        StyleColor::None => Colour::Default,
        StyleColor::Palette(i) => Colour::Idx(i.0),
        StyleColor::Rgb(c) => Colour::Rgb(c.r, c.g, c.b),
    }
}

impl Engine for Ghostty {
    fn feed(&mut self, bytes: &[u8]) {
        self.term.vt_write(bytes);
    }

    fn size(&self) -> (u16, u16) {
        (self.term.rows().unwrap_or(1), self.term.cols().unwrap_or(1))
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        let _ = self.term.resize(cols.max(1), rows.max(1), 0, 0);
    }

    fn cell(&self, row: u16, col: u16) -> Option<CellInfo> {
        let r = self.at(row, col)?;
        let (cell, style) = (r.cell().ok()?, r.style().ok()?);
        let mut buf = ['\0'; 16];
        let n = r.graphemes(&mut buf).unwrap_or(0);
        let bg = match cell.content_tag().ok()? {
            CellContentTag::BgColorPalette => Colour::Idx(cell.bg_color_palette().ok()?.0),
            CellContentTag::BgColorRgb => {
                let c = cell.bg_color_rgb().ok()?;
                Colour::Rgb(c.r, c.g, c.b)
            }
            _ => colour(style.bg_color),
        };
        let wide = cell.wide().ok()?;
        Some(CellInfo {
            text: buf[..n].iter().collect(),
            fg: colour(style.fg_color),
            bg,
            bold: style.bold,
            dim: style.faint,
            italic: style.italic,
            underline: style.underline != Underline::None,
            inverse: style.inverse,
            wide: wide == CellWide::Wide,
            continuation: wide == CellWide::SpacerTail,
        })
    }

    fn cursor(&self) -> (u16, u16) {
        (
            self.term.cursor_y().unwrap_or(0),
            self.term.cursor_x().unwrap_or(0),
        )
    }

    fn cursor_visible(&self) -> bool {
        self.term.is_cursor_visible().unwrap_or(true)
    }

    fn history(&self) -> usize {
        self.term.scrollback_rows().unwrap_or(0)
    }

    fn scrolled(&self) -> usize {
        self.term.scrollbar().map_or(0, |s| {
            s.total.saturating_sub(s.len).saturating_sub(s.offset) as usize
        })
    }

    fn set_scrolled(&mut self, lines: usize) {
        let row = self.history().saturating_sub(lines);
        self.term.scroll_viewport(ScrollViewport::Row(row));
    }

    fn app_cursor(&self) -> bool {
        self.term.mode(Mode::DECCKM).unwrap_or(false)
    }

    fn bracketed_paste(&self) -> bool {
        self.term.mode(Mode::BRACKETED_PASTE).unwrap_or(false)
    }

    fn text_between(&self, r0: u16, c0: u16, r1: u16, c1_end: u16) -> String {
        let (_, cols) = self.size();
        let mut out = String::new();
        for row in r0..=r1 {
            let from = if row == r0 { c0 } else { 0 };
            let to = if row == r1 { c1_end.min(cols) } else { cols };
            if row > r0 {
                out.push('\n');
            }
            for col in from..to {
                match self.cell(row, col) {
                    Some(c) if c.text.is_empty() && !c.continuation => out.push(' '),
                    Some(c) => out.push_str(&c.text),
                    None => {}
                }
            }
        }
        out
    }

    fn hyperlink(&self, row: u16, col: u16) -> Option<String> {
        let r = self.at(row, col)?;
        if !r.cell().ok()?.has_hyperlink().ok()? {
            return None;
        }
        let mut buf = [0u8; 2048];
        let n = r.hyperlink_uri(&mut buf).ok()?;
        (n > 0).then(|| String::from_utf8_lossy(&buf[..n]).into_owned())
    }

    fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut *self.replies.lock().unwrap())
    }
}
