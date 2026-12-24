//! Application state and the glue between the core's threads and GTK's main
//! loop. Everything that touches a widget runs on the main thread; the core's
//! observer, the engine's frame hook and worker threads post to one channel.

use crate::alerts;
use crate::config::Config;
use crate::library::{self, Entry};
use crate::machine::{MachineUi, State};
use crate::prefs::Prefs;
use crate::window::Win;
use crate::{automation, commands, display, input, style, vk, window};
use adw::prelude::*;
use gtk::{gio, glib};
use origami_core::facade::{
    AlertKind, ButtonRole, Config as CoreConfig, Core, CoreError, ErrorKind, Event, EventKind,
    Observer, StopKind, Workspace,
};
use origami_engine::Control;
use origami_qemu::RunnerEngine;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// The runner options every desktop app starts engines with.
fn runner_options() -> origami_engine::RunnerOptions {
    origami_engine::RunnerOptions::desktop()
}

/// What the core's and engine's threads tell the main thread.
pub enum Msg {
    /// A machine has a new picture.
    Wake(Arc<str>),
    Event(Event),
    Auto(automation::Request),
    /// A GPU copy into a scanout image finished (or failed).
    CopyDone(PathBuf, vk::Pending, Result<(), String>),
}

struct Forward(async_channel::Sender<Msg>);

impl Observer for Forward {
    fn on_event(&self, event: Event) {
        let _ = self.0.try_send(Msg::Event(event));
    }
}

pub struct App {
    pub cfg: Config,
    pub core: Core,
    pub engine: Arc<RunnerEngine>,
    pub dev: Option<Arc<vk::Live>>,
    pub gpu_loss: RefCell<display::GpuLoss>,
    pub gtk_mods: RefCell<Vec<u64>>,
    pub prefs: RefCell<Prefs>,
    pub library: RefCell<Vec<Entry>>,
    pub commands: Vec<commands::Command>,
    pub machines: RefCell<Vec<Rc<MachineUi>>>,
    pub windows: RefCell<Vec<Rc<Win>>>,
    /// Which machine each window shows; the core owns the rules.
    pub workspace: Workspace,
    /// The saved workspace has been applied, so changes may be saved.
    pub restored: std::cell::Cell<bool>,
    /// The Diagnostics window, one for the app.
    pub diagnostics: RefCell<Option<crate::diagnostics::Window>>,
    pub tx: async_channel::Sender<Msg>,
    pub app: adw::Application,
}

static VERSION_TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The core's version text, once the first read at startup has finished.
pub fn version_text() -> Option<&'static str> {
    VERSION_TEXT.get().map(String::as_str)
}

pub fn run(mut cfg: Config) -> glib::ExitCode {
    let prefs = Prefs::load(&cfg.config_dir);
    if let (false, Some(saved)) = (cfg.library_given, &prefs.library) {
        cfg.library = saved.clone();
    }
    let dev = if cfg.no_import {
        None
    } else {
        match vk::Dev::open(cfg.vk_device.as_deref()) {
            // A software rasteriser (lavapipe) cannot export memory GTK can
            // read, so importing into it only adds a copy; use the engine's.
            Ok(d) if d.dev_type == ash::vk::PhysicalDeviceType::CPU || !d.dma_buf_export => {
                eprintln!(
                    "origami-gtk: vulkan: {} cannot export dma-bufs; copying changed lines instead",
                    d.describe()
                );
                None
            }
            Ok(d) => {
                eprintln!("origami-gtk: vulkan: {}", d.describe());
                Some(d)
            }
            Err(e) => {
                eprintln!("origami-gtk: no GPU import ({e}); copying");
                None
            }
        }
    };
    if cfg.probe {
        std::process::exit(if dev.is_some() { 0 } else { 3 });
    }
    let started = (|| -> Result<_, String> {
        let runner = RunnerEngine::locate_runner().map_err(|e| e.to_string())?;
        let runtime = origami_qemu::Runtime::locate().map_err(|e| e.to_string())?;
        let instigator = runtime.instigator().ok().map(std::path::Path::to_path_buf);
        let engine = RunnerEngine::with_options(runtime, runner, runner_options());
        Ok((Arc::new(engine), instigator))
    })();
    let (engine, instigator) = match started {
        Ok(e) => e,
        Err(e) => {
            eprintln!("origami-gtk: {e}");
            return glib::ExitCode::from(1);
        }
    };
    let dev = dev.map(vk::Live::new);
    if let Some(d) = &dev {
        engine.set_importer(Arc::new(vk::VkImporter { dev: d.clone() }));
    }
    let (tx, rx) = async_channel::unbounded::<Msg>();
    #[allow(unused_mut)]
    let mut engines: Vec<Arc<dyn origami_engine::Engine>> = vec![engine.clone()];
    #[cfg(feature = "iris")]
    match RunnerEngine::locate_runner() {
        Ok(runner) => {
            let iris = origami_iris::IrisEngine::with_options(runner, runner_options());
            iris.attach_display(dev.as_ref().map(|d| {
                Arc::new(vk::VkImporter { dev: d.clone() }) as Arc<dyn origami_display::Importer>
            }));
            engines.push(Arc::new(iris));
        }
        Err(e) => eprintln!("origami-gtk: no iris engine: {e}"),
    }
    let mut core_config = CoreConfig::new(&cfg.library);
    core_config.instigator = instigator;
    let core = match Core::new(core_config, engines, Some(Arc::new(Forward(tx.clone())))) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("origami-gtk: {e}");
            return glib::ExitCode::from(1);
        }
    };
    let gapp = adw::Application::builder()
        .application_id("fans.irix.Origami")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let app = Rc::new(App {
        commands: commands::table(&core),
        core,
        engine,
        dev,
        gpu_loss: RefCell::new(display::GpuLoss::default()),
        gtk_mods: RefCell::new(Vec::new()),
        prefs: RefCell::new(prefs),
        library: RefCell::new(Vec::new()),
        machines: RefCell::new(Vec::new()),
        windows: RefCell::new(Vec::new()),
        workspace: Workspace::new(),
        restored: std::cell::Cell::new(false),
        diagnostics: RefCell::new(None),
        tx,
        app: gapp.clone(),
        cfg,
    });
    gapp.connect_startup(|_| {
        gtk::Window::set_default_icon_name("fans.irix.Origami");
        style::install();
    });
    let rx = RefCell::new(Some(rx));
    gapp.connect_activate(move |_| {
        if let Some(w) = app.windows.borrow().first() {
            w.win.present();
            return;
        }
        let win = window::build(&app, origami_core::facade::WindowId::LIBRARY);
        win.win.present();
        *app.gtk_mods.borrow_mut() = display::dmabuf_modifiers(&win.win);
        eprintln!(
            "origami-gtk: GDK imports XRGB8888 with modifiers {:x?}",
            app.gtk_mods.borrow()
        );
        rescan(&app);
        restore_workspace(&app);
        {
            // The first catalogue call may start the engine's program; do it
            // off the UI thread so opening a machine finds it cached.
            let core = app.core.clone();
            std::thread::spawn(move || {
                let _ = core.catalogue();
            });
            // A start failure's details end with the versions; they run programs.
            // Pages built before the read finishes are rebuilt with them.
            let (core, app) = (app.core.clone(), app.clone());
            glib::spawn_future_local(async move {
                if let Ok(text) = gio::spawn_blocking(move || core.version_text()).await {
                    let _ = VERSION_TEXT.set(text);
                    for m in app.machines.borrow().iter() {
                        m.hero_state.set(None);
                    }
                    window::refresh(&app);
                }
            });
        }
        if let Some(rx) = rx.borrow_mut().take() {
            let app = app.clone();
            glib::spawn_future_local(async move {
                while let Ok(m) = rx.recv().await {
                    let mut batch = vec![m];
                    while let Ok(m) = rx.try_recv() {
                        batch.push(m);
                    }
                    for m in batch {
                        handle(&app, m);
                    }
                }
            });
        }
        // The one state that needs a clock: no picture after a wait.
        let tick = app.clone();
        glib::timeout_add_local(Duration::from_secs(1), move || {
            let waiting: Vec<_> = tick
                .machines
                .borrow()
                .iter()
                .filter(|m| m.state.get() == State::Starting)
                .cloned()
                .collect();
            for m in waiting {
                m.apply_state();
            }
            if tick
                .machines
                .borrow()
                .iter()
                .any(|m| m.state.get() == State::Starting)
            {
                window::refresh(&tick);
            }
            glib::ControlFlow::Continue
        });
        if let Some(sock) = app.cfg.automation.clone() {
            automation::serve(&app, sock);
        }
        for name in app.cfg.start.clone() {
            match find_entry(&app, &name) {
                Some(e) => {
                    if let Some(m) = open(&app, &e) {
                        start(&app, &m);
                    }
                }
                None => eprintln!(
                    "origami-gtk: --start {name}: no such machine in {}",
                    app.core.root().display()
                ),
            }
        }
    });
    gapp.run_with_args::<&str>(&[])
}

/// Switch the library to `dir` and remember it. The core raises a library
/// event, which rescans; running machines keep running from their own folders.
pub fn set_library(app: &Rc<App>, dir: std::path::PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    app.core.set_root(&dir);
    let mut prefs = app.prefs.borrow_mut();
    prefs.library = Some(dir);
    prefs.save();
}

pub fn rescan(app: &Rc<App>) {
    *app.library.borrow_mut() = library::entries(&app.core);
    // A disk read that ends after a machine's page was built adds its System card now.
    let open: Vec<_> = app.machines.borrow().clone();
    for m in open {
        let fresh = app
            .library
            .borrow()
            .iter()
            .find(|e| e.dir == m.dir)
            .cloned();
        if let Some(e) = fresh.filter(|e| e.cards != m.entry.borrow().cards) {
            *m.entry.borrow_mut() = e;
            window::rebuild_hero(&m);
        }
    }
    window::rebuild_library(app);
}

/// The command line can change the library while the window is away, and
/// nothing tells the app.
pub fn rescan_if_changed(app: &Rc<App>) {
    let listed = library::entries(&app.core);
    if library::outline(&listed) != library::outline(&app.library.borrow()) {
        rescan(app);
    }
    // An open page has its own state, which the list does not reach.
    let open: Vec<_> = app.machines.borrow().clone();
    for m in open {
        let left = listed
            .iter()
            .any(|e| e.dir == m.dir && library::left_running(e));
        let marked = m.left_running.get();
        if let Some(left) = m.state.get().marked_elsewhere(marked, left) {
            m.left_running.set(left);
            m.apply_state();
            window::rebuild_hero(&m);
        }
    }
}

pub fn find_entry(app: &App, name: &str) -> Option<Entry> {
    app.library
        .borrow()
        .iter()
        .find(|e| e.name == name || e.dir.as_path() == std::path::Path::new(name))
        .cloned()
}

pub fn by_key(app: &App, key: &str) -> Option<Rc<MachineUi>> {
    app.machines
        .borrow()
        .iter()
        .find(|m| m.machine.key() == key)
        .cloned()
}

pub fn by_name(app: &App, name: &str) -> Option<Rc<MachineUi>> {
    app.machines
        .borrow()
        .iter()
        .find(|m| m.name == name)
        .cloned()
}

/// The machine, made and shown: selected in the library window, or its own window raised.
pub fn open(app: &Rc<App>, entry: &Entry) -> Option<Rc<MachineUi>> {
    let m = ensure(app, entry)?;
    window::select(app, &m);
    Some(m)
}

/// Apply the saved selection and machine windows once the library is listed.
fn restore_workspace(app: &Rc<App>) {
    let saved = app.prefs.borrow().workspace.clone().unwrap_or_default();
    let r = app.workspace.restore(&saved);
    if let Some(lib) = window::library(app) {
        if !r.sidebar {
            lib.split.set_show_sidebar(false);
        }
        window::show_selection(app, &lib);
    }
    for (id, key) in r.windows {
        window::restore_window(app, id, &key);
    }
    app.restored.set(true);
    // The keyboard starts in the sidebar, so no key reaches a guest until the person chooses.
    if let Some(lib) = window::library(app) {
        match lib.list.selected_row() {
            Some(row) => row.grab_focus(),
            None => lib.list.grab_focus(),
        };
    }
}

/// Keep the workspace's rows current and its saved text up to date.
pub fn sync_workspace(app: &Rc<App>) {
    app.workspace.library_changed(window::workspace_rows(app));
    if let Some(lib) = window::library(app) {
        app.workspace.set_sidebar_shown(lib.split.shows_sidebar());
    }
    if !app.restored.get() {
        return;
    }
    let text = app.workspace.state();
    let mut prefs = app.prefs.borrow_mut();
    if prefs.workspace.as_deref() != Some(&text) {
        prefs.workspace = Some(text);
        prefs.save();
    }
}

/// The machine's page: made, and put in the library window, if it was not open.
/// Selecting it is [`open`]'s job.
pub fn ensure(app: &Rc<App>, entry: &Entry) -> Option<Rc<MachineUi>> {
    if let Some(m) = app
        .machines
        .borrow()
        .iter()
        .find(|m| m.dir == entry.dir)
        .cloned()
    {
        return Some(m);
    }
    if entry.needs_upgrade {
        window::show_card(app, entry, None);
        return None;
    }
    let machine = match app.core.open_machine(&entry.dir.to_string_lossy()) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("origami-gtk: {}: {e}", entry.name);
            window::show_card(app, entry, Some(e));
            return None;
        }
    };
    let dir = PathBuf::from(machine.key());
    let m = MachineUi::new(app, entry.clone(), machine.clone());
    input::wire(app, &m);
    {
        // Through the core, which also keeps frames coming while the machine waits to see a picture.
        let mm = m.clone();
        m.root.connect_map(move |_| {
            let _ = mm.machine.set_visible(true);
        });
        let mm = m.clone();
        m.root.connect_unmap(move |_| {
            let _ = mm.machine.set_visible(false);
        });
    }
    let hook = {
        let (tx, key, pending) = (
            app.tx.clone(),
            Arc::<str>::from(machine.key()),
            m.wake_pending.clone(),
        );
        machine.add_frame_hook(Arc::new(move || {
            if !pending.swap(true, Ordering::AcqRel) {
                let _ = tx.try_send(Msg::Wake(key.clone()));
            }
        }))
    };
    m.hook.set(Some(hook));
    // A runner from an earlier session may still be up; Start attaches to it.
    // The check talks QMP, so it runs off the UI thread: a hung QEMU must not freeze it.
    {
        let (app, m) = (app.clone(), m.clone());
        glib::spawn_future_local(async move {
            let up = gio::spawn_blocking(move || {
                origami_qemu::control::running(&dir)
                    .ok()
                    .flatten()
                    .is_some()
            })
            .await
            .unwrap_or(false);
            let open = app.machines.borrow().iter().any(|x| Rc::ptr_eq(x, &m));
            if up && open && !m.state.get().is_up() {
                // Attaching to a run that is already up is not a first picture: the window keeps its size.
                m.mark_sized();
                m.left_running.set(true);
                m.apply_state();
                window::refresh(&app);
            }
        });
    }
    m.term.pull(&m.machine);
    {
        let (a, mm) = (app.clone(), m.clone());
        m.stage.connect_position_notify(move |_| mm.panel_moved(&a));
        let mm = m.clone();
        m.stage
            .connect_max_position_notify(move |_| mm.place_divider());
    }
    app.machines.borrow_mut().push(m.clone());
    window::add_page(app, &m);
    m.apply_state();
    // A machine this core already runs (its window was closed and it kept running): its picture
    // comes back as it was, and the window keeps its size.
    // The core drops it when the run ends, so it is the picture of the run now going.
    if let Some(tex) = Some(&m)
        .filter(|m| m.state.get().is_up())
        .and_then(|m| m.machine.take_kept_picture(0))
        .and_then(|b| b.downcast::<gtk::gdk::Texture>().ok())
    {
        m.mark_sized();
        display::restore(&m, &tex);
        m.apply_state();
    }
    Some(m)
}

pub fn start(app: &Rc<App>, m: &Rc<MachineUi>) {
    start_on(app, m, None, &[]);
}

/// Start the machine on `engine`, or on its own, with a stand-in for each part in `stand_ins`.
pub fn start_on(app: &Rc<App>, m: &Rc<MachineUi>, engine: Option<&str>, stand_ins: &[String]) {
    if !m.state.get().startable() {
        return;
    }
    m.left_running.set(false);
    m.stop_requested.set(false);
    m.start_failed.set(false);
    *m.error.borrow_mut() = None;
    m.started_at.set(Some(std::time::Instant::now()));
    let started = match m.machine.start_problem() {
        Some(p) => Err(CoreError::new(ErrorKind::Busy, p.message)),
        None => m.machine.start_on(engine, stand_ins),
    };
    match started {
        Ok(op) => *m.op.borrow_mut() = Some(op),
        Err(e) => {
            m.start_failed.set(true);
            *m.error.borrow_mut() = Some(e);
        }
    }
    m.apply_state();
    window::refresh(app);
}

pub fn stop(app: &Rc<App>, m: &Rc<MachineUi>, how: StopKind) {
    match m.machine.stop(how) {
        Ok(op) => {
            m.left_running.set(false);
            m.stop_requested.set(true);
            *m.op.borrow_mut() = Some(op);
        }
        Err(e) => *m.error.borrow_mut() = Some(e),
    }
    m.apply_state();
    window::refresh(app);
}

/// A control call (QMP) on a worker, so a slow guest cannot freeze the window.
/// One at a time per machine: the commands are disabled while it runs.
pub fn control(app: &Rc<App>, m: &Rc<MachineUi>, c: Control) {
    if m.busy.replace(true) {
        return;
    }
    window::refresh(app);
    let (app, m) = (app.clone(), m.clone());
    glib::spawn_future_local(async move {
        let machine = m.machine.clone();
        match gio::spawn_blocking(move || machine.control(c)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => *m.error.borrow_mut() = Some(e),
            Err(_) => {
                *m.error.borrow_mut() = Some(CoreError::new(
                    ErrorKind::Internal,
                    "The machine did not answer.",
                ))
            }
        }
        m.apply_state();
        m.busy.set(false);
        window::refresh(&app);
    });
}

/// Silence the machine's sound here, or bring it back.
pub fn set_muted(app: &Rc<App>, m: &Rc<MachineUi>, muted: bool) {
    let (app, m) = (app.clone(), m.clone());
    glib::spawn_future_local(async move {
        let machine = m.machine.clone();
        match gio::spawn_blocking(move || machine.set_host_audio_muted(muted)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => *m.error.borrow_mut() = Some(e),
            Err(_) => {
                *m.error.borrow_mut() = Some(CoreError::new(
                    ErrorKind::Internal,
                    "The machine did not answer.",
                ))
            }
        }
        window::refresh(&app);
    });
}

fn handle(app: &Rc<App>, msg: Msg) {
    match msg {
        Msg::Wake(key) => {
            if let Some(m) = by_key(app, &key) {
                m.stats.borrow_mut().wakes += 1;
                let t0 = std::time::Instant::now();
                let before = m.state.get();
                display::pump(app, &m);
                m.apply_state();
                if m.state.get() != before {
                    window::refresh(app);
                }
                display::push_capped(
                    &mut m.stats.borrow_mut().pump_us,
                    t0.elapsed().as_micros() as u32,
                );
            }
        }
        Msg::Event(ev) => match ev.machine {
            None => {
                if ev.kinds.contains(&EventKind::Library) {
                    rescan(app);
                }
            }
            Some(key) => {
                let Some(m) = by_key(app, &key) else { return };
                if ev.kinds.contains(&EventKind::Console) {
                    m.term.pull(&m.machine);
                    if let Some(f) = m.console_notify.borrow().as_ref() {
                        f();
                    }
                }
                if ev
                    .kinds
                    .iter()
                    .any(|k| matches!(k, EventKind::State | EventKind::Operation))
                {
                    m.apply_state();
                    window::rebuild_hero(&m);
                    window::refresh(app);
                    window::tell_if_stopped(app, &m);
                    window::tell_if_disk_full(app, &m);
                }
            }
        },
        Msg::Auto(req) => automation::handle(app, req),
        Msg::CopyDone(dir, p, r) => {
            if let Some(m) = app.machines.borrow().iter().find(|m| m.dir == dir).cloned() {
                display::copy_done(app, &m, p, r);
            }
        }
    }
}

/// Stop every machine this app has open, waiting for each, then quit.
pub fn quit_stopping(app: &Rc<App>) {
    let ops: Vec<_> = app
        .machines
        .borrow()
        .iter()
        .filter(|m| m.state.get().is_up())
        .filter_map(|m| {
            m.machine
                .stop(StopKind::Clean)
                .map_err(|e| eprintln!("origami-gtk: stopping {}: {e}", m.name))
                .ok()
        })
        .collect();
    let app = app.clone();
    glib::spawn_future_local(async move {
        let _ = gio::spawn_blocking(move || {
            for op in ops {
                op.wait(None);
            }
        })
        .await;
        app.app.quit();
    });
}

pub fn running_machines(app: &App) -> Vec<Rc<MachineUi>> {
    app.machines
        .borrow()
        .iter()
        .filter(|m| m.state.get().is_up())
        .cloned()
        .collect()
}

/// Quit, first confirming when disks are being copied or an install server is
/// running, then asking what to do with machines still running.
pub fn request_quit(app: &Rc<App>) {
    let names = app.core.copying();
    let win = app.windows.borrow().first().map(|w| w.win.clone());
    let Some(win) = win.filter(|_| !names.is_empty()) else {
        return quit_installs(app);
    };
    let app = app.clone();
    glib::spawn_future_local(async move {
        let kind = AlertKind::QuitCopying { names };
        if alerts::ask(&win, &kind).await == ButtonRole::Destructive {
            let core = app.core.clone();
            let _ = gtk::gio::spawn_blocking(move || core.stop_copying()).await;
            quit_installs(&app);
        }
    });
}

fn quit_installs(app: &Rc<App>) {
    let win = app.windows.borrow().first().map(|w| w.win.clone());
    let Some(win) = win.filter(|_| crate::install::install_running(None)) else {
        return quit_machines(app);
    };
    let app = app.clone();
    glib::spawn_future_local(async move {
        if crate::install::stop_install(&win, false).await {
            crate::install::stop_installs(&app, None);
            quit_stopping(&app);
        }
    });
}

/// Quit, asking what to do with machines still running. They outlive the app
/// by design: "keep running" is a real answer.
fn quit_machines(app: &Rc<App>) {
    let running = running_machines(app);
    let Some(win) = app.windows.borrow().first().map(|w| w.win.clone()) else {
        app.app.quit();
        return;
    };
    if running.is_empty() {
        app.app.quit();
        return;
    }
    let names: Vec<_> = running.iter().map(|m| m.name.clone()).collect();
    let app = app.clone();
    glib::spawn_future_local(async move {
        match alerts::ask(&win, &AlertKind::QuitRunning { names }).await {
            ButtonRole::Safe => app.app.quit(),
            ButtonRole::Destructive => quit_stopping(&app),
            ButtonRole::Cancel => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engines_start_runners_with_the_desktop_options() {
        let options = runner_options();
        assert!(options.disk_full_detection);
        assert!(!options.start_muted);
        assert_eq!(options, origami_engine::RunnerOptions::desktop());
    }
}
