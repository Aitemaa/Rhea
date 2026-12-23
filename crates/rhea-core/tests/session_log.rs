use std::fs;
use std::path::Path;
use std::time::Duration;

use rhea_core::diag::{self, Stage};

fn read(dir: &Path, prefix: &str) -> String {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(prefix))
        .map(|p| fs::read_to_string(p).unwrap())
        .collect()
}

#[test]
fn session_log_records_freeze_panic_and_clean_exit() {
    let dir = std::env::temp_dir().join(format!("rhea-session-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(diag::init(&dir, true, "rhea test"), None);

    diag::enter(Stage::Converting);
    diag::log("capture starting");
    std::thread::sleep(Duration::from_millis(4_500));
    diag::enter(Stage::Idle);
    diag::log("capture stopped");

    let panicked = std::thread::Builder::new()
        .name("worker".into())
        .spawn(|| panic!("boom"))
        .unwrap()
        .join();
    assert!(panicked.is_err());
    diag::finish();

    let log = read(&dir, "rhea-");
    let crash = read(&dir, "crash-");
    assert!(
        log.contains("while converting the image !capture_stuck"),
        "{log}"
    );
    assert!(log.contains("capture moving again"), "{log}");
    assert!(log.contains("CRASH panic in thread 'worker'"), "{log}");
    assert!(log.trim_end().ends_with("exit clean"), "{log}");
    assert!(
        crash.contains("boom") && crash.contains("session_log.rs"),
        "{crash}"
    );
    let _ = fs::remove_dir_all(&dir);
}
