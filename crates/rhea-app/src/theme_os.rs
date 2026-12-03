//! Automatic OS dark/light theme detection following K·A·R·E·L·I suite conventions.

use rhea_core::ThemeMode;

pub fn detect_os_theme() -> ThemeMode {
    if let Ok(env_theme) = std::env::var("RHEA_THEME") {
        let low = env_theme.trim().to_ascii_lowercase();
        if low == "light" {
            return ThemeMode::Light;
        }
        if low == "dark" {
            return ThemeMode::Dark;
        }
    }

    #[cfg(windows)]
    {
        detect_windows_theme()
    }

    #[cfg(target_os = "linux")]
    {
        detect_linux_theme()
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        ThemeMode::Dark
    }
}

#[cfg(windows)]
fn detect_windows_theme() -> ThemeMode {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: reading standard HKCU DWORD value into valid stack storage.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() && data == 1 {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    }
}

#[cfg(target_os = "linux")]
fn detect_linux_theme() -> ThemeMode {
    use std::path::PathBuf;

    let gtk_ini = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".config"))
        })
        .map(|d| d.join("gtk-3.0").join("settings.ini"));

    if let Some(path) = gtk_ini
        && let Ok(text) = std::fs::read_to_string(path)
    {
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim();
                let val = v.trim().to_ascii_lowercase();
                if key == "gtk-application-prefer-dark-theme" {
                    return if val == "1" || val == "true" {
                        ThemeMode::Dark
                    } else {
                        ThemeMode::Light
                    };
                }
                if key == "gtk-theme-name" {
                    if val.ends_with("-dark") || val.ends_with(":dark") {
                        return ThemeMode::Dark;
                    }
                    if val.ends_with("-light") || val.ends_with(":light") {
                        return ThemeMode::Light;
                    }
                }
            }
        }
    }

    if let Ok(gtk_theme) = std::env::var("GTK_THEME") {
        let low = gtk_theme.to_ascii_lowercase();
        if low.contains(":dark") || low.ends_with("-dark") {
            return ThemeMode::Dark;
        }
        if low.contains(":light") || low.ends_with("-light") {
            return ThemeMode::Light;
        }
    }

    ThemeMode::Dark
}
