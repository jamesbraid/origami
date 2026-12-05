//! A machine's console as a terminal, drawn with cairo and Pango over the core's
//! terminal model. One terminal per machine feeds the stage, panel and window.

use crate::app::App;
use crate::machine::MachineUi;
use adw::prelude::*;
use gtk::{gdk, glib, pango};
use origami_core::facade::{ConsoleUse, Machine};
use origami_terminal::{key_bytes as term_key_bytes, Colour, Key, KeyModes, Terminal};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const FONT: &str = "JetBrains Mono, DejaVu Sans Mono, monospace 11";

fn palette(i: u8) -> (f64, f64, f64) {
    const BASE: [[u8; 3]; 16] = [
        [0x00, 0x00, 0x00],
        [0xcd, 0x31, 0x31],
        [0x0d, 0xbc, 0x79],
        [0xe5, 0xe5, 0x10],
        [0x24, 0x72, 0xc8],
        [0xbc, 0x3f, 0xbc],
        [0x11, 0xa8, 0xcd],
        [0xe5, 0xe5, 0xe5],
        [0x66, 0x66, 0x66],
        [0xf1, 0x4c, 0x4c],
        [0x23, 0xd1, 0x8b],
        [0xf5, 0xf5, 0x43],
        [0x3b, 0x8e, 0xea],
        [0xd6, 0x70, 0xd6],
        [0x29, 0xb8, 0xdb],
        [0xff, 0xff, 0xff],
    ];
    let c = match i {
        0..=15 => BASE[i as usize],
        16..=231 => {
            let n = i - 16;
            let l = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            [l(n / 36), l((n / 6) % 6), l(n % 6)]
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            [v, v, v]
        }
    };
    (
        f64::from(c[0]) / 255.0,
        f64::from(c[1]) / 255.0,
        f64::from(c[2]) / 255.0,
    )
}

fn colour(c: Colour, default: (f64, f64, f64)) -> (f64, f64, f64) {
    match c {
        Colour::Default => default,
        Colour::Idx(i) => palette(i),
        Colour::Rgb(r, g, b) => (
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
        ),
    }
}

/// The bytes a key sends a serial terminal, or None when it sends nothing.
pub fn key_bytes(key: gdk::Key, state: gdk::ModifierType, modes: KeyModes) -> Option<Vec<u8>> {
    let named = match key {
        gdk::Key::Up => Key::Up,
        gdk::Key::Down => Key::Down,
        gdk::Key::Right => Key::Right,
        gdk::Key::Left => Key::Left,
        gdk::Key::Home => Key::Home,
        gdk::Key::End => Key::End,
        gdk::Key::Page_Up => Key::PageUp,
        gdk::Key::Page_Down => Key::PageDown,
        gdk::Key::Insert => Key::Insert,
        gdk::Key::Delete => Key::Delete,
        gdk::Key::F1 => Key::F(1),
        gdk::Key::F2 => Key::F(2),
        gdk::Key::F3 => Key::F(3),
        gdk::Key::F4 => Key::F(4),
        gdk::Key::F5 => Key::F(5),
        gdk::Key::F6 => Key::F(6),
        gdk::Key::F7 => Key::F(7),
        gdk::Key::F8 => Key::F(8),
        gdk::Key::F9 => Key::F(9),
        gdk::Key::F10 => Key::F(10),
        gdk::Key::F11 => Key::F(11),
        gdk::Key::F12 => Key::F(12),
        gdk::Key::ISO_Left_Tab => Key::BackTab,
        gdk::Key::Return | gdk::Key::KP_Enter => Key::Enter,
        gdk::Key::BackSpace => Key::Backspace,
        gdk::Key::Tab => Key::Tab,
        gdk::Key::Escape => Key::Escape,
        _ => {
            let ch = key.to_unicode().filter(|c| !c.is_control())?;
            Key::Char(ch)
        }
    };
    let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
    let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = state.contains(gdk::ModifierType::ALT_MASK);
    term_key_bytes(named, shift, ctrl, alt, modes)
}

pub struct View {
    term: RefCell<Terminal>,
    cell: Cell<(f64, f64)>,
    next: Cell<u64>,
    generation: Cell<u64>,
    /// The person chose, clicked or typed in this console: until then focus is not use.
    engaged: Cell<bool>,
    areas: RefCell<
        Vec<(
            glib::WeakRef<gtk::DrawingArea>,
            glib::WeakRef<gtk::EventControllerFocus>,
        )>,
    >,
    /// What reached the guest, kept only when a test is driving the app.
    sent: Option<RefCell<Vec<u8>>>,
}

fn console_use(focused: bool, term: &Terminal, waiting: bool) -> ConsoleUse {
    ConsoleUse {
        focused,
        selected: term.selection().is_some(),
        scrolled_back: term.scrolled() > 0,
        waiting,
    }
}

impl View {
    pub fn new(testing: bool) -> Rc<View> {
        Rc::new(View {
            term: RefCell::new(Terminal::new(24, 80)),
            cell: Cell::new((9.0, 18.0)),
            next: Cell::new(0),
            generation: Cell::new(0),
            engaged: Cell::new(false),
            areas: RefCell::default(),
            sent: testing.then(RefCell::default),
        })
    }

    fn send(&self, machine: &Machine, bytes: &[u8]) {
        if machine.console_send(bytes).is_ok() {
            machine.console_keyed();
            self.engage(machine);
            if let Some(log) = &self.sent {
                log.borrow_mut().extend_from_slice(bytes);
            }
        }
    }

    fn redraw(&self) {
        self.areas
            .borrow_mut()
            .retain(|(a, _)| a.upgrade().map(|a| a.queue_draw()).is_some());
    }

    fn focused(&self) -> bool {
        let areas = self.areas.borrow();
        areas
            .iter()
            .any(|(_, f)| f.upgrade().is_some_and(|f| f.is_focus()))
    }

    fn holds_keyboard(&self) -> bool {
        self.engaged.get() && self.focused()
    }

    pub fn report(&self, machine: &Machine) {
        let waiting = crate::install::guide_running(machine.key());
        let use_ = console_use(self.holds_keyboard(), &self.term.borrow(), waiting);
        machine.set_console_use(use_);
    }

    pub fn engage(&self, machine: &Machine) {
        self.engaged.set(true);
        self.report(machine);
    }

    /// Whether `area` sizes the terminal: the newest one that shows, so a Console
    /// window keeps its size and the stage's switches never reflow it.
    fn sizes(&self, area: &gtk::DrawingArea) -> bool {
        let areas = self.areas.borrow();
        let newest = areas
            .iter()
            .rev()
            .filter_map(|(a, _)| a.upgrade())
            .find(|a| a.is_mapped());
        newest.is_none_or(|a| &a == area)
    }

    pub fn pull(&self, machine: &Machine) {
        let mut chunk = machine.console_read(self.next.get(), 1 << 16);
        if chunk.generation != self.generation.replace(chunk.generation) {
            self.clear();
            chunk = machine.console_read(0, 1 << 16);
        }
        self.next.set(chunk.next);
        if chunk.bytes.is_empty() {
            return;
        }
        let start = chunk.next - chunk.bytes.len() as u64;
        let mut term = self.term.borrow_mut();
        term.set_history_end(chunk.live_from);
        let replies = term.feed_at(start, &chunk.bytes);
        drop(term);
        if !replies.is_empty() {
            let _ = machine.console_send(&replies);
        }
        self.redraw();
        self.report(machine);
    }

    pub fn clear(&self) {
        let (rows, cols) = self.term.borrow().size();
        *self.term.borrow_mut() = Terminal::new(rows, cols);
        self.engaged.set(false);
        self.next.set(0);
        self.redraw();
    }
}

#[derive(Clone)]
pub struct Open {
    pub win: Option<adw::Window>,
    pub area: gtk::DrawingArea,
    view: Rc<View>,
}

impl Open {
    pub fn focus(&self) {
        self.area.grab_focus();
    }

    pub fn has_focus(&self) -> bool {
        self.area.is_focus()
    }

    pub fn probe(&self) -> serde_json::Value {
        let t = self.view.term.borrow();
        let (rows, cols) = t.size();
        let b = self
            .area
            .root()
            .and_then(|r| self.area.compute_bounds(r.upcast_ref::<gtk::Widget>()));
        serde_json::json!({
            "rows": rows, "cols": cols, "received": t.received, "scrolled": t.scrolled(), "history": t.history(),
            "selected": t.selected_text(), "sent": self.view.sent.as_ref().map(|s| String::from_utf8_lossy(&s.borrow()).into_owned()), "screen": t.screen_text(), "cell": self.view.cell.get(),
            "bounds": b.map(|b| [b.x(), b.y(), b.width(), b.height()]),
            "mapped": self.area.is_mapped(), "focused": self.view.focused(), "engaged": self.view.engaged.get(),
        })
    }
}

fn area(view: &Rc<View>, machine: &Machine, name: &str) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .hexpand(true)
        .vexpand(true)
        .focusable(true)
        .can_focus(true)
        .build();
    area.update_property(&[gtk::accessible::Property::Label(&format!("{name} console"))]);
    let font = pango::FontDescription::from_string(FONT);

    {
        let (view, font) = (view.clone(), font.clone());
        area.set_draw_func(move |area, cr, w, h| {
            let pl = area.create_pango_layout(None);
            pl.set_font_description(Some(&font));
            pl.set_text("M");
            let (pw, ph) = pl.pixel_size();
            let (cw, ch) = (f64::from(pw.max(1)), f64::from(ph.max(1)));
            view.cell.set((cw, ch));
            let (rows, cols) = (
                (f64::from(h) / ch).floor().max(1.0) as u16,
                (f64::from(w) / cw).floor().max(1.0) as u16,
            );
            if view.term.borrow().size() != (rows, cols) && view.sizes(area) {
                view.term.borrow_mut().resize(rows, cols);
            }
            let term = view.term.borrow();
            let (bg, fg) = ((0.07, 0.07, 0.08), (0.85, 0.85, 0.85));
            cr.set_source_rgb(bg.0, bg.1, bg.2);
            let _ = cr.paint();
            for r in 0..rows {
                for c in 0..cols {
                    let Some(cell) = term.cell(r, c) else {
                        continue;
                    };
                    let (mut f, mut b) = (colour(cell.fg, fg), colour(cell.bg, bg));
                    if cell.inverse ^ term.is_selected(r, c) {
                        std::mem::swap(&mut f, &mut b);
                    }
                    let (x, y) = (f64::from(c) * cw, f64::from(r) * ch);
                    if b != bg {
                        cr.set_source_rgb(b.0, b.1, b.2);
                        cr.rectangle(x, y, cw, ch);
                        let _ = cr.fill();
                    }
                    let text = cell.text.as_str();
                    if !text.is_empty() && text != " " {
                        let l = area.create_pango_layout(Some(text));
                        let mut fd = font.clone();
                        if cell.bold {
                            fd.set_weight(pango::Weight::Bold);
                        }
                        l.set_font_description(Some(&fd));
                        cr.set_source_rgb(f.0, f.1, f.2);
                        cr.move_to(x, y);
                        pangocairo_show(cr, &l);
                    }
                }
            }
            if term.cursor_visible() && term.scrolled() == 0 {
                let (cr_r, cr_c) = term.cursor();
                cr.set_source_rgba(0.9, 0.9, 0.9, 0.6);
                cr.rectangle(f64::from(cr_c) * cw, f64::from(cr_r) * ch, cw, ch);
                let _ = cr.fill();
            }
        });
    }

    // Keys to the guest, paste and copy.
    let key = gtk::EventControllerKey::new();
    {
        let (m, view, area2) = (machine.clone(), view.clone(), area.clone());
        key.connect_key_pressed(move |_, keyval, _, state| {
            let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
            let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
            if ctrl && shift && matches!(keyval, gdk::Key::C | gdk::Key::c) {
                if let Some(t) = view.term.borrow().selected_text() {
                    area2.clipboard().set_text(&t);
                }
                return glib::Propagation::Stop;
            }
            if (ctrl && shift && matches!(keyval, gdk::Key::V | gdk::Key::v))
                || (shift && keyval == gdk::Key::Insert)
            {
                let (m, view) = (m.clone(), view.clone());
                let cb = area2.clipboard();
                glib::spawn_future_local(async move {
                    if let Ok(Some(text)) = cb.read_text_future().await {
                        let bytes = view.term.borrow().paste_bytes(&text);
                        view.send(&m, &bytes);
                    }
                });
                return glib::Propagation::Stop;
            }
            if shift && matches!(keyval, gdk::Key::Page_Up | gdk::Key::Page_Down) {
                let rows = view.term.borrow().size().0 as isize - 1;
                view.term
                    .borrow_mut()
                    .scroll(if keyval == gdk::Key::Page_Up {
                        rows
                    } else {
                        -rows
                    });
                view.report(&m);
                view.redraw();
                return glib::Propagation::Stop;
            }
            let modes = view.term.borrow().key_modes();
            match key_bytes(keyval, state, modes) {
                Some(b) => {
                    view.term.borrow_mut().scroll_to_end();
                    view.send(&m, &b);
                    view.redraw();
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
    }
    area.add_controller(key);

    let focus = gtk::EventControllerFocus::new();
    {
        let (v, m) = (view.clone(), machine.clone());
        focus.connect_enter(move |_| v.report(&m));
        let (v, m) = (view.clone(), machine.clone());
        focus.connect_leave(move |_| v.report(&m));
    }
    view.areas
        .borrow_mut()
        .push((area.downgrade(), focus.downgrade()));
    area.add_controller(focus);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    {
        let (view, m) = (view.clone(), machine.clone());
        scroll.connect_scroll(move |_, _, dy| {
            view.term.borrow_mut().scroll(-(dy * 3.0) as isize);
            view.report(&m);
            view.redraw();
            glib::Propagation::Stop
        });
    }
    area.add_controller(scroll);

    let drag = gtk::GestureDrag::new();
    let cell_at = {
        let view = view.clone();
        move |x: f64, y: f64| {
            let (cw, ch) = view.cell.get();
            ((y / ch).max(0.0) as u16, (x / cw).max(0.0) as u16)
        }
    };
    {
        let (view, m, f, area2) = (view.clone(), machine.clone(), cell_at.clone(), area.clone());
        drag.connect_drag_begin(move |_, x, y| {
            area2.grab_focus();
            view.engaged.set(true);
            view.term.borrow_mut().select_from(f(x, y));
            view.report(&m);
            view.redraw();
        });
    }
    {
        let (view, m, f) = (view.clone(), machine.clone(), cell_at);
        drag.connect_drag_update(move |g, dx, dy| {
            if let Some((sx, sy)) = g.start_point() {
                view.term.borrow_mut().select_to(f(sx + dx, sy + dy));
                view.report(&m);
                view.redraw();
            }
        });
    }
    area.add_controller(drag);
    area
}

pub fn stage(view: &Rc<View>, machine: &Machine, name: &str) -> Open {
    Open {
        win: None,
        area: area(view, machine, name),
        view: view.clone(),
    }
}

pub fn present(app: &Rc<App>, m: &Rc<MachineUi>) {
    if let Some(Some(w)) = m.console.borrow().as_ref().map(|o| o.win.clone()) {
        w.present();
        return;
    }
    let area = area(&m.term, &m.machine, &m.name);
    let status = adw::WindowTitle::new(&format!("{} Console", m.name), "");
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&status));
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&area));
    let win = adw::Window::builder()
        .title(format!("{} Console", m.name))
        .default_width(900)
        .default_height(560)
        .content(&tv)
        .build();
    if let Some(p) = app.windows.borrow().first() {
        win.set_transient_for(Some(&p.win));
    }
    *m.console.borrow_mut() = Some(Open {
        win: Some(win.clone()),
        area: area.clone(),
        view: m.term.clone(),
    });
    {
        let m = m.clone();
        win.connect_close_request(move |_| {
            m.console.borrow_mut().take();
            m.console_notify.borrow_mut().take();
            glib::Propagation::Proceed
        });
    }
    // Show in the title that the console is not connected.
    let notify = {
        let m = m.clone();
        move || {
            let c = m.machine.view().console;
            let sub = if c.connected {
                String::new()
            } else {
                format!("Not connected: {}", c.down_reason.unwrap_or_default())
            };
            if status.subtitle() != sub {
                status.set_subtitle(&sub);
            }
        }
    };
    notify();
    *m.console_notify.borrow_mut() = Some(Box::new(notify));
    win.present();
    area.grab_focus();
    m.term.engage(&m.machine);
}

fn pangocairo_show(cr: &gtk::cairo::Context, l: &pango::Layout) {
    pangocairo::functions::show_layout(cr, l);
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn the_core_hears_of_focus_selection_scrollback_and_waiting() {
        let mut t = Terminal::new(2, 10);
        let lines: String = (0..8).map(|i| format!("line {i}\r\n")).collect();
        t.feed(lines.as_bytes());
        assert_eq!(console_use(false, &t, false), ConsoleUse::default());
        assert!(console_use(true, &t, false).focused);
        assert!(console_use(false, &t, true).waiting);
        t.scroll(2);
        assert!(console_use(false, &t, false).scrolled_back);
        t.scroll_to_end();
        t.select_from((0, 0));
        t.select_to((0, 3));
        assert!(console_use(false, &t, false).selected);
        t.clear_selection();
        assert_eq!(console_use(false, &t, false), ConsoleUse::default());
    }

    #[test]
    fn modifiers_on_navigation_keys_use_the_xterm_forms() {
        let m = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
        assert_eq!(
            key_bytes(gdk::Key::Right, m, KeyModes::default()),
            Some(b"\x1b[1;6C".to_vec())
        );
        assert_eq!(
            key_bytes(
                gdk::Key::Page_Up,
                gdk::ModifierType::ALT_MASK,
                KeyModes::default()
            ),
            Some(b"\x1b[5;3~".to_vec())
        );
        assert_eq!(
            key_bytes(
                gdk::Key::Up,
                gdk::ModifierType::empty(),
                KeyModes {
                    app_cursor: true,
                    ..KeyModes::default()
                }
            ),
            Some(b"\x1bOA".to_vec())
        );
    }

    #[test]
    fn backspace_is_bs_when_the_terminal_says_so() {
        let bs = |on| {
            let modes = KeyModes {
                backspace_bs: on,
                ..KeyModes::default()
            };
            key_bytes(gdk::Key::BackSpace, gdk::ModifierType::empty(), modes)
        };
        assert_eq!(bs(true), Some(vec![0x08]));
        assert_eq!(bs(false), Some(vec![0x7f]));
    }
}
