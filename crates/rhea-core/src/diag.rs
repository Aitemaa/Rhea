//! Always-on session log, crash records, freeze watchdog and shareable debug report.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::clock::{time_of_day, timestamp_slug};
use crate::health::{Finding, summarize_log};

const CLEAN_EXIT: &str = "exit clean";
const UNCLEAN_NOTE: &str = "previous run ended unexpectedly";
const MAX_LOG_BYTES: u64 = 20 * 1024 * 1024;
const REPORT_LOG_TAIL_BYTES: u64 = 1024 * 1024;
const REPORT_LOGS: usize = 3;
const STUCK_AFTER_MS: u64 = 3_000;
const DEBUG_SYNC_INTERVAL: Duration = Duration::from_secs(5);
const KEEP_FILES: [(&str, &str, usize); 4] = [
    ("rhea-", ".log", 10),
    ("crash-", ".txt", 10),
    ("crash-", ".dmp", 3),
    ("report-", ".txt", 5),
];

static DIAG: OnceLock<Diag> = OnceLock::new();
static DEBUG: AtomicBool = AtomicBool::new(false);
static STAGE: AtomicU8 = AtomicU8::new(0);
static STAGE_SINCE_MS: AtomicU64 = AtomicU64::new(0);

struct Diag {
    dir: PathBuf,
    tx: Sender<Message>,
    start: Instant,
}

enum Message {
    Line(String),
    Flush(Sender<()>),
}

/// What the capture thread is doing right now, so a freeze can be pinned to one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
    Idle,
    Starting,
    Waiting,
    Acquiring,
    Converting,
    Encoding,
    Storing,
    Stopping,
}

const STAGE_NAMES: [&str; 8] = [
    "idle",
    "starting capture",
    "waiting for the next frame",
    "getting the screen image",
    "converting the image",
    "talking to the encoder",
    "storing packets",
    "stopping capture",
];

pub fn log_dir(config_path: &Path) -> PathBuf {
    config_path.with_file_name("logs")
}

/// Opens this run's log. Returns a note if the previous run did not exit cleanly.
pub fn init(dir: &Path, debug: bool, header: &str) -> Option<String> {
    set_debug(debug);
    let _ = fs::create_dir_all(dir);
    let unclean = previous_unclean_exit(dir);
    prune(dir);

    let path = dir.join(format!(
        "rhea-{}-{}.log",
        timestamp_slug(),
        std::process::id()
    ));
    let mut file = open_log(&path)?;
    let _ = writeln!(
        file,
        "{} {header} debug={debug} (times are UTC)",
        time_of_day()
    );

    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let installed = DIAG
        .set(Diag {
            dir: dir.to_path_buf(),
            tx,
            start,
        })
        .is_ok();
    if installed {
        std::thread::spawn(move || writer_loop(file, &rx, start));
        install_panic_hook();
    }
    if let Some(note) = &unclean {
        log(note.as_str());
    }
    unclean
}

pub fn set_debug(enabled: bool) {
    if DEBUG.swap(enabled, Ordering::Relaxed) != enabled {
        log(format!("debug mode {}", if enabled { "on" } else { "off" }));
    }
}

pub fn debug_enabled() -> bool {
    DEBUG.load(Ordering::Relaxed)
}

/// Queues one line for the log; never blocks on disk.
pub fn log(text: impl Into<String>) {
    if let Some(d) = DIAG.get() {
        let _ =
            d.tx.send(Message::Line(format!("{} {}", time_of_day(), text.into())));
    }
}

pub fn enter(stage: Stage) {
    if let Some(d) = DIAG.get() {
        STAGE_SINCE_MS.store(d.start.elapsed().as_millis() as u64, Ordering::Relaxed);
        STAGE.store(stage as u8, Ordering::Relaxed);
    }
}

pub fn current_stage() -> &'static str {
    STAGE_NAMES[usize::from(STAGE.load(Ordering::Relaxed)).min(STAGE_NAMES.len() - 1)]
}

/// Waits briefly until everything queued so far is on disk.
pub fn flush() {
    if let Some(d) = DIAG.get() {
        let (tx, rx) = mpsc::channel();
        if d.tx.send(Message::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_millis(500));
        }
    }
}

pub fn finish() {
    log(CLEAN_EXIT);
    flush();
}

/// Writes a crash record immediately and returns its extensionless path.
pub fn record_crash(details: &str) -> Option<PathBuf> {
    let d = DIAG.get()?;
    let base = d.dir.join(format!("crash-{}", timestamp_slug()));
    let text = format!(
        "{details}\ncapture was: {}\nuptime: {} s\n",
        current_stage(),
        d.start.elapsed().as_secs()
    );
    let _ = fs::write(base.with_extension("txt"), &text);
    log(format!("CRASH {}", details.replace('\n', " | ")));
    flush();
    Some(base)
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let text = format!(
            "panic in thread '{}': {info}",
            thread.name().unwrap_or("unnamed")
        );
        record_crash(&text);
        let _ = writeln!(std::io::stderr(), "{text}");
    }));
}

fn writer_loop(mut file: File, rx: &Receiver<Message>, start: Instant) {
    let mut written = 0u64;
    let mut watch = StallWatch::default();
    let mut last_sync = Instant::now();
    loop {
        let idle = STAGE.load(Ordering::Relaxed) == Stage::Idle as u8;
        let message = if idle {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            rx.recv_timeout(Duration::from_secs(1))
        };
        match message {
            Ok(Message::Line(line)) => {
                let had_room = written < MAX_LOG_BYTES;
                if had_room || line.ends_with(CLEAN_EXIT) {
                    let _ = writeln!(file, "{line}");
                    written += line.len() as u64 + 1;
                }
                if had_room && written >= MAX_LOG_BYTES {
                    let _ = writeln!(file, "{} log full, later lines skipped", time_of_day());
                }
            }
            Ok(Message::Flush(done)) => {
                let _ = file.sync_data();
                let _ = done.send(());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }

        let change = watch.check(
            start.elapsed().as_millis() as u64,
            STAGE_SINCE_MS.load(Ordering::Relaxed),
            STAGE.load(Ordering::Relaxed) == Stage::Idle as u8,
        );
        let sync_due = debug_enabled() && last_sync.elapsed() >= DEBUG_SYNC_INTERVAL;
        if let Some(text) = &change {
            let _ = writeln!(file, "{} {text}", time_of_day());
        }
        if change.is_some() || sync_due {
            let _ = file.sync_data();
            last_sync = Instant::now();
        }
    }
}

/// Notices when the capture thread stops moving between stages.
#[derive(Default)]
struct StallWatch {
    stuck_since: Option<u64>,
}

impl StallWatch {
    fn check(&mut self, now_ms: u64, stage_since_ms: u64, idle: bool) -> Option<String> {
        let waited = now_ms.saturating_sub(stage_since_ms);
        let stuck = !idle && waited > STUCK_AFTER_MS;
        match self.stuck_since {
            None if stuck => {
                self.stuck_since = Some(stage_since_ms);
                Some(format!(
                    "capture frozen for {} s while {} {}",
                    waited / 1000,
                    current_stage(),
                    Finding::CaptureStuck.tag()
                ))
            }
            Some(began) if !stuck => {
                self.stuck_since = None;
                Some(format!(
                    "capture moving again after {:.1} s",
                    stage_since_ms.saturating_sub(began) as f32 / 1000.0
                ))
            }
            _ => None,
        }
    }
}

#[cfg(windows)]
fn open_log(path: &Path) -> Option<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    OpenOptions::new()
        .create(true)
        .append(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .ok()
}

#[cfg(not(windows))]
fn open_log(path: &Path) -> Option<File> {
    OpenOptions::new().create(true).append(true).open(path).ok()
}

/// A running instance holds its log open without write sharing.
#[cfg(windows)]
fn is_in_use(path: &Path) -> bool {
    OpenOptions::new().append(true).open(path).is_err()
}

#[cfg(not(windows))]
fn is_in_use(path: &Path) -> bool {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.rsplit('-').next())
        .and_then(|pid| pid.parse::<u32>().ok())
        .is_some_and(|pid| pid != std::process::id() && Path::new(&format!("/proc/{pid}")).exists())
}

/// Matching files, newest first; names sort by their timestamp.
fn files_newest_first(dir: &Path, prefix: &str, ext: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix) && n.ends_with(ext))
        })
        .collect();
    files.sort_unstable();
    files.reverse();
    files
}

fn previous_unclean_exit(dir: &Path) -> Option<String> {
    let last = files_newest_first(dir, "rhea-", ".log")
        .into_iter()
        .next()?;
    if is_in_use(&last) {
        return None;
    }
    let tail = read_tail(&last, 4096);
    if tail.lines().any(|l| l.ends_with(CLEAN_EXIT)) {
        return None;
    }
    let last_line = tail
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty() && !l.contains(UNCLEAN_NOTE))
        .unwrap_or("nothing");
    Some(format!(
        "{UNCLEAN_NOTE} ({}); its last line was: {last_line}",
        last.file_name().unwrap_or_default().to_string_lossy()
    ))
}

fn prune(dir: &Path) {
    for (prefix, ext, keep) in KEEP_FILES {
        for old in files_newest_first(dir, prefix, ext).into_iter().skip(keep) {
            let _ = fs::remove_file(old);
        }
    }
}

fn read_tail(path: &Path, max_bytes: u64) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map_or(0, |m| m.len());
    let skipped = len.saturating_sub(max_bytes);
    let _ = file.seek(SeekFrom::Start(skipped));
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if skipped == 0 {
        return text;
    }
    let from_line = text.find('\n').map_or(0, |i| i + 1);
    text[from_line..].to_string()
}

/// Bundles settings, hardware, diagnosis, crashes and recent logs into one text file.
pub fn write_report(dir: &Path, sections: &[(&str, String)]) -> Result<PathBuf, String> {
    flush();
    fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let mut logs: Vec<(String, String)> = files_newest_first(dir, "rhea-", ".log")
        .into_iter()
        .take(REPORT_LOGS)
        .map(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            (name.into_owned(), read_tail(&p, REPORT_LOG_TAIL_BYTES))
        })
        .collect();

    let mut out = String::from("Rhea Reel debug report\n");
    for (name, text) in &logs {
        out.push_str(&format!(
            "\n== Diagnosis: {name} ==\n{}",
            summarize_log(text)
        ));
    }
    for (title, body) in sections {
        out.push_str(&format!("\n== {title} ==\n{}\n", body.trim_end()));
    }
    let crashes = files_newest_first(dir, "crash-", ".txt");
    out.push_str(&format!("\n== Crashes ({}) ==\n", crashes.len()));
    for path in &crashes {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        out.push_str(&format!("{name}\n{}\n", read_tail(path, 16 * 1024)));
    }
    for (name, text) in logs.drain(..) {
        out.push_str(&format!("\n== Log: {name} ==\n{text}"));
    }

    let path = dir.join(format!("report-{}.txt", timestamp_slug()));
    fs::write(&path, hide_home(&out)).map_err(|e| format!("write report: {e}"))?;
    prune(dir);
    Ok(path)
}

fn hide_home(text: &str) -> String {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    replace_home(text, &home)
}

fn replace_home(text: &str, home: &str) -> String {
    if home.len() < 4 {
        return text.to_string();
    }
    text.replace(&home.replace('\\', "\\\\"), "~")
        .replace(home, "~")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rhea-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn write(&self, name: &str, text: &str) {
            fs::write(self.0.join(name), text).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_the_latest_run_decides_whether_the_last_exit_was_clean() {
        let t = TempDir::new("unclean");
        assert_eq!(previous_unclean_exit(&t.0), None);
        t.write(
            "rhea-2026-01-01_00-00-00-0.log",
            "00:00:00.000 capture fps=60\n",
        );
        let note = previous_unclean_exit(&t.0).expect("unclean");
        assert!(note.contains("capture fps=60"), "{note}");
        t.write(
            "rhea-2026-01-02_00-00-00-0.log",
            "00:00:00.000 exit clean\n",
        );
        assert_eq!(previous_unclean_exit(&t.0), None);
    }

    #[test]
    fn prune_keeps_the_newest_files_and_ignores_unrelated_ones() {
        let t = TempDir::new("prune");
        for day in 1..=14 {
            t.write(&format!("rhea-2026-01-{day:02}_00-00-00-0.log"), "x");
        }
        t.write("notes.txt", "mine");
        prune(&t.0);
        let left = files_newest_first(&t.0, "rhea-", ".log");
        assert_eq!(left.len(), 10);
        assert!(left[0].ends_with("rhea-2026-01-14_00-00-00-0.log"));
        assert!(t.0.join("notes.txt").exists());
    }

    #[test]
    fn report_contains_diagnosis_sections_crashes_and_logs() {
        let t = TempDir::new("report");
        t.write(
            "rhea-2026-01-01_00-00-00-0.log",
            "10:00:01.000 capture fps=41.0 !encoder_behind\n",
        );
        t.write(
            "crash-2026-01-01_00-00-05.txt",
            "access violation in amfrt64.dll",
        );
        let path = write_report(&t.0, &[("Settings", "fps = 60".into())]).unwrap();
        let text = fs::read_to_string(path).unwrap();
        for expected in [
            "!encoder_behind x1",
            "== Settings ==\nfps = 60",
            "== Crashes (1) ==",
            "amfrt64.dll",
            "== Log: rhea-2026-01-01_00-00-00-0.log ==",
        ] {
            assert!(text.contains(expected), "missing {expected}:\n{text}");
        }
    }

    #[test]
    fn home_directory_is_hidden_in_plain_and_escaped_form() {
        let text = r#"C:\Users\someone\Videos "C:\\Users\\someone\\Videos""#;
        assert_eq!(
            replace_home(text, r"C:\Users\someone"),
            r#"~\Videos "~\\Videos""#
        );
    }

    #[test]
    fn stall_watch_reports_one_freeze_and_one_recovery() {
        let mut w = StallWatch::default();
        assert_eq!(w.check(1_000, 900, false), None);
        assert_eq!(w.check(60_000, 900, true), None);
        let frozen = w.check(5_000, 1_000, false).expect("frozen");
        assert!(frozen.contains("!capture_stuck"), "{frozen}");
        assert_eq!(w.check(6_000, 1_000, false), None);
        let back = w.check(9_000, 8_500, false).expect("recovered");
        assert!(back.contains("7.5 s"), "{back}");
        assert_eq!(w.check(9_100, 9_050, false), None);
    }

    #[test]
    fn long_logs_are_cut_at_a_line_boundary() {
        let t = TempDir::new("tail");
        t.write("a.log", "first line\nsecond line\nthird line\n");
        assert_eq!(read_tail(&t.0.join("a.log"), 15), "third line\n");
    }
}
