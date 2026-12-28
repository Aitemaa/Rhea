//! Linux desktop services, reached through the standard command line tools.

use std::fmt::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::app::Desktop;
use crate::chime;

pub const DESKTOP: Desktop = Desktop {
    open,
    reveal,
    trash,
    pick_folder,
    paste,
    play,
};

fn output(command: &mut Command) -> Result<Output, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run {name} ({e})"))
}

fn run(command: &mut Command) -> Result<(), String> {
    let out = output(command)?;
    if out.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&out.stderr);
    let line = error.lines().next().unwrap_or("unknown error").trim();
    Err(line.to_string())
}

pub fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(byte as char);
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

fn open(path: &Path) -> Result<(), String> {
    run(Command::new("xdg-open").arg(path))
        .map_err(|e| format!("Could not open {}: {e}", path.display()))
}

fn reveal(path: &Path) -> Result<(), String> {
    let shown = run(Command::new("gdbus").args([
        "call",
        "--session",
        "--dest",
        "org.freedesktop.FileManager1",
        "--object-path",
        "/org/freedesktop/FileManager1",
        "--method",
        "org.freedesktop.FileManager1.ShowItems",
        &format!("['{}']", file_uri(path)),
        "",
    ]));
    match (shown, path.parent()) {
        (Err(_), Some(folder)) => open(folder),
        _ => Ok(()),
    }
}

fn trash(path: &Path) -> Result<(), String> {
    run(Command::new("gio").arg("trash").arg("--").arg(path))
}

fn pick_folder(start: &Path) -> Result<Option<PathBuf>, String> {
    let mut inside = start.as_os_str().to_owned();
    inside.push("/");
    let mut filename = std::ffi::OsString::from("--filename=");
    filename.push(inside);
    let mut zenity = Command::new("zenity");
    zenity
        .args([
            "--file-selection",
            "--directory",
            "--title=Where should clips be saved?",
        ])
        .arg(filename);
    let mut kdialog = Command::new("kdialog");
    kdialog.arg("--getexistingdirectory").arg(start);
    let out = output(&mut zenity)
        .or_else(|_| output(&mut kdialog))
        .map_err(|_| "Choosing a folder needs zenity or kdialog. Install one of them, or set output_dir in the settings file.".to_string())?;
    let chosen = String::from_utf8_lossy(&out.stdout);
    let chosen = chosen.trim_end_matches('\n');
    Ok((out.status.success() && !chosen.is_empty()).then(|| PathBuf::from(chosen)))
}

fn paste() -> Option<String> {
    let out = output(Command::new("wl-paste").args(["--no-newline", "--type", "text"])).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn play(success: bool) {
    let name = if success { "saved" } else { "failed" };
    let file = std::env::temp_dir().join(format!("rhea-{name}-{}.wav", std::process::id()));
    if std::fs::write(&file, chime::wav(success)).is_ok() {
        let _ = run(Command::new("pw-play").arg(&file))
            .or_else(|_| run(Command::new("paplay").arg(&file)));
        let _ = std::fs::remove_file(&file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_escape_everything_special() {
        assert_eq!(
            file_uri(Path::new("/home/a b/Clip's é.mp4")),
            "file:///home/a%20b/Clip%27s%20%C3%A9.mp4"
        );
    }
}
