use thiserror::Error;

use crate::config::config_file_path;
use crate::models::ANALYSIS_IMAGE_SIZE;

#[derive(Error, Debug)]
pub enum CpahError {
    #[error("Invalid or corrupt configuration: {0}")]
    InvalidConfig(String),

    #[error("The configuration is not valid: {0}")]
    InvalidNewConfig(String),

    #[error("Hotkey registration failed: {0}")]
    HotkeyRegistration(String),

    #[error("Game window not found: {0}")]
    GameNotFound(String),

    #[error("Autohack was aborted by the abort hotkey.")]
    AutohackAborted,

    #[error("Screenshot parse failed: {0}")]
    ScreenshotParseFailed(String),

    #[error("Buffer parse failed: {0}")]
    BufferParseFailed(String),

    #[error("Matrix parse failed: {0}")]
    MatrixParseFailed(String),

    #[error("Sequence parse failed: {0}")]
    SequenceParseFailed(String),

    #[error("Daemon parse failed: {0}")]
    DaemonParseFailed(String),

    #[error("Screen capture failed: {0}")]
    CaptureFailed(String),

    #[error("Input simulation failed: {0}")]
    InputFailed(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl CpahError {
    pub fn is_critical(&self) -> bool {
        matches!(self, Self::InvalidConfig(_))
    }

    pub fn user_message(&self) -> String {
        let (w, h) = ANALYSIS_IMAGE_SIZE;
        match self {
            Self::InvalidConfig(msg) => format!(
                "The configuration file at {} is invalid or corrupt:\n\n{}",
                config_file_path().display(),
                msg
            ),
            Self::InvalidNewConfig(msg) => {
                format!("The configuration is not valid:\n\n{msg}")
            }
            Self::HotkeyRegistration(msg) => format!(
                "A hotkey could not be registered. Are there overlapping keybinds, \
                 and/or is another instance of the tool open?\n\n\
                 Some hotkeys will not work until this is resolved.\n\n{msg}"
            ),
            Self::GameNotFound(title) => format!("Game window not found: {title}"),
            Self::AutohackAborted => String::from("Autohack was aborted by the abort hotkey."),
            Self::ScreenshotParseFailed(msg) => format!(
                "{msg}\n\nIs the breach protocol minigame screen active? \
                 If the confidence value is close to the threshold, you can lower the \
                 threshold of core elements detection in the configuration screen.\n\n\
                 Additionally, ensure you have the correct detection language set \
                 in the configuration menu."
            ),
            Self::BufferParseFailed(msg) => format!(
                "{msg}\n\nIf you are playing at a resolution smaller than {w}x{h}, \
                 you may need to decrease buffer box detection thresholds. \
                 Additionally, ensure your mouse cursor is not in the way of elements.\n\n\
                 If adjusting the detection thresholds does not fix the problem, \
                 you can override the buffer size to bypass automatic detection."
            ),
            Self::MatrixParseFailed(msg) => format_data_parse_message(msg, "matrix code"),
            Self::SequenceParseFailed(msg) => format_data_parse_message(msg, "sequence code"),
            Self::DaemonParseFailed(msg) => format_data_parse_message(msg, "daemon"),
            Self::CaptureFailed(msg) => format!("Screen capture failed: {msg}"),
            Self::InputFailed(msg) => format!("Input simulation failed: {msg}"),
            Self::Io(err) => format!("I/O error: {err}"),
        }
    }
}

fn format_data_parse_message(message: &str, detection_type: &str) -> String {
    let (w, h) = ANALYSIS_IMAGE_SIZE;
    format!(
        "{message}\n\nIf you are playing at a resolution smaller than {w}x{h}, \
         you may need to decrease {detection_type} detection thresholds. \
         Additionally, ensure your mouse cursor is not in the way of elements."
    )
}
