//! The Diagnostics window: the app's versions, this computer and, when one is
//! selected, that machine, each a titled block of text from the core, with
//! Copy report and Show logs. The machine block refreshes every second, and its
//! command line sits in a collapsed expander.

use crate::app::App;
use crate::machine::MachineUi;
use crate::window::Win;
use adw::prelude::*;
use gtk::{gio, glib};
use origami_core::facade::{
    diagnostics_groups, diagnostics_text, DiagnosticsGroup, Tone, UiString,
};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

#[derive(Clone)]
pub struct Window {
    pub win: adw::Window,
    pub copy: gtk::Button,
    pub logs: gtk::Button,
    /// The versions, this computer and machine blocks.
    pub blocks: Vec<Block>,
    /// The machine the window shows, and the library window whose selection it follows.
    machine: Rc<RefCell<Option<Rc<MachineUi>>>>,
    from: Weak<Win>,
    followed: Rc<RefCell<Option<String>>>,
    /// The core's version and host texts, read once off the UI thread.
    facts: Rc<RefCell<(String, String)>>,
    name: gtk::Label,
    state: (gtk::Box, gtk::Label),
    /// The log file to reveal, found when the machine or its state changes, off the UI thread.
    log_file: Rc<RefCell<Option<PathBuf>>>,
    logs_for: Rc<RefCell<Option<String>>>,
}

/// One group: its title, its rows and, folded away, a long value.
#[derive(Clone)]
pub struct Block {
    pub title: gtk::Label,
    pub text: gtk::Label,
    pub fold: gtk::Expander,
    pub folded: gtk::Label,
}

impl Window {
    /// The report as the window shows it.
    pub fn report(&self) -> String {
        diagnostics_text(&self.groups())
    }

    fn groups(&self) -> Vec<DiagnosticsGroup> {
        let (versions, host) = self.facts.borrow().clone();
        let machine = self.machine.borrow().clone().map(|m| {
            let word = m.label().word;
            let (wakes, presents) = {
                let st = m.stats.borrow();
                (st.wakes, st.presents)
            };
            m.machine.diagnostics_report(word, wakes, presents)
        });
        diagnostics_groups(&versions, &host, machine)
    }

    /// Starting a machine makes its logs, so look again when its state changes, not every second.
    fn look_for_logs(&self, machine: Option<&MachineUi>) {
        let sig = machine.map(|m| format!("{}|{}", m.machine.key(), m.label().word));
        if *self.logs_for.borrow() == sig {
            return;
        }
        *self.logs_for.borrow_mut() = sig.clone();
        *self.log_file.borrow_mut() = None;
        self.logs.set_sensitive(false);
        let Some((m, sig)) = machine.zip(sig) else {
            return;
        };
        let (dir, w) = (m.dir.clone(), self.clone());
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(move || logs_file(&dir))
                .await
                .ok()
                .flatten();
            if w.logs_for.borrow().as_deref() == Some(sig.as_str()) {
                w.logs.set_sensitive(found.is_some());
                *w.log_file.borrow_mut() = found;
            }
        });
    }

    fn refresh(&self, app: &App) {
        // Follow the library's selection when it changes; a machine picked by hand stays until then.
        if let Some(w) = self.from.upgrade() {
            let shown = crate::window::current(app, &w);
            let key = shown.as_ref().map(|m| m.machine.key().to_string());
            if *self.followed.borrow() != key {
                *self.followed.borrow_mut() = key;
                *self.machine.borrow_mut() = shown;
            }
        }
        let machine = self.machine.borrow().clone();
        match &machine {
            Some(m) => {
                let label = m.label();
                self.name.set_label(&m.name);
                crate::style::set_dot(&self.state.0, label.tone);
                self.state.1.set_label(label.word);
            }
            None => {
                self.name.set_label(UiString::Diagnostics.text());
                crate::style::set_dot(&self.state.0, Tone::None);
                self.state.1.set_label("");
            }
        }
        self.state.0.set_visible(machine.is_some());
        self.look_for_logs(machine.as_deref());
        let groups = self.groups();
        for (i, b) in self.blocks.iter().enumerate() {
            let g = groups.get(i);
            b.title.set_visible(g.is_some());
            b.text.set_visible(g.is_some());
            b.fold.set_visible(g.is_some_and(|g| g.folded.is_some()));
            if let Some(g) = g {
                b.title.set_label(&g.title);
                if b.text.label() != g.text {
                    b.text.set_label(&g.text);
                }
                if let Some(f) = &g.folded {
                    b.fold.set_label(Some(&f.title));
                    if b.folded.label() != f.text {
                        b.folded.set_label(&f.text);
                    }
                }
            }
        }
    }
}

/// A file in the machine's logs folder, to open that folder over.
fn logs_file(dir: &Path) -> Option<PathBuf> {
    ["runner.log", "serial.log"]
        .iter()
        .map(|f| dir.join("logs").join(f))
        .find(|p| p.is_file())
}

/// Open the Diagnostics window, or raise it if it is open. `from` is the window
/// whose selected machine it follows; `machine` picks one to start on.
pub fn present(app: &Rc<App>, from: Option<&Rc<Win>>, machine: Option<Rc<MachineUi>>) {
    if let Some(w) = app.diagnostics.borrow().as_ref() {
        if machine.is_some() {
            *w.machine.borrow_mut() = machine;
        }
        w.refresh(app);
        w.win.present();
        return;
    }
    let followed = from
        .and_then(|w| crate::window::current(app, w))
        .map(|m| m.machine.key().to_string());
    let machine = machine.or_else(|| from.and_then(|w| crate::window::current(app, w)));
    let block = |first: bool| {
        let title = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["heading"])
            .margin_top(if first { 12 } else { 16 })
            .margin_start(16)
            .margin_end(16)
            .build();
        let text = gtk::Label::builder()
            .xalign(0.0)
            .yalign(0.0)
            .selectable(true)
            .focusable(false)
            .css_classes(["monospace"])
            .margin_top(4)
            .margin_start(16)
            .margin_end(16)
            .build();
        // Paths and options run on without spaces, so a line may break anywhere.
        let folded = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .focusable(false)
            .css_classes(["monospace"])
            .margin_top(4)
            .build();
        let fold = gtk::Expander::builder()
            .visible(false)
            .margin_top(4)
            .margin_start(16)
            .margin_end(16)
            .child(&folded)
            .build();
        Block {
            title,
            text,
            fold,
            folded,
        }
    };
    let blocks = vec![block(true), block(false), block(false)];
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.set_margin_bottom(16);
    for b in &blocks {
        content.append(&b.title);
        content.append(&b.text);
        content.append(&b.fold);
    }
    let copy = gtk::Button::builder()
        .label(UiString::CopyReport.text())
        .build();
    let logs = gtk::Button::builder()
        .label(UiString::ShowLogs.text())
        .sensitive(false)
        .build();
    let name = gtk::Label::builder().css_classes(["heading"]).build();
    let state = (
        crate::style::dot(Tone::None),
        gtk::Label::builder()
            .css_classes(["caption", "dim-label"])
            .build(),
    );
    let title = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    title.append(&name);
    title.append(&state.0);
    title.append(&state.1);
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&title));
    header.pack_end(&copy);
    header.pack_end(&logs);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(
        &gtk::ScrolledWindow::builder().child(&content).build(),
    ));
    let win = adw::Window::builder()
        .title(UiString::Diagnostics.text())
        .default_width(720)
        .default_height(520)
        .content(&tv)
        .build();
    if let Some(p) = app.windows.borrow().first() {
        win.set_transient_for(Some(&p.win));
    }
    let w = Window {
        win,
        copy,
        logs,
        blocks,
        machine: Rc::new(RefCell::new(machine)),
        from: from.map_or_else(Weak::new, Rc::downgrade),
        followed: Rc::new(RefCell::new(followed)),
        facts: Rc::new(RefCell::new(Default::default())),
        name,
        state,
        log_file: Rc::default(),
        logs_for: Rc::default(),
    };
    {
        let w = w.clone();
        w.clone().copy.connect_clicked(move |b| {
            b.clipboard().set_text(&w.report());
        });
    }
    {
        let w = w.clone();
        w.clone().logs.connect_clicked(move |_| {
            let file = w.log_file.borrow().clone();
            if let Some(file) = file {
                crate::window::show_in_files(&w.win, file);
            }
        });
    }
    {
        let app = app.clone();
        w.win.connect_close_request(move |_| {
            app.diagnostics.borrow_mut().take();
            glib::Propagation::Proceed
        });
    }
    *app.diagnostics.borrow_mut() = Some(w.clone());
    w.refresh(app);
    w.win.present();
    // The versions run programs and the host may open the GPU: read them off the UI thread, once.
    {
        let (core, gpu, w, app) = (
            app.core.clone(),
            app.dev.as_ref().map(|d| d.get().name.clone()),
            w.clone(),
            app.clone(),
        );
        glib::spawn_future_local(async move {
            let facts = gio::spawn_blocking(move || {
                let mut host = origami_core::hinv::gather(&core.root(), None, gpu);
                // The renderer's own adapter says which API it draws through; its device is dropped at once.
                host.gpu_backend = origami_render::Gpu::new()
                    .ok()
                    .map(|g| format!("{:?}", g.adapter.get_info().backend));
                (core.version_text(), origami_core::hinv::host_text(&host))
            })
            .await;
            if let Ok(facts) = facts {
                *w.facts.borrow_mut() = facts;
                w.refresh(&app);
            }
        });
    }
    let app = app.clone();
    glib::timeout_add_local(Duration::from_secs(1), move || {
        if app.diagnostics.borrow().is_none() {
            return glib::ControlFlow::Break;
        }
        w.refresh(&app);
        glib::ControlFlow::Continue
    });
}
