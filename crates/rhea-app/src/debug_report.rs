//! Starts the session log and assembles the shareable debug report.

use std::path::{Path, PathBuf};

use rhea_core::config::default_config_path;
use rhea_core::{ProbeReport, RheaConfig, diag};

pub fn log_dir() -> PathBuf {
    diag::log_dir(&default_config_path())
}

/// Returns `true` if the previous run ended without a clean exit.
pub fn start_logging(config: &RheaConfig) -> bool {
    let header = format!(
        "rhea {} {}-{}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let crashed = diag::init(&log_dir(), config.debug_mode, &header).is_some();
    #[cfg(windows)]
    crate::win_crash::install();
    crashed
}

pub fn save(config: &RheaConfig, probe: &ProbeReport) -> Result<PathBuf, String> {
    write(&log_dir(), config, probe)
}

fn write(dir: &Path, config: &RheaConfig, probe: &ProbeReport) -> Result<PathBuf, String> {
    let path = diag::write_report(
        dir,
        &[
            ("Version", format!("rhea {}", env!("CARGO_PKG_VERSION"))),
            ("Settings", config.to_toml()),
            ("Hardware", probe.to_json_pretty()),
        ],
    )?;
    diag::log("debug report saved");
    Ok(path)
}
