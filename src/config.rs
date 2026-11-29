use std::env;
use std::fs;
use std::path::PathBuf;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::CpahError;
use crate::models::{
    APPLICATION_NAME, AutohackKeyBindings, CONFIG_SCHEMA_VERSION, Daemon, GAME_EXECUTABLE_TITLE,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema_version: u32,
    pub show_autohack_warning_message: bool,
    pub auto_autohack: bool,
    pub enable_beeps: bool,
    pub analysis_hotkey: Vec<String>,
    pub autohack_hotkey: Vec<String>,
    pub abort_autohack_hotkey: Vec<String>,
    pub game_focus_delay: u32,
    pub buffer_size_override: usize,
    pub matrix_code_detection_threshold: f64,
    pub buffer_box_detection_threshold: f64,
    pub sequence_code_detection_threshold: f64,
    pub daemon_detection_threshold: f64,
    pub core_detection_threshold: f64,
    pub detection_language: String,
    pub force_autohack: bool,
    pub daemon_priorities: Vec<Daemon>,
    pub autohack_key_bindings: AutohackKeyBindings,
    pub autohack_keypress_delay: u32,
    pub window_title: String,
    pub sequential_hotkey_actions: bool,
    pub sequential_hotkey_actions_timeout: u32,
    pub daemon_toggle_hotkey: Vec<String>,
    #[serde(default)]
    pub screencast_restore_token: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            show_autohack_warning_message: true,
            auto_autohack: false,
            enable_beeps: false,
            analysis_hotkey: vec!["control".into(), "shift".into(), "h".into()],
            autohack_hotkey: vec!["control".into(), "shift".into(), "k".into()],
            abort_autohack_hotkey: vec!["f11".into()],
            game_focus_delay: 400,
            buffer_size_override: 0,
            matrix_code_detection_threshold: 0.7,
            buffer_box_detection_threshold: 0.7,
            sequence_code_detection_threshold: 0.7,
            daemon_detection_threshold: 0.7,
            core_detection_threshold: 0.7,
            detection_language: "English".to_string(),
            force_autohack: false,
            daemon_priorities: Vec::new(),
            autohack_key_bindings: AutohackKeyBindings::default(),
            autohack_keypress_delay: 17,
            window_title: GAME_EXECUTABLE_TITLE.to_string(),
            sequential_hotkey_actions: false,
            sequential_hotkey_actions_timeout: 5000,
            daemon_toggle_hotkey: vec!["control".into(), "shift".into()],
            screencast_restore_token: None,
        }
    }
}

impl Config {
    pub fn validate(&self, supported_languages: &[String]) -> Result<(), CpahError> {
        if !(50..=10000).contains(&self.game_focus_delay) {
            return Err(CpahError::InvalidNewConfig(format!(
                "game_focus_delay must be between 50 and 10000, got {}",
                self.game_focus_delay
            )));
        }
        if self.buffer_size_override > 10 {
            return Err(CpahError::InvalidNewConfig(format!(
                "buffer_size_override must be between 0 and 10, got {}",
                self.buffer_size_override
            )));
        }

        let thresholds = [
            (
                "matrix_code_detection_threshold",
                self.matrix_code_detection_threshold,
            ),
            (
                "buffer_box_detection_threshold",
                self.buffer_box_detection_threshold,
            ),
            (
                "sequence_code_detection_threshold",
                self.sequence_code_detection_threshold,
            ),
            ("daemon_detection_threshold", self.daemon_detection_threshold),
            ("core_detection_threshold", self.core_detection_threshold),
        ];
        for (name, value) in thresholds {
            if !value.is_finite() || value <= 0.0 || value >= 1.0 {
                return Err(CpahError::InvalidNewConfig(format!(
                    "{name} must be strictly between 0.0 and 1.0, got {value}"
                )));
            }
        }

        if !supported_languages.is_empty()
            && !supported_languages
                .iter()
                .any(|lang| lang == &self.detection_language)
        {
            return Err(CpahError::InvalidNewConfig(format!(
                "Detection language {} is not supported",
                self.detection_language
            )));
        }

        if !(10..=100).contains(&self.autohack_keypress_delay) {
            return Err(CpahError::InvalidNewConfig(format!(
                "autohack_keypress_delay must be between 10 and 100, got {}",
                self.autohack_keypress_delay
            )));
        }
        if self.window_title.trim().is_empty() {
            return Err(CpahError::InvalidNewConfig(
                "window_title must not be empty".to_string(),
            ));
        }
        if !(1000..=30000).contains(&self.sequential_hotkey_actions_timeout) {
            return Err(CpahError::InvalidNewConfig(format!(
                "sequential_hotkey_actions_timeout must be between 1000 and 30000, got {}",
                self.sequential_hotkey_actions_timeout
            )));
        }

        let kb = &self.autohack_key_bindings;
        for (name, key) in [
            ("activation", &kb.activation),
            ("up", &kb.up),
            ("down", &kb.down),
            ("left", &kb.left),
            ("right", &kb.right),
        ] {
            if key.trim().is_empty() {
                return Err(CpahError::InvalidNewConfig(format!(
                    "autohack_key_bindings.{name} must be defined"
                )));
            }
            if !crate::platform::is_valid_key_name(key) {
                return Err(CpahError::InvalidNewConfig(format!(
                    "autohack_key_bindings.{name} has unsupported key name: {key}"
                )));
            }
        }

        for (field_name, tokens) in [
            ("analysis_hotkey", &self.analysis_hotkey),
            ("autohack_hotkey", &self.autohack_hotkey),
            ("abort_autohack_hotkey", &self.abort_autohack_hotkey),
        ] {
            if !tokens.is_empty() {
                crate::platform::validate_hotkey_tokens(tokens).map_err(|err| {
                    CpahError::InvalidNewConfig(format!("{field_name} is invalid: {err}"))
                })?;
            }
        }

        if !self.daemon_toggle_hotkey.is_empty() {
            let mut sample = self.daemon_toggle_hotkey.clone();
            sample.push("1".to_string());
            crate::platform::validate_hotkey_tokens(&sample).map_err(|err| {
                CpahError::InvalidNewConfig(format!("daemon_toggle_hotkey is invalid: {err}"))
            })?;
        }

        Ok(())
    }
}

pub fn app_data_dir() -> PathBuf {
    let dir = if let Some(override_dir) = env::var_os("CPAH_DATA_DIR") {
        let s = override_dir.to_string_lossy();
        if !s.is_empty() {
            PathBuf::from(override_dir)
        } else {
            default_project_data_dir()
        }
    } else {
        default_project_data_dir()
    };

    let _ = fs::create_dir_all(&dir);
    dir
}

fn default_project_data_dir() -> PathBuf {
    ProjectDirs::from("", "", APPLICATION_NAME)
        .map(|dirs| dirs.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_file_path() -> PathBuf {
    app_data_dir().join("config.json")
}

pub fn log_file_path() -> PathBuf {
    app_data_dir().join("log.txt")
}

pub fn migrate_config_json(value: Value) -> Result<Config, CpahError> {
    let mut obj: Map<String, Value> = match value {
        Value::Object(map) => map,
        _ => {
            return Err(CpahError::InvalidConfig(
                "Configuration root must be a JSON object".to_string(),
            ));
        }
    };

    let mut version = obj
        .get("schema_version")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| CpahError::InvalidConfig("Missing or invalid schema_version".to_string()))?;

    if version == 1 {
        log::debug!("Converting config format from version 1 to version 2");
        let threshold = obj.remove("target_detection_threshold").ok_or_else(|| {
            CpahError::InvalidConfig(
                "Version 1 config is missing 'target_detection_threshold'".to_string(),
            )
        })?;
        obj.insert("daemon_detection_threshold".into(), threshold);
        obj.insert("game_focus_delay".into(), json!(400));
        obj.insert("detection_language".into(), json!("English"));
        obj.insert("force_autohack".into(), json!(false));
        obj.insert("daemon_priorities".into(), json!([]));
        obj.insert("autohack_activation_key".into(), json!("f"));
        version = 2;
        obj.insert("schema_version".into(), json!(version));
    }

    if version == 2 {
        log::debug!("Converting config format from version 2 to version 3");
        let activation = obj
            .remove("autohack_activation_key")
            .unwrap_or_else(|| json!("f"));
        obj.insert(
            "autohack_key_bindings".into(),
            json!({
                "activation": activation,
                "up": "up",
                "down": "down",
                "left": "left",
                "right": "right"
            }),
        );
        obj.insert("window_title".into(), json!(GAME_EXECUTABLE_TITLE));
        obj.insert("sequential_hotkey_actions".into(), json!(false));
        obj.insert("sequential_hotkey_actions_timeout".into(), json!(5000));
        version = 3;
        obj.insert("schema_version".into(), json!(version));
    }

    if version == 3 {
        log::debug!("Converting config format from version 3 to version 4");
        obj.insert("daemon_toggle_hotkey".into(), json!(["control", "shift"]));
        version = 4;
        obj.insert("schema_version".into(), json!(version));
    }

    if version == 4 {
        log::debug!("Converting config format from version 4 to version 5");
        obj.insert("autohack_hotkey".into(), json!(["control", "shift", "k"]));
        version = 5;
        obj.insert("schema_version".into(), json!(version));
    }

    if version == 5 {
        log::debug!("Converting config format from version 5 to version 6");
        if obj.get("daemon_toggle_hotkey") == Some(&json!(["controlshift"])) {
            obj.insert("daemon_toggle_hotkey".into(), json!(["control", "shift"]));
        }
        version = 6;
        obj.insert("schema_version".into(), json!(version));
    }

    if version == 6 {
        log::debug!("Converting config format from version 6 to version 7");
        obj.remove("ahk_enabled");
        obj.remove("ahk_executable");
        obj.remove("ahk_autohack_key_bindings");
        version = 7;
        obj.insert("schema_version".into(), json!(version));
    }

    if version == 7 {
        log::debug!("Converting config format from version 7 to version 8");
        if !obj.contains_key("abort_autohack_hotkey") {
            obj.insert("abort_autohack_hotkey".into(), json!(["f11"]));
        }
        version = u64::from(CONFIG_SCHEMA_VERSION);
        obj.insert("schema_version".into(), json!(version));
    }

    if version != u64::from(CONFIG_SCHEMA_VERSION) {
        return Err(CpahError::InvalidConfig(format!(
            "Invalid config version ({version}). CPAH may be outdated!"
        )));
    }

    serde_json::from_value::<Config>(Value::Object(obj))
        .map_err(|err| CpahError::InvalidConfig(err.to_string()))
}

pub fn load_config(supported_languages: &[String]) -> Result<Config, CpahError> {
    let path = config_file_path();
    log::debug!("Loading config file from {}", path.display());
    if !path.is_file() {
        log::info!("No config file found. Loading all defaults");
        return Ok(Config::default());
    }

    let raw = fs::read_to_string(&path).map_err(|err| CpahError::InvalidConfig(err.to_string()))?;
    let json_val: Value =
        serde_json::from_str(&raw).map_err(|err| CpahError::InvalidConfig(err.to_string()))?;
    let config = migrate_config_json(json_val)?;
    config
        .validate(supported_languages)
        .map_err(|err| CpahError::InvalidConfig(err.to_string()))?;
    log::debug!("Config file loaded: {:?}", config);
    Ok(config)
}

pub fn save_config(config: &Config) -> Result<(), CpahError> {
    let path = config_file_path();
    log::debug!("Saving config file to {}", path.display());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(config)
        .map_err(|err| CpahError::InvalidNewConfig(err.to_string()))?;
    fs::write(&path, json)?;
    log::debug!("Config file saved");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_languages() -> Vec<String> {
        vec!["English".to_string(), "简体中文".to_string()]
    }

    #[test]
    fn default_config_is_valid() {
        let cfg = Config::default();
        assert_eq!(cfg.schema_version, CONFIG_SCHEMA_VERSION);
        assert!(cfg.validate(&test_languages()).is_ok());
    }

    #[test]
    fn migrate_v1_to_v7_preserves_and_upgrades() {
        let v1 = json!({
            "schema_version": 1,
            "target_detection_threshold": 0.65,
            "show_autohack_warning_message": false,
            "auto_autohack": true,
            "enable_beeps": true,
            "analysis_hotkey": ["control", "shift", "h"],
            "buffer_size_override": 4,
            "matrix_code_detection_threshold": 0.72,
            "buffer_box_detection_threshold": 0.71,
            "sequence_code_detection_threshold": 0.73,
            "core_detection_threshold": 0.74
        });

        let cfg = migrate_config_json(v1).expect("v1 migration should succeed");
        assert_eq!(cfg.schema_version, 8);
        assert!((cfg.daemon_detection_threshold - 0.65).abs() < 1e-9);
        assert_eq!(cfg.autohack_key_bindings.activation, "f");
        assert_eq!(cfg.autohack_key_bindings.up, "up");
        assert_eq!(cfg.autohack_hotkey, vec!["control", "shift", "k"]);
        assert_eq!(cfg.abort_autohack_hotkey, vec!["f11"]);
        assert_eq!(cfg.daemon_toggle_hotkey, vec!["control", "shift"]);
        assert_eq!(cfg.screencast_restore_token, None);
        assert!(cfg.validate(&test_languages()).is_ok());
    }

    #[test]
    fn migrate_v5_and_v6_ignores_ahk_and_fixes_controlshift() {
        let v5 = json!({
            "schema_version": 5,
            "daemon_toggle_hotkey": ["controlshift"],
            "ahk_enabled": true,
            "ahk_executable": "C:\\AutoHotkey.exe",
            "ahk_autohack_key_bindings": {
                "activation": "f",
                "up": "Up",
                "down": "Down",
                "left": "Left",
                "right": "Right"
            }
        });

        let cfg = migrate_config_json(v5).expect("v5 migration should succeed");
        assert_eq!(cfg.schema_version, 8);
        assert_eq!(cfg.daemon_toggle_hotkey, vec!["control", "shift"]);
        assert_eq!(cfg.abort_autohack_hotkey, vec!["f11"]);
        assert!(cfg.validate(&test_languages()).is_ok());

        let v6 = json!({
            "schema_version": 6,
            "ahk_enabled": true,
            "ahk_executable": "foo",
            "detection_language": "简体中文",
            "daemon_priorities": ["basic_datamine", "icepick"]
        });
        let cfg6 = migrate_config_json(v6).expect("v6 migration should succeed");
        assert_eq!(cfg6.schema_version, 8);
        assert_eq!(cfg6.detection_language, "简体中文");
        assert_eq!(
            cfg6.daemon_priorities,
            vec![Daemon::BasicDatamine, Daemon::Icepick]
        );
        assert_eq!(cfg6.abort_autohack_hotkey, vec!["f11"]);
        assert!(cfg6.validate(&test_languages()).is_ok());
    }

    #[test]
    fn migrate_v7_to_v8_adds_abort_hotkey_default_and_preserves_custom() {
        let v7_default = json!({
            "schema_version": 7,
            "detection_language": "English"
        });
        let cfg = migrate_config_json(v7_default).expect("v7 migration should succeed");
        assert_eq!(cfg.schema_version, 8);
        assert_eq!(cfg.abort_autohack_hotkey, vec!["f11"]);
        assert_eq!(cfg.screencast_restore_token, None);
        assert!(cfg.validate(&test_languages()).is_ok());

        let v7_custom = json!({
            "schema_version": 7,
            "abort_autohack_hotkey": ["escape"],
            "screencast_restore_token": "tok-123"
        });
        let cfg_custom = migrate_config_json(v7_custom).expect("v7 custom migration should succeed");
        assert_eq!(cfg_custom.schema_version, 8);
        assert_eq!(cfg_custom.abort_autohack_hotkey, vec!["escape"]);
        assert_eq!(
            cfg_custom.screencast_restore_token.as_deref(),
            Some("tok-123")
        );
        assert!(cfg_custom.validate(&test_languages()).is_ok());
    }

    #[test]
    fn migrate_rejects_future_schema_version() {
        let future = json!({ "schema_version": 99 });
        let err = migrate_config_json(future).expect_err("future version must fail");
        assert!(err.is_critical());
    }

    #[test]
    fn validate_catches_invalid_fields() {
        let langs = test_languages();

        let mut bad_lang = Config::default();
        bad_lang.detection_language = "Klingon".into();
        assert!(matches!(
            bad_lang.validate(&langs),
            Err(CpahError::InvalidNewConfig(_))
        ));

        let mut bad_thresh = Config::default();
        bad_thresh.core_detection_threshold = 1.0;
        assert!(matches!(
            bad_thresh.validate(&langs),
            Err(CpahError::InvalidNewConfig(_))
        ));

        let mut bad_delay = Config::default();
        bad_delay.autohack_keypress_delay = 5;
        assert!(matches!(
            bad_delay.validate(&langs),
            Err(CpahError::InvalidNewConfig(_))
        ));

        let mut bad_key = Config::default();
        bad_key.autohack_key_bindings.activation = "   ".into();
        assert!(matches!(
            bad_key.validate(&langs),
            Err(CpahError::InvalidNewConfig(_))
        ));

        let mut bad_hotkey = Config::default();
        bad_hotkey.analysis_hotkey = vec!["control".into(), "shift".into()];
        assert!(matches!(
            bad_hotkey.validate(&langs),
            Err(CpahError::InvalidNewConfig(_))
        ));

        let mut bad_abort_hotkey = Config::default();
        bad_abort_hotkey.abort_autohack_hotkey = vec!["control".into()];
        assert!(matches!(
            bad_abort_hotkey.validate(&langs),
            Err(CpahError::InvalidNewConfig(_))
        ));

        let mut bad_abort_unknown = Config::default();
        bad_abort_unknown.abort_autohack_hotkey = vec!["notakey".into()];
        assert!(matches!(
            bad_abort_unknown.validate(&langs),
            Err(CpahError::InvalidNewConfig(_))
        ));

        let mut empty_abort_hotkey = Config::default();
        empty_abort_hotkey.abort_autohack_hotkey = Vec::new();
        assert!(empty_abort_hotkey.validate(&langs).is_ok());

        let mut standalone_abort_hotkey = Config::default();
        standalone_abort_hotkey.abort_autohack_hotkey = vec!["f11".into()];
        assert!(standalone_abort_hotkey.validate(&langs).is_ok());
    }
}
