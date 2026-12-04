//! The selection model through the control plane.
#![cfg(feature = "fake")]

use origami_ffi::*;

fn rows(spec: &[(&str, bool)]) -> Vec<OrigamiWorkspaceRow> {
    spec.iter()
        .map(|(key, running)| OrigamiWorkspaceRow {
            key: (*key).into(),
            running: *running,
        })
        .collect()
}

#[test]
fn selection_windows_and_saved_state_round_trip() {
    let lib = origami_library_window();
    let w = OrigamiWorkspace::new();
    w.library_changed(rows(&[("a", true), ("b", true), ("c", false)]));
    assert_eq!(w.select_index(lib, 2), Some(OrigamiShown::Here));
    assert_eq!(w.step(lib, 1).as_deref(), Some("a"));
    let opened = w.open_in_new_window("a".into()).unwrap();
    assert!(opened.created);
    assert_eq!(
        w.select(lib, "a".into()),
        Some(OrigamiShown::InWindow {
            window: opened.window
        })
    );
    assert_eq!(w.selection(opened.window).as_deref(), Some("a"));
    let text = w.state();

    let fresh = OrigamiWorkspace::new();
    fresh.library_changed(rows(&[("a", true), ("c", false)]));
    let r = fresh.restore(text);
    assert_eq!(r.selected.as_deref(), Some("a"));
    assert_eq!(r.windows.len(), 1);
    assert_eq!(fresh.close_window(r.windows[0].window), ["a"]);
}

#[test]
fn the_words_for_a_machine_in_its_own_window() {
    assert_eq!(
        origami_row_in_own_window("fuel, Fuel, Running".into()),
        "fuel, Fuel, Running, in its own window"
    );
    assert_eq!(
        origami_in_own_window("fuel".into()).bring_back,
        "Bring back"
    );
    assert_eq!(
        origami_showing("fuel".into(), OrigamiShownState::Running),
        "Showing fuel, running"
    );
}
