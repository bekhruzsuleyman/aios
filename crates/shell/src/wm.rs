//! Day and night for window frames: labwc draws title bars and the three
//! window lights from its theme, `aios`. Night is a second theme folder,
//! `aios-night`; switching means pointing the user's own `aios` theme at
//! it and asking labwc to reload.
//!
//!   labwc looks for themes/aios in $XDG_DATA_HOME (~/.local/share) first,
//!   then /usr/share. Night: ~/.local/share/themes/aios -> /usr/share/themes/aios-night
//!   Day: no link, so /usr/share/themes/aios is found.
//!
//! The choice is kept in ~/.local/state/aios/theme ("night" or "day").

use std::path::{Path, PathBuf};

const NIGHT_THEME: &str = "/usr/share/themes/aios-night";

fn data_home(home: &Path) -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
}

fn state_file(home: &Path) -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/state"))
        .join("aios/theme")
}

/// The saved choice: night when the file says so.
pub fn load_dark(home: &Path) -> bool {
    std::fs::read_to_string(state_file(home)).is_ok_and(|s| s.trim() == "night")
}

/// Save the choice and point the window theme at it. With `reload`, labwc
/// rereads its config and theme (SIGHUP to $LABWC_PID, which labwc sets
/// for the programs it starts).
pub fn set_dark(home: &Path, dark: bool, reload: bool) -> std::io::Result<()> {
    let state = state_file(home);
    if let Some(dir) = state.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&state, if dark { "night\n" } else { "day\n" })?;

    let themes = data_home(home).join("themes");
    let link = themes.join("aios");
    let is_link = std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink());
    if dark {
        if !is_link {
            std::fs::create_dir_all(&themes)?;
            std::os::unix::fs::symlink(NIGHT_THEME, &link)?;
        }
    } else if is_link {
        std::fs::remove_file(&link)?;
    }
    if reload {
        reload_labwc();
    }
    Ok(())
}

fn reload_labwc() {
    let pid = std::env::var("LABWC_PID")
        .ok()
        .and_then(|p| p.trim().parse::<i32>().ok())
        .and_then(rustix::process::Pid::from_raw);
    if let Some(pid) = pid {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::HUP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_links_the_theme_and_day_removes_it() {
        let home = std::env::temp_dir().join(format!("aios-wm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // The test must not depend on the caller's XDG variables.
        if std::env::var_os("XDG_DATA_HOME").is_some()
            || std::env::var_os("XDG_STATE_HOME").is_some()
        {
            return;
        }
        assert!(!load_dark(&home));
        set_dark(&home, true, false).unwrap();
        let link = home.join(".local/share/themes/aios");
        assert_eq!(std::fs::read_link(&link).unwrap(), Path::new(NIGHT_THEME));
        assert!(load_dark(&home));
        set_dark(&home, true, false).unwrap(); // twice is fine
        set_dark(&home, false, false).unwrap();
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(!load_dark(&home));
        let _ = std::fs::remove_dir_all(&home);
    }
}
