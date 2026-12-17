//! Guest audio: which host backend QEMU is given.
//!
//! QEMU lists the backends it was built with under `-audiodev help`. The
//! launch takes the first one this OS prefers; a QEMU without any of them,
//! or one that cannot be asked, gets `-audio none` and a note, because a
//! machine without sound is better than one that does not start.

use std::path::Path;

/// The backends each OS offers, best first.
pub const PREFERRED: &[&str] = if cfg!(target_os = "android") {
    &["aaudio"]
} else if cfg!(target_os = "macos") {
    &["coreaudio"]
} else if cfg!(windows) {
    &["wasapi", "dsound"]
} else {
    &["pipewire", "pa"]
};

/// The backend names `qemu` reports under `-audiodev help`, or None if it
/// could not be asked.
pub fn available(qemu: &Path) -> Option<Vec<String>> {
    let output = origami_machine::supervisor::output(
        crate::runtime::packaged_command(qemu).args(["-audiodev", "help"]),
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.ends_with(':'))
            .map(str::to_owned)
            .collect(),
    )
}

/// The first preferred backend among `available`.
pub fn choose(available: &[String]) -> Option<&'static str> {
    PREFERRED
        .iter()
        .copied()
        .find(|name| available.iter().any(|a| a == name))
}

/// What the host can do to a guest's sound output once QEMU runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAudio {
    /// The guest has no host sound, so there is nothing to mute.
    Silent,
    /// Every audiodev has a `muted` property, set with `qom-set` on `/audiodevs/hostaudio`.
    Mutable,
}

impl HostAudio {
    /// What the `-audio` option among `args` gives the guest.
    pub fn of(args: &[String]) -> Self {
        match args.windows(2).find(|pair| pair[0] == "-audio") {
            Some(pair) if pair[1] != "none" => Self::Mutable,
            _ => Self::Silent,
        }
    }
}

/// Every backend is named, so the host can mute it; `muted` starts it silent.
fn audio_option(driver: &str, muted: bool) -> String {
    let muted = if muted { ",muted=on" } else { "" };
    format!("driver={driver},id=hostaudio{muted}")
}

/// The `-audio` option for a launch with `qemu`, and the note to print when
/// the guest ends up without sound. `enabled` false is the user's choice,
/// which needs no note. `muted` starts the backend muted.
pub fn arguments(qemu: &Path, enabled: bool, muted: bool) -> (Vec<String>, Option<String>) {
    if !enabled {
        return choose_arguments(None, false, muted);
    }
    choose_arguments(available(qemu), true, muted)
}

/// [`arguments`] given the backends QEMU reported, or None if it could not be asked.
fn choose_arguments(
    list: Option<Vec<String>>,
    enabled: bool,
    muted: bool,
) -> (Vec<String>, Option<String>) {
    let none = |note: Option<String>| (vec!["-audio".into(), "none".into()], note);
    if !enabled {
        return none(None);
    }
    match list {
        None => none(Some(
            "guest audio is off: could not ask QEMU which audio backends it has".into(),
        )),
        Some(list) => match choose(&list) {
            Some(driver) => (vec!["-audio".into(), audio_option(driver, muted)], None),
            None => none(Some(format!(
                "guest audio is off: this QEMU has none of the {} backends ({})",
                std::env::consts::OS,
                PREFERRED.join(", ")
            ))),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn every_backend_is_named_so_it_can_be_muted() {
        for driver in ["aaudio", "pipewire", "pa", "coreaudio", "wasapi", "dsound"] {
            assert_eq!(
                audio_option(driver, false),
                format!("driver={driver},id=hostaudio")
            );
            assert_eq!(
                audio_option(driver, true),
                format!("driver={driver},id=hostaudio,muted=on")
            );
        }
    }

    #[test]
    fn starting_muted_reaches_the_audio_option() {
        let list = names(&[PREFERRED[0]]);
        let (args, note) = choose_arguments(Some(list.clone()), true, true);
        assert_eq!(
            args,
            [
                "-audio",
                &format!("driver={},id=hostaudio,muted=on", PREFERRED[0])
            ]
        );
        assert_eq!(note, None);
        let (args, _) = choose_arguments(Some(list.clone()), true, false);
        assert!(!args[1].contains("muted"));
        // Audio off leaves nothing to mute.
        assert_eq!(
            choose_arguments(Some(list), false, true).0,
            ["-audio", "none"]
        );
    }

    #[test]
    fn the_audio_option_says_what_the_host_can_do() {
        let args = |option: &str| vec!["-M".into(), "x".into(), "-audio".into(), option.into()];
        assert_eq!(HostAudio::of(&args("none")), HostAudio::Silent);
        for driver in [
            "driver=pa,id=hostaudio",
            "driver=pipewire,id=hostaudio,muted=on",
        ] {
            assert_eq!(HostAudio::of(&args(driver)), HostAudio::Mutable);
        }
        assert_eq!(HostAudio::of(&[]), HostAudio::Silent);
    }

    #[test]
    fn the_first_preferred_backend_wins() {
        let all = names(&[
            "none",
            "alsa",
            "pa",
            "pipewire",
            "coreaudio",
            "wasapi",
            "dsound",
        ]);
        assert_eq!(choose(&all), Some(PREFERRED[0]));
        assert_eq!(choose(&names(&["none", "alsa", "sdl"])), None);
    }

    #[test]
    fn a_backend_further_down_the_list_is_used_when_the_first_is_missing() {
        let second = names(&[PREFERRED[PREFERRED.len() - 1]]);
        assert_eq!(choose(&second), Some(PREFERRED[PREFERRED.len() - 1]));
    }

    #[test]
    fn turning_audio_off_asks_nothing_and_says_nothing() {
        let (args, note) = arguments(Path::new("/no/such/qemu"), false, false);
        assert_eq!(args, ["-audio", "none"]);
        assert_eq!(note, None);
    }

    #[test]
    fn a_qemu_that_cannot_be_asked_gets_no_audio_and_a_note() {
        let (args, note) = arguments(Path::new("/no/such/qemu"), true, false);
        assert_eq!(args, ["-audio", "none"]);
        assert!(note.unwrap().contains("guest audio is off"));
    }
}
