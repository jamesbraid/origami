//! ORIGAMI_GUI_TRACE_LATENCY=PATH: a line "unix-microseconds tag detail" for
//! each step a pointer move and its picture go through in the viewer, to see
//! where the time between the mouse and the pixel goes. Tags: M motion sent
//! to the guest, H frame hook on an engine thread, P poll on the UI thread,
//! R end of a render. `tools/latency-report.py` reads it, with the frames
//! file the display writes under ORIGAMI_DISPLAY_TRACE_FRAMES.

use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static TRACE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

pub fn mark(tag: char, detail: &str) {
    let file = TRACE.get_or_init(|| {
        std::env::var_os("ORIGAMI_GUI_TRACE_LATENCY")
            .and_then(|p| std::fs::File::create(p).ok())
            .map(Mutex::new)
    });
    if let Some(f) = file {
        let us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_micros());
        let mut f = f.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(f, "{us} {tag} {detail}");
    }
}
