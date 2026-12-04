//! Which machine each window shows: the library window's selection, and the
//! machine windows that hold one machine each. Pure state, so tests need no app.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// A window's id; the library window's is [`WindowId::LIBRARY`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u32);

impl WindowId {
    pub const LIBRARY: WindowId = WindowId(0);
}

/// A library row, in the order the apps show them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRow {
    pub key: String,
    /// The machine is up: running, paused or stopping.
    pub running: bool,
}

/// What the library window shows after a selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// The machine fills the main area.
    Here,
    /// The machine is in this window; the main area says so.
    InWindow(WindowId),
}

/// A machine window the apps should open or raise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedWindow {
    pub id: WindowId,
    /// False when the machine already had a window, which is to be raised.
    pub created: bool,
}

/// What [`Workspace::restore`] gives back for the app to act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restored {
    pub selected: Option<String>,
    /// Machine windows to open, for machines that are running now.
    pub windows: Vec<(WindowId, String)>,
    pub sidebar: bool,
}

/// The earlier selections kept for the fallback when a machine moves out.
const HISTORY: usize = 8;

struct State {
    rows: Vec<WorkspaceRow>,
    selected: Option<String>,
    history: Vec<String>,
    windows: Vec<(WindowId, String)>,
    next: u32,
    sidebar: bool,
}

pub struct Workspace(Mutex<State>);

impl Default for Workspace {
    fn default() -> Self {
        Workspace(Mutex::new(State {
            rows: vec![],
            selected: None,
            history: vec![],
            windows: vec![],
            next: 1,
            sidebar: true,
        }))
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    selected: Option<String>,
    windows: Vec<String>,
    sidebar: bool,
}

impl State {
    fn index(&self, key: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.key == key)
    }

    fn window_of(&self, key: &str) -> Option<WindowId> {
        self.windows.iter().find(|(_, k)| k == key).map(|(w, _)| *w)
    }

    fn shown(&self, key: &str) -> Shown {
        self.window_of(key).map_or(Shown::Here, Shown::InWindow)
    }

    fn set_selected(&mut self, key: Option<String>) {
        if self.selected == key {
            return;
        }
        if let Some(old) = self.selected.take() {
            self.history.retain(|k| *k != old);
            self.history.push(old);
            if self.history.len() > HISTORY {
                self.history.remove(0);
            }
        }
        self.selected = key;
    }

    /// The first acceptable row after `at`, else the nearest one above it.
    fn neighbour(rows: &[WorkspaceRow], at: usize, ok: impl Fn(&str) -> bool) -> Option<String> {
        let after = rows.iter().skip(at + 1);
        let before = rows.iter().take(at).rev();
        after
            .chain(before)
            .find(|r| ok(&r.key))
            .map(|r| r.key.clone())
    }
}

impl Workspace {
    pub fn new() -> Self {
        Self::default()
    }

    /// The library listed these rows, in order. A selection that went falls back
    /// to the next row, else the one above. Returns windows whose machine went.
    pub fn library_changed(&self, rows: Vec<WorkspaceRow>) -> Vec<WindowId> {
        Self::apply_rows(&mut self.0.lock().unwrap(), rows)
    }

    fn apply_rows(s: &mut State, rows: Vec<WorkspaceRow>) -> Vec<WindowId> {
        let old = std::mem::replace(&mut s.rows, rows);
        let keys: Vec<String> = s.rows.iter().map(|r| r.key.clone()).collect();
        if let Some(key) = s.selected.clone().filter(|k| !keys.contains(k)) {
            let at = old.iter().position(|r| r.key == key).unwrap_or(0);
            s.selected = State::neighbour(&old, at, |k| keys.iter().any(|x| x == k));
        }
        s.history.retain(|k| keys.contains(k));
        let (kept, closed): (Vec<_>, Vec<_>) = std::mem::take(&mut s.windows)
            .into_iter()
            .partition(|(_, k)| keys.contains(k));
        s.windows = kept;
        closed.into_iter().map(|(w, _)| w).collect()
    }

    /// A machine left the library: [`Workspace::library_changed`] without it.
    pub fn machine_removed(&self, key: &str) -> Vec<WindowId> {
        let mut s = self.0.lock().unwrap();
        let rows = s.rows.iter().filter(|r| r.key != key).cloned().collect();
        Self::apply_rows(&mut s, rows)
    }

    /// Forget every selection and window, for another library folder.
    pub fn reset(&self) -> Vec<WindowId> {
        let mut s = self.0.lock().unwrap();
        s.rows.clear();
        s.selected = None;
        s.history.clear();
        std::mem::take(&mut s.windows)
            .into_iter()
            .map(|(w, _)| w)
            .collect()
    }

    /// Select `key` in the library window. A machine window has one machine
    /// and ignores this. `None` for an unknown window or machine.
    pub fn select(&self, window: WindowId, key: &str) -> Option<Shown> {
        let mut s = self.0.lock().unwrap();
        if window != WindowId::LIBRARY || s.index(key).is_none() {
            return None;
        }
        s.set_selected(Some(key.to_string()));
        Some(s.shown(key))
    }

    /// Select the machine in row `n`, counting from 1.
    pub fn select_index(&self, window: WindowId, n: usize) -> Option<Shown> {
        let key = {
            let s = self.0.lock().unwrap();
            s.rows.get(n.checked_sub(1)?)?.key.clone()
        };
        self.select(window, &key)
    }

    /// Select the next (`delta` above 0) or previous running machine in row order,
    /// wrapping and skipping machines in other windows.
    pub fn step(&self, window: WindowId, delta: i32) -> Option<String> {
        let mut s = self.0.lock().unwrap();
        if window != WindowId::LIBRARY || delta == 0 {
            return None;
        }
        let n = s.rows.len() as i64;
        let from = match s.selected.as_deref().and_then(|k| s.index(k)) {
            Some(i) => i as i64,
            None if delta > 0 => -1,
            None => n,
        };
        let step = if delta > 0 { 1 } else { -1 };
        let found = (1..=n)
            .map(|i| (from + step * i).rem_euclid(n.max(1)) as usize)
            .map(|i| &s.rows[i])
            .find(|r| r.running && s.window_of(&r.key).is_none())
            .map(|r| r.key.clone())?;
        s.set_selected(Some(found.clone()));
        Some(found)
    }

    /// The machine the library window shows, or the one a machine window holds.
    pub fn selection(&self, window: WindowId) -> Option<String> {
        let s = self.0.lock().unwrap();
        if window == WindowId::LIBRARY {
            return s.selected.clone();
        }
        s.windows
            .iter()
            .find(|(w, _)| *w == window)
            .map(|(_, k)| k.clone())
    }

    /// Where `key` is shown apart from the library window, if anywhere.
    pub fn window_of(&self, key: &str) -> Option<WindowId> {
        self.0.lock().unwrap().window_of(key)
    }

    /// The machine windows, in the order they were made.
    pub fn machine_windows(&self) -> Vec<(WindowId, String)> {
        self.0.lock().unwrap().windows.clone()
    }

    /// Give `key` a window of its own, or name the one it has. A selection it
    /// leaves goes to the one before, else the next row.
    pub fn open_in_new_window(&self, key: &str) -> Option<OpenedWindow> {
        let mut s = self.0.lock().unwrap();
        s.index(key)?;
        if let Some(id) = s.window_of(key) {
            return Some(OpenedWindow { id, created: false });
        }
        let id = WindowId(s.next);
        s.next += 1;
        s.windows.push((id, key.to_string()));
        if s.selected.as_deref() == Some(key) {
            let earlier = s
                .history
                .iter()
                .rev()
                .find(|k| k.as_str() != key && s.index(k).is_some())
                .cloned();
            let next = earlier.or_else(|| {
                let at = s.index(key)?;
                State::neighbour(&s.rows, at, |k| k != key)
            });
            s.selected = next;
        }
        Some(OpenedWindow { id, created: true })
    }

    /// A machine window closed: the keys it held. The machine is not
    /// selected again; the library window keeps whatever it shows.
    pub fn close_window(&self, window: WindowId) -> Vec<String> {
        let mut s = self.0.lock().unwrap();
        match s.windows.iter().position(|(w, _)| *w == window) {
            Some(i) => vec![s.windows.remove(i).1],
            None => vec![],
        }
    }

    pub fn set_sidebar_shown(&self, shown: bool) {
        self.0.lock().unwrap().sidebar = shown;
    }

    pub fn sidebar_shown(&self) -> bool {
        self.0.lock().unwrap().sidebar
    }

    /// The text for the app to keep: the selection, the machine windows whose
    /// machines run now, and whether the sidebar shows.
    pub fn state(&self) -> String {
        let s = self.0.lock().unwrap();
        let running = |k: &String| s.rows.iter().any(|r| &r.key == k && r.running);
        let saved = Saved {
            selected: s.selected.clone(),
            windows: s
                .windows
                .iter()
                .map(|(_, k)| k)
                .filter(|k| running(k))
                .cloned()
                .collect(),
            sidebar: s.sidebar,
        };
        serde_json::to_string(&saved).unwrap_or_default()
    }

    /// Apply saved text after the library is listed. Stale keys and machines
    /// that are not running are ignored, and bad text restores nothing.
    pub fn restore(&self, text: &str) -> Restored {
        let saved: Saved = serde_json::from_str(text).unwrap_or(Saved {
            selected: None,
            windows: vec![],
            sidebar: true,
        });
        let mut s = self.0.lock().unwrap();
        s.sidebar = saved.sidebar;
        s.selected = saved.selected.filter(|k| s.index(k).is_some());
        for key in saved.windows {
            let up = s.index(&key).is_some_and(|i| s.rows[i].running);
            if up && s.window_of(&key).is_none() {
                let id = WindowId(s.next);
                s.next += 1;
                s.windows.push((id, key));
            }
        }
        Restored {
            selected: s.selected.clone(),
            windows: s.windows.clone(),
            sidebar: s.sidebar,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIB: WindowId = WindowId::LIBRARY;

    fn rows(spec: &[(&str, bool)]) -> Vec<WorkspaceRow> {
        spec.iter()
            .map(|(k, up)| WorkspaceRow {
                key: (*k).into(),
                running: *up,
            })
            .collect()
    }

    fn four() -> Workspace {
        let w = Workspace::new();
        w.library_changed(rows(&[("a", true), ("b", false), ("c", true), ("d", true)]));
        w
    }

    #[test]
    fn nothing_is_selected_until_asked() {
        let w = four();
        assert_eq!(w.selection(LIB), None);
        assert_eq!(w.select(LIB, "b"), Some(Shown::Here));
        assert_eq!(w.selection(LIB).as_deref(), Some("b"));
        assert_eq!(w.select(LIB, "nope"), None);
        assert_eq!(w.select(WindowId(7), "a"), None);
    }

    #[test]
    fn rows_one_to_nine_are_places_in_the_list() {
        let w = four();
        assert_eq!(w.select_index(LIB, 3), Some(Shown::Here));
        assert_eq!(w.selection(LIB).as_deref(), Some("c"));
        assert_eq!(w.select_index(LIB, 0), None);
        assert_eq!(w.select_index(LIB, 5), None);
    }

    #[test]
    fn a_removed_selection_falls_to_the_next_row_then_the_one_above() {
        let w = four();
        w.select(LIB, "b");
        w.machine_removed("b");
        assert_eq!(w.selection(LIB).as_deref(), Some("c"));
        w.select(LIB, "d");
        w.machine_removed("d");
        assert_eq!(w.selection(LIB).as_deref(), Some("c"));
        w.machine_removed("c");
        w.machine_removed("a");
        assert_eq!(w.selection(LIB), None);
    }

    #[test]
    fn an_unrelated_removal_keeps_the_selection() {
        let w = four();
        w.select(LIB, "c");
        w.machine_removed("a");
        assert_eq!(w.selection(LIB).as_deref(), Some("c"));
    }

    #[test]
    fn step_visits_running_machines_in_row_order_and_wraps() {
        let w = four();
        assert_eq!(w.step(LIB, 1).as_deref(), Some("a"));
        assert_eq!(w.step(LIB, 1).as_deref(), Some("c"));
        assert_eq!(w.step(LIB, 1).as_deref(), Some("d"));
        assert_eq!(w.step(LIB, 1).as_deref(), Some("a"));
        assert_eq!(w.step(LIB, -1).as_deref(), Some("d"));
        // From a stopped row, the next running one in the direction.
        w.select(LIB, "b");
        assert_eq!(w.step(LIB, -1).as_deref(), Some("a"));
        w.select(LIB, "b");
        assert_eq!(w.step(LIB, 1).as_deref(), Some("c"));
    }

    #[test]
    fn step_from_nothing_starts_at_an_end_and_none_running_stays_put() {
        let w = four();
        assert_eq!(w.step(LIB, -1).as_deref(), Some("d"));
        let none = Workspace::new();
        none.library_changed(rows(&[("a", false)]));
        none.select(LIB, "a");
        assert_eq!(none.step(LIB, 1), None);
        assert_eq!(none.selection(LIB).as_deref(), Some("a"));
    }

    #[test]
    fn step_skips_machines_in_other_windows() {
        let w = four();
        w.open_in_new_window("c").unwrap();
        w.select(LIB, "a");
        assert_eq!(w.step(LIB, 1).as_deref(), Some("d"));
    }

    #[test]
    fn a_machine_in_its_own_window_is_selected_as_a_page_not_taken() {
        let w = four();
        let opened = w.open_in_new_window("c").unwrap();
        assert!(opened.created);
        assert_eq!(w.select(LIB, "c"), Some(Shown::InWindow(opened.id)));
        assert_eq!(w.selection(opened.id).as_deref(), Some("c"));
        // A second request names the first window.
        let again = w.open_in_new_window("c").unwrap();
        assert_eq!((again.id, again.created), (opened.id, false));
    }

    #[test]
    fn moving_the_selection_out_returns_to_the_one_before_it() {
        let w = four();
        w.select(LIB, "a");
        w.select(LIB, "d");
        w.open_in_new_window("d").unwrap();
        assert_eq!(w.selection(LIB).as_deref(), Some("a"));
        // With no history, the next row, else the one above.
        let w = four();
        w.select(LIB, "b");
        w.open_in_new_window("b").unwrap();
        assert_eq!(w.selection(LIB).as_deref(), Some("c"));
        let w = Workspace::new();
        w.library_changed(rows(&[("a", true)]));
        w.select(LIB, "a");
        w.open_in_new_window("a").unwrap();
        assert_eq!(w.selection(LIB), None);
    }

    #[test]
    fn opening_an_unselected_machine_leaves_the_selection() {
        let w = four();
        w.select(LIB, "a");
        w.open_in_new_window("d").unwrap();
        assert_eq!(w.selection(LIB).as_deref(), Some("a"));
    }

    #[test]
    fn closing_a_machine_window_keeps_the_library_as_it_is() {
        let w = four();
        let id = w.open_in_new_window("c").unwrap().id;
        w.select(LIB, "a");
        assert_eq!(w.close_window(id), ["c"]);
        assert_eq!(w.selection(LIB).as_deref(), Some("a"));
        assert_eq!(w.window_of("c"), None);
        assert!(w.close_window(id).is_empty());
        assert!(w.close_window(LIB).is_empty());
    }

    #[test]
    fn a_machine_window_goes_with_its_machine() {
        let w = four();
        let id = w.open_in_new_window("c").unwrap().id;
        assert_eq!(w.machine_removed("c"), [id]);
        assert!(w.machine_windows().is_empty());
    }

    #[test]
    fn state_restores_the_selection_and_windows_of_running_machines() {
        let w = four();
        w.select(LIB, "d");
        w.open_in_new_window("c").unwrap();
        w.open_in_new_window("b").unwrap();
        w.set_sidebar_shown(false);
        let text = w.state();

        let fresh = four();
        let r = fresh.restore(&text);
        assert_eq!(r.selected.as_deref(), Some("d"));
        // b was stopped, so it joins the list quietly.
        let keys: Vec<_> = r.windows.iter().map(|(_, k)| k.as_str()).collect();
        assert_eq!(keys, ["c"]);
        assert!(!r.sidebar);
        assert_eq!(fresh.selection(r.windows[0].0).as_deref(), Some("c"));
    }

    #[test]
    fn restore_ignores_keys_that_no_longer_exist_and_bad_text() {
        let w = four();
        w.select(LIB, "d");
        w.open_in_new_window("c").unwrap();
        let text = w.state();
        let fresh = Workspace::new();
        fresh.library_changed(rows(&[("a", true), ("c", false)]));
        let r = fresh.restore(&text);
        assert_eq!((r.selected, r.windows.len()), (None, 0));
        let r = fresh.restore("not json");
        assert_eq!((r.selected, r.windows.len(), r.sidebar), (None, 0, true));
    }

    #[test]
    fn reset_forgets_everything_for_another_library() {
        let w = four();
        w.select(LIB, "a");
        let id = w.open_in_new_window("c").unwrap().id;
        assert_eq!(w.reset(), [id]);
        w.library_changed(rows(&[("x", true)]));
        assert_eq!(w.selection(LIB), None);
    }
}
