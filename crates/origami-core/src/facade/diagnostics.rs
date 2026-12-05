//! What the Diagnostics window says of one machine beyond its view: the
//! engine's own account of its run, the load, the folder and the logs, and the
//! home folder shown as `~` in what it gives for copying.

use super::CpuLoadReport;
use origami_engine::RunInfo;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// Replaces the home folder with `~` in text meant for a bug report.
#[derive(Clone, Debug, Default)]
pub struct Redactor {
    homes: Vec<String>,
    ignore_case: bool,
}

impl Redactor {
    /// `homes` are the folders to hide, such as USERPROFILE and HOME; each is
    /// found with either slash. `ignore_case` is for file systems that do.
    pub fn new(homes: &[&str], ignore_case: bool) -> Self {
        let mut found: Vec<String> = Vec::new();
        for home in homes {
            let home = home.trim_end_matches(['/', '\\']);
            if home.is_empty() {
                continue;
            }
            let other = if home.contains('\\') {
                home.replace('\\', "/")
            } else {
                home.replace('/', "\\")
            };
            for form in [home.to_string(), other] {
                if !found.contains(&form) {
                    found.push(form);
                }
            }
        }
        Self {
            homes: found,
            ignore_case,
        }
    }

    /// For this computer and this person.
    pub fn here() -> Self {
        let var = |name: &str| std::env::var(name).ok();
        // USERPROFILE is Windows's own, and first there; HOME may be set as well.
        let homes: Vec<String> = if cfg!(windows) {
            [var("USERPROFILE"), var("HOME")]
        } else {
            [var("HOME"), None]
        }
        .into_iter()
        .flatten()
        .collect();
        Self::new(
            &homes.iter().map(String::as_str).collect::<Vec<_>>(),
            cfg!(any(windows, target_os = "macos")),
        )
    }

    pub fn apply(&self, text: &str) -> String {
        self.homes.iter().fold(text.to_string(), |text, home| {
            replace_home(&text, home, self.ignore_case)
        })
    }
}

/// Replaces `home` with `~` where it starts a path: not inside a longer word
/// before it (`/mnt/home/jo`) and not running on into one after it (`/home/jo2`).
fn replace_home(text: &str, home: &str, ignore_case: bool) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    // `~` runs on into a short Windows name, JAMES~1.
    let after = |c: char| word(c) || "-.~".contains(c);
    // ASCII folding keeps every byte offset, so a match in the folded copy is one in the text.
    let fold = |s: &str| {
        if ignore_case {
            s.to_ascii_lowercase()
        } else {
            s.to_string()
        }
    };
    let (haystack, needle) = (fold(text), fold(home));
    let mut out = String::new();
    let mut last = 0;
    let mut from = 0;
    while let Some(at) = haystack[from..].find(&needle).map(|i| i + from) {
        let end = at + needle.len();
        let clear = !text[..at].chars().next_back().is_some_and(word)
            && !text[end..].chars().next().is_some_and(after);
        if clear {
            out += &text[last..at];
            out.push('~');
            last = end;
        }
        from = end;
    }
    out + &text[last..]
}

/// A logs folder's files and their sizes in bytes.
type LogFiles = Vec<(String, u64)>;

/// How long a look at the logs folder is trusted.
const LOGS_FRESH: Duration = Duration::from_secs(5);

/// What the Diagnostics rows read from disk, kept so a window that refreshes
/// every second does not read it every second. Each entry is for one run.
#[derive(Default)]
pub(crate) struct DiagCache {
    info: Option<(u64, RunInfo)>,
    logs: Option<(u64, Instant, LogFiles)>,
}

impl DiagCache {
    /// How run `serial` was started. It cannot change within a run, so it is
    /// read once, unless the engine had nothing to say yet: that is asked again.
    pub(crate) fn run_info(&mut self, serial: u64, read: impl FnOnce() -> RunInfo) -> RunInfo {
        if let Some((s, info)) = &self.info {
            if *s == serial {
                return info.clone();
            }
        }
        let info = read();
        if info != RunInfo::default() {
            self.info = Some((serial, info.clone()));
        }
        info
    }

    /// The logs folder's files, as they were at most [`LOGS_FRESH`] ago.
    pub(crate) fn logs(
        &mut self,
        serial: u64,
        now: Instant,
        read: impl FnOnce() -> LogFiles,
    ) -> LogFiles {
        if let Some((s, at, files)) = &self.logs {
            if *s == serial && now.saturating_duration_since(*at) < LOGS_FRESH {
                return files.clone();
            }
        }
        let files = read();
        self.logs = Some((serial, now, files.clone()));
        files
    }
}

/// What the CPU sampler has: the emulated CPUs' threads, and the whole engine
/// process in percent of one CPU where the engine has one to measure.
#[derive(Clone, Debug)]
pub struct CpuUse {
    pub emulated: CpuLoadReport,
    pub process_pct: Option<f32>,
}

/// What the run rows are made of; a field is `None` where it does not apply,
/// such as the load of a machine that is not running.
#[derive(Clone, Debug)]
pub struct MachineFacts {
    /// Now, to say how long ago the run started.
    pub at: SystemTime,
    pub engine_version: Option<String>,
    pub started: Option<SystemTime>,
    pub resets: Option<u32>,
    pub cpu: Option<CpuUse>,
    pub folder: PathBuf,
    /// The files of the logs folder and their sizes in bytes.
    pub logs: Vec<(String, u64)>,
    /// The engine's program and arguments, if it is a program.
    pub command_line: Vec<String>,
}

/// The files of a logs folder by name, with their sizes; none where it is missing.
pub(crate) fn log_files(dir: &std::path::Path) -> Vec<(String, u64)> {
    let mut files: Vec<(String, u64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            Some((e.file_name().to_string_lossy().into_owned(), meta.len()))
        })
        .collect();
    files.sort();
    files
}

/// `2026-12-05 21:03:22 UTC`.
pub(crate) fn utc_time(secs: u64) -> String {
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    // Days since 1970-01-01 to a civil date: era, year of era, then the month from March.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// How long ago, such as `just now` or `3 minutes ago`.
pub(crate) fn ago(secs: u64) -> String {
    let (n, unit) = match secs {
        0..=4 => return "just now".into(),
        5..=59 => (secs, "second"),
        60..=3599 => (secs / 60, "minute"),
        3600..=86_399 => (secs / 3600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// A file size, such as `41 MB` or `3 KB`.
pub(crate) fn file_size(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1_000..=999_999 => format!("{} KB", bytes / 1_000),
        1_000_000..=999_999_999 => format!("{} MB", bytes / 1_000_000),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

/// The arguments as one line to paste, quoting those with spaces.
pub(crate) fn command_line(args: &[String]) -> String {
    let plain = |a: &str| {
        !a.is_empty()
            && a.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c))
    };
    args.iter()
        .map(|a| {
            if plain(a) {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redactor(homes: &[&str], ignore_case: bool) -> Redactor {
        Redactor::new(homes, ignore_case)
    }

    #[test]
    fn the_home_folder_becomes_a_tilde_and_only_whole_names_are_replaced() {
        let r = redactor(&["/home/jamie"], false);
        assert_eq!(
            r.apply("file=/home/jamie/Origami/fuel/drives/d.img,id=a"),
            "file=~/Origami/fuel/drives/d.img,id=a"
        );
        assert_eq!(r.apply("/home/jamie"), "~");
        assert_eq!(r.apply("/home/jamie2/a"), "/home/jamie2/a");
    }

    #[test]
    fn a_home_inside_a_longer_path_is_left_alone() {
        let r = redactor(&["/home/james"], false);
        assert_eq!(r.apply("/mnt/home/james/x"), "/mnt/home/james/x");
        assert_eq!(r.apply("a=/home/james/x"), "a=~/x");
    }

    #[test]
    fn a_windows_home_is_found_whichever_way_its_slashes_lean() {
        let r = redactor(&[r"C:\Users\jamie"], false);
        assert_eq!(r.apply(r"C:\Users\jamie\Origami\fuel"), r"~\Origami\fuel");
        assert_eq!(
            r.apply("file=C:/Users/jamie/Origami/fuel"),
            "file=~/Origami/fuel"
        );
    }

    #[test]
    fn windows_and_macos_paths_match_whatever_the_case() {
        let r = redactor(&[r"C:\Users\Jamie"], true);
        assert_eq!(r.apply(r"c:\users\JAMIE\Origami"), r"~\Origami");
        let r = redactor(&["/Users/Jamie"], true);
        assert_eq!(r.apply("/users/jamie/Origami"), "~/Origami");
        // Linux keeps case: another name is another folder.
        let r = redactor(&["/home/jamie"], false);
        assert_eq!(r.apply("/home/Jamie/x"), "/home/Jamie/x");
    }

    #[test]
    fn a_short_windows_name_for_the_folder_is_not_the_folder() {
        let r = redactor(&[r"C:\Users\James"], true);
        assert_eq!(r.apply(r"C:\Users\JAMES~1\x"), r"C:\Users\JAMES~1\x");
        assert_eq!(r.apply(r"C:\Users\James\x"), r"~\x");
        assert_eq!(r.apply(r"'C:\Users\James'"), "'~'");
    }

    #[test]
    fn each_home_the_computer_names_is_replaced() {
        // Windows names USERPROFILE and may also set HOME, as a POSIX shell does.
        let r = redactor(&[r"C:\Users\jamie", "/c/Users/jamie"], true);
        assert_eq!(r.apply(r"C:\Users\jamie\a /c/Users/jamie/b"), r"~\a ~/b");
    }

    #[test]
    fn only_the_home_folder_is_replaced() {
        let r = redactor(&["/home/james"], false);
        for kept in [
            "root=/dev/sda1 user=james host=octane-host",
            "~/Origami/octane-host/drives/james.img",
            "user,net=10.98.0.0/24,hostfwd=tcp:127.0.0.1:2222-:22",
            "QEMU 9.2.0.1 (sgi-origami 11.1.90-6)",
        ] {
            assert_eq!(r.apply(kept), kept);
        }
    }

    #[test]
    fn nothing_is_hidden_without_something_to_hide() {
        let r = Redactor::default();
        assert_eq!(r.apply("/home/jamie/x"), "/home/jamie/x");
    }

    #[test]
    fn how_a_run_started_is_read_once_unless_it_was_empty() {
        let mut cache = DiagCache::default();
        let info = RunInfo {
            version: Some("1".into()),
            ..Default::default()
        };
        let reads = std::cell::Cell::new(0);
        let ask = |cache: &mut DiagCache, serial| {
            cache.run_info(serial, || {
                reads.set(reads.get() + 1);
                if reads.get() == 1 {
                    RunInfo::default()
                } else {
                    info.clone()
                }
            })
        };
        assert_eq!(ask(&mut cache, 1), RunInfo::default());
        assert!(ask(&mut cache, 1).version.is_some());
        assert!(ask(&mut cache, 1).version.is_some());
        assert_eq!(reads.get(), 2);
        ask(&mut cache, 2);
        assert_eq!(reads.get(), 3);
    }

    #[test]
    fn the_logs_are_listed_again_after_a_few_seconds_or_a_new_run() {
        let mut cache = DiagCache::default();
        let t0 = Instant::now();
        let reads = std::cell::Cell::new(0);
        let look = |cache: &mut DiagCache, serial, at| {
            cache.logs(serial, at, || {
                reads.set(reads.get() + 1);
                vec![("runner.log".into(), reads.get())]
            })
        };
        assert_eq!(look(&mut cache, 1, t0)[0].1, 1);
        assert_eq!(look(&mut cache, 1, t0 + Duration::from_secs(4))[0].1, 1);
        assert_eq!(look(&mut cache, 1, t0 + Duration::from_secs(5))[0].1, 2);
        assert_eq!(look(&mut cache, 2, t0 + Duration::from_secs(5))[0].1, 3);
    }

    #[test]
    fn a_run_started_a_while_ago_says_when_and_how_long() {
        assert_eq!(utc_time(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc_time(1_796_504_602), "2026-12-05 21:03:22 UTC");
        assert_eq!(utc_time(1_709_164_800 + 86_399), "2024-02-29 23:59:59 UTC");
        let words: Vec<_> = [
            0,
            4,
            5,
            59,
            60,
            119,
            3599,
            3600,
            7200,
            86_399,
            86_400,
            3 * 86_400,
        ]
        .map(ago)
        .into();
        assert_eq!(
            words,
            [
                "just now",
                "just now",
                "5 seconds ago",
                "59 seconds ago",
                "1 minute ago",
                "1 minute ago",
                "59 minutes ago",
                "1 hour ago",
                "2 hours ago",
                "23 hours ago",
                "1 day ago",
                "3 days ago"
            ]
        );
    }

    #[test]
    fn log_sizes_read_in_the_unit_that_fits() {
        let sizes: Vec<_> = [0, 999, 3_000, 3_400, 41_000_000, 1_500_000_000]
            .map(file_size)
            .into();
        assert_eq!(sizes, ["0 B", "999 B", "3 KB", "3 KB", "41 MB", "1.5 GB"]);
    }

    #[test]
    fn the_logs_folder_lists_its_files_by_name_and_a_missing_one_lists_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(log_files(&dir.path().join("logs")), []);
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(logs.join("a-folder")).unwrap();
        std::fs::write(logs.join("serial.log"), vec![0; 3_000]).unwrap();
        std::fs::write(logs.join("runner.log"), vec![0; 41_000_000]).unwrap();
        assert_eq!(
            log_files(&logs),
            [
                ("runner.log".to_string(), 41_000_000),
                ("serial.log".to_string(), 3_000)
            ]
        );
    }

    #[test]
    fn the_command_line_quotes_only_what_needs_it() {
        let args = |a: &[&str]| command_line(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(args(&["qemu", "-m", "256"]), "qemu -m 256");
        assert_eq!(
            args(&["qemu", "-drive", "file=/a b/c.img", "", "it's"]),
            r#"qemu -drive 'file=/a b/c.img' '' 'it'\''s'"#
        );
    }
}
