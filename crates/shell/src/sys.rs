//! Sound and battery for the tray, on a thread of their own.
//!
//! Sound goes through PipeWire's `wpctl` (the default sink's volume and
//! mute); the battery is read from sysfs (`/sys/class/power_supply`). The
//! thread polls every 3 s and after each command, and sends the state only
//! when it changed, so the bar does not redraw for nothing.

use crate::app::Msg;
use smithay_client_toolkit::reexports::calloop::channel;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sound {
    /// 0.0 ..= 1.0
    pub level: f32,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Battery {
    /// 0.0 ..= 1.0
    pub level: f32,
    pub charging: bool,
    /// Minutes until empty while discharging, when the battery reports a rate.
    pub minutes_left: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SysState {
    /// `None`: no sound device (or PipeWire is not running).
    pub sound: Option<Sound>,
    /// `None`: no battery (a desktop, or a VM): the tray hides it.
    pub battery: Option<Battery>,
}

pub enum SysCmd {
    SetVolume(f32),
    ToggleMute,
}

const SINK: &str = "@DEFAULT_AUDIO_SINK@";

/// Parse `wpctl get-volume`: "Volume: 0.40" or "Volume: 0.40 [MUTED]".
pub fn parse_volume(out: &str) -> Option<Sound> {
    let rest = out.trim().strip_prefix("Volume:")?.trim();
    let level: f32 = rest.split_whitespace().next()?.parse().ok()?;
    Some(Sound {
        level: level.clamp(0.0, 1.0),
        muted: rest.contains("[MUTED]"),
    })
}

fn read_sound() -> Option<Sound> {
    let out = Command::new("wpctl")
        .args(["get-volume", SINK])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_volume(&String::from_utf8_lossy(&out.stdout))
}

fn read(dir: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(name))
        .ok()
        .map(|s| s.trim().to_string())
}

fn num(dir: &Path, name: &str) -> Option<f64> {
    read(dir, name)?.parse().ok()
}

/// The first battery under `root` (normally /sys/class/power_supply).
pub fn read_battery(root: &Path) -> Option<Battery> {
    let mut dirs: Vec<_> = std::fs::read_dir(root).ok()?.flatten().collect();
    dirs.sort_by_key(|e| e.file_name());
    for e in dirs {
        let dir = e.path();
        if read(&dir, "type").as_deref() != Some("Battery") {
            continue;
        }
        if read(&dir, "present").as_deref() == Some("0") {
            continue;
        }
        let level = (num(&dir, "capacity")? / 100.0).clamp(0.0, 1.0) as f32;
        let status = read(&dir, "status").unwrap_or_default();
        let charging = status == "Charging";
        // Energy (µWh / µW) or charge (µAh / µA): hours = now / rate.
        let rate = num(&dir, "power_now").or_else(|| num(&dir, "current_now"));
        let now = num(&dir, "energy_now").or_else(|| num(&dir, "charge_now"));
        let minutes_left = match (status.as_str(), now, rate) {
            ("Discharging", Some(n), Some(r)) if r > 0.0 => Some((n / r * 60.0).round() as u32),
            _ => None,
        };
        return Some(Battery {
            level,
            charging,
            minutes_left,
        });
    }
    None
}

fn read_all() -> SysState {
    SysState {
        sound: read_sound(),
        battery: read_battery(Path::new("/sys/class/power_supply")),
    }
}

fn run(cmd: SysCmd) {
    let mut c = Command::new("wpctl");
    match cmd {
        SysCmd::SetVolume(v) => c.args([
            "set-volume",
            "-l",
            "1.0",
            SINK,
            &format!("{:.2}", v.clamp(0.0, 1.0)),
        ]),
        SysCmd::ToggleMute => c.args(["set-mute", SINK, "toggle"]),
    };
    let _ = c.output();
}

pub fn spawn(tx: channel::Sender<Msg>) -> Sender<SysCmd> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<SysCmd>();
    std::thread::spawn(move || {
        let mut last: Option<SysState> = None;
        loop {
            let state = read_all();
            if last != Some(state) {
                last = Some(state);
                if tx.send(Msg::Sys(state)).is_err() {
                    return;
                }
            }
            match cmd_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(mut cmd) => {
                    // Dragging sends many: only the newest volume matters.
                    while let Ok(next) = cmd_rx.try_recv() {
                        cmd = next;
                    }
                    run(cmd);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    cmd_tx
}

/// "3 h 40 min" / "25 min".
pub fn duration_words(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wpctl_output() {
        assert_eq!(
            parse_volume("Volume: 0.40\n"),
            Some(Sound {
                level: 0.4,
                muted: false
            })
        );
        assert_eq!(
            parse_volume("Volume: 0.65 [MUTED]\n"),
            Some(Sound {
                level: 0.65,
                muted: true
            })
        );
        assert_eq!(parse_volume("Translate ID error"), None);
    }

    #[test]
    fn battery_from_sysfs() {
        let root = std::env::temp_dir().join(format!("aios-psu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ac = root.join("AC");
        let bat = root.join("BAT0");
        std::fs::create_dir_all(&ac).unwrap();
        std::fs::create_dir_all(&bat).unwrap();
        std::fs::write(ac.join("type"), "Mains\n").unwrap();
        assert_eq!(read_battery(&root), None);
        for (k, v) in [
            ("type", "Battery"),
            ("capacity", "82"),
            ("status", "Discharging"),
            ("energy_now", "33000000"),
            ("power_now", "9000000"),
        ] {
            std::fs::write(bat.join(k), format!("{v}\n")).unwrap();
        }
        let b = read_battery(&root).unwrap();
        assert!((b.level - 0.82).abs() < 1e-6);
        assert!(!b.charging);
        // 33 Wh / 9 W = 3.67 h = 220 min.
        assert_eq!(b.minutes_left, Some(220));
        assert_eq!(duration_words(220), "3 h 40 min");
        let _ = std::fs::remove_dir_all(&root);
    }
}
