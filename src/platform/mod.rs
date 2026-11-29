use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use image::{ImageReader, RgbImage};
use rodio::Source as _;
use rodio::source::SineWave;

use crate::error::CpahError;
use crate::models::BEEP_DURATION_MS;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "windows")]
pub use windows::{HotkeyService, capture_game_screenshot, focus_game_window, run_autohack_keys};
#[cfg(target_os = "linux")]
pub use linux::{HotkeyService, capture_game_screenshot, focus_game_window, run_autohack_keys};

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum HotkeyAction {
    Analysis,
    Autohack,
    AbortAutohack,
    /// 0-based daemon slot index (`0..8`, bound to keys `1..8`).
    DaemonToggle(usize),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedHotkey {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub key: String,
}

fn normalize_key_name(name: &str) -> Option<String> {
    if name == " " {
        return Some("space".to_string());
    }

    let normalized = name.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }

    let canonical = match normalized.as_str() {
        "up" | "uparrow" | "arrowup" => "up",
        "down" | "downarrow" | "arrowdown" => "down",
        "left" | "leftarrow" | "arrowleft" => "left",
        "right" | "rightarrow" | "arrowright" => "right",
        "enter" | "return" => "enter",
        "space" => "space",
        "tab" => "tab",
        "escape" | "esc" => "escape",
        "backspace" => "backspace",
        "delete" => "delete",
        "home" => "home",
        "end" => "end",
        "pageup" => "pageup",
        "pagedown" => "pagedown",
        "f1" => "f1",
        "f2" => "f2",
        "f3" => "f3",
        "f4" => "f4",
        "f5" => "f5",
        "f6" => "f6",
        "f7" => "f7",
        "f8" => "f8",
        "f9" => "f9",
        "f10" => "f10",
        "f11" => "f11",
        "f12" => "f12",
        "f13" => "f13",
        "f14" => "f14",
        "f15" => "f15",
        "f16" => "f16",
        "f17" => "f17",
        "f18" => "f18",
        "f19" => "f19",
        "f20" => "f20",
        other => {
            let mut chars = other.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                if ch.is_ascii() && !ch.is_ascii_control() {
                    return Some(ch.to_string());
                }
            }
            return None;
        }
    };

    Some(canonical.to_string())
}

pub fn is_valid_key_name(name: &str) -> bool {
    normalize_key_name(name).is_some()
}

fn normalize_hotkey_main_key(token: &str) -> Option<String> {
    if let Some(rest) = token.strip_prefix("key") {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_lowercase() {
            return Some(rest.to_string());
        }
    }
    if let Some(rest) = token.strip_prefix("digit") {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit() {
            return Some(rest.to_string());
        }
    }
    normalize_key_name(token)
}

pub fn parse_hotkey_spec(tokens: &[String]) -> Result<ParsedHotkey, CpahError> {
    if tokens.is_empty() {
        return Err(CpahError::HotkeyRegistration(
            "Hotkey token list cannot be empty".to_string(),
        ));
    }

    let mut parsed = ParsedHotkey {
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
        key: String::new(),
    };
    let mut has_main_key = false;

    for raw in tokens {
        if raw == " " {
            if has_main_key {
                return Err(CpahError::HotkeyRegistration(format!(
                    "Invalid hotkey sequence {:?}: modifiers must precede a single main key",
                    tokens
                )));
            }
            parsed.key = "space".to_string();
            has_main_key = true;
            continue;
        }

        let token = raw.trim().to_ascii_lowercase();
        if token.is_empty() {
            return Err(CpahError::HotkeyRegistration(
                "Hotkey contains an empty key token".to_string(),
            ));
        }

        if has_main_key {
            return Err(CpahError::HotkeyRegistration(format!(
                "Invalid hotkey sequence {:?}: modifiers must precede a single main key",
                tokens
            )));
        }

        match token.as_str() {
            "control" | "ctrl" => parsed.ctrl = true,
            "shift" => parsed.shift = true,
            "alt" | "option" => parsed.alt = true,
            "super" | "meta" | "win" | "command" | "cmd" => parsed.meta = true,
            _ => {
                let main_key = normalize_hotkey_main_key(&token).ok_or_else(|| {
                    CpahError::HotkeyRegistration(format!("Unsupported hotkey key token: {token}"))
                })?;
                parsed.key = main_key;
                has_main_key = true;
            }
        }
    }

    if !has_main_key {
        return Err(CpahError::HotkeyRegistration(format!(
            "Hotkey {:?} must end with a non-modifier main key",
            tokens
        )));
    }

    Ok(parsed)
}

pub fn validate_hotkey_tokens(tokens: &[String]) -> Result<(), CpahError> {
    parse_hotkey_spec(tokens).map(|_| ())
}

pub fn load_screenshot_file(path: &Path) -> Result<RgbImage, CpahError> {
    let reader = ImageReader::open(path)?;
    let decoded = reader.decode().map_err(|err| {
        CpahError::ScreenshotParseFailed(format!(
            "Failed to decode screenshot {}: {err}",
            path.display()
        ))
    })?;
    Ok(decoded.to_rgb8())
}

pub fn play_beeps(enabled: bool, frequencies: Vec<f32>) {
    if !enabled || frequencies.is_empty() {
        return;
    }

    thread::spawn(move || {
        let Ok((_stream, handle)) = rodio::OutputStream::try_default() else {
            log::debug!("Audio output device unavailable; skipping notification beeps");
            return;
        };

        let Ok(sink) = rodio::Sink::try_new(&handle) else {
            log::debug!("Failed to create audio sink; skipping notification beeps");
            return;
        };

        let duration = Duration::from_millis(BEEP_DURATION_MS);
        for frequency in frequencies {
            let source = SineWave::new(frequency)
                .take_duration(duration)
                .amplify(0.2);
            sink.append(source);
        }

        sink.sleep_until_end();
    });
}

pub fn sleep_interruptible(duration: Duration, abort_flag: &AtomicBool) -> Result<(), CpahError> {
    if abort_flag.load(Ordering::Acquire) {
        return Err(CpahError::AutohackAborted);
    }
    let deadline = Instant::now() + duration;
    let slice = Duration::from_millis(10);
    loop {
        if abort_flag.load(Ordering::Acquire) {
            return Err(CpahError::AutohackAborted);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        thread::sleep((deadline - now).min(slice));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn is_valid_key_name_handles_named_function_and_char_keys() {
        for valid in [
            "up",
            "UpArrow",
            "down",
            "DownArrow",
            "left",
            "LeftArrow",
            "right",
            "RightArrow",
            "enter",
            "Return",
            "space",
            " ",
            "tab",
            "escape",
            "esc",
            "backspace",
            "delete",
            "home",
            "end",
            "pageup",
            "pagedown",
            "f1",
            "F12",
            "f20",
            "f",
            "E",
            "5",
        ] {
            assert!(is_valid_key_name(valid), "expected {valid:?} to be valid");
        }

        assert!(!is_valid_key_name(""));
        assert!(!is_valid_key_name("   "));
        assert!(!is_valid_key_name("unknown_key"));
        assert!(!is_valid_key_name("f21"));
    }

    #[test]
    fn parse_hotkey_spec_maps_modifiers_standalone_and_combos() {
        let standalone = parse_hotkey_spec(&["f11".into()]).unwrap();
        assert_eq!(
            standalone,
            ParsedHotkey {
                ctrl: false,
                shift: false,
                alt: false,
                meta: false,
                key: "f11".to_string(),
            }
        );

        let hk = parse_hotkey_spec(&["control".into(), "shift".into(), "h".into()]).unwrap();
        assert_eq!(
            hk,
            ParsedHotkey {
                ctrl: true,
                shift: true,
                alt: false,
                meta: false,
                key: "h".to_string(),
            }
        );

        let hk_alt = parse_hotkey_spec(&["ctrl".into(), "alt".into(), "1".into()]).unwrap();
        assert_eq!(
            hk_alt,
            ParsedHotkey {
                ctrl: true,
                shift: false,
                alt: true,
                meta: false,
                key: "1".to_string(),
            }
        );

        let hk_super =
            parse_hotkey_spec(&["super".into(), "meta".into(), "win".into(), "F12".into()])
                .unwrap();
        assert_eq!(
            hk_super,
            ParsedHotkey {
                ctrl: false,
                shift: false,
                alt: false,
                meta: true,
                key: "f12".to_string(),
            }
        );

        let hk_nav = parse_hotkey_spec(&["shift".into(), "up".into()]).unwrap();
        assert_eq!(
            hk_nav,
            ParsedHotkey {
                ctrl: false,
                shift: true,
                alt: false,
                meta: false,
                key: "up".to_string(),
            }
        );

        let hk_single = parse_hotkey_spec(&["escape".into()]).unwrap();
        assert_eq!(
            hk_single,
            ParsedHotkey {
                ctrl: false,
                shift: false,
                alt: false,
                meta: false,
                key: "escape".to_string(),
            }
        );

        assert!(parse_hotkey_spec(&[]).is_err());
        assert!(parse_hotkey_spec(&["control".into(), "shift".into()]).is_err());
        assert!(parse_hotkey_spec(&["h".into(), "shift".into()]).is_err());
        assert!(parse_hotkey_spec(&["shift".into(), "unknown".into()]).is_err());
    }

    #[test]
    fn sleep_interruptible_aborts_when_flag_is_set() {
        let already_set = AtomicBool::new(true);
        let err = sleep_interruptible(Duration::from_millis(50), &already_set).unwrap_err();
        assert!(matches!(err, CpahError::AutohackAborted));

        let unset = AtomicBool::new(false);
        assert!(sleep_interruptible(Duration::from_millis(15), &unset).is_ok());

        let flag = Arc::new(AtomicBool::new(false));
        let flag_clone = Arc::clone(&flag);
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            flag_clone.store(true, Ordering::Release);
        });
        let start = Instant::now();
        let aborted = sleep_interruptible(Duration::from_secs(2), &flag).unwrap_err();
        assert!(matches!(aborted, CpahError::AutohackAborted));
        assert!(start.elapsed() < Duration::from_millis(500));
        handle.join().unwrap();
    }
}
