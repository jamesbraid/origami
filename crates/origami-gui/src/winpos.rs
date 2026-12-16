//! Where the main window was last, kept between runs.

use std::path::PathBuf;

/// The window's outer position and inner size, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geom {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

fn file() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if let Some(s) = std::env::var_os("XDG_STATE_HOME") {
        Some(PathBuf::from(s))
    } else {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state"))
    }?;
    Some(base.join("origami").join("gui-window.json"))
}

pub fn load() -> Option<Geom> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(file()?).ok()?).ok()?;
    let n = |k: &str| v.get(k)?.as_i64();
    Some(Geom {
        x: i32::try_from(n("x")?).ok()?,
        y: i32::try_from(n("y")?).ok()?,
        w: u32::try_from(n("w")?).ok()?,
        h: u32::try_from(n("h")?).ok()?,
    })
}

pub fn save(g: Geom) {
    let Some(path) = file() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = format!(
        "{{\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}\n",
        g.x, g.y, g.w, g.h
    );
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Whether a window at `g` can be reached: its title bar's left part lies on
/// one of `screens` (x, y, w, h). A screen that has gone since the last run
/// must not leave the window out of sight.
pub fn reachable(g: Geom, screens: &[(i32, i32, u32, u32)]) -> bool {
    screens.iter().any(|&(sx, sy, sw, sh)| {
            let (px, py) = (g.x + 100, g.y + 10);
            px >= sx && px < sx + sw as i32 && py >= sy && py < sy + sh as i32
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_on_a_screen_that_is_gone_is_not_restored() {
        let g = Geom { x: 2000, y: 100, w: 800, h: 600 };
        assert!(reachable(g, &[(0, 0, 1920, 1080), (1920, 0, 1920, 1080)]));
        assert!(!reachable(g, &[(0, 0, 1920, 1080)]));
    }
}
