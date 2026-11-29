use std::ops::RangeInclusive;

use image::RgbImage;
use serde::{Deserialize, Serialize};

pub const APPLICATION_NAME: &str = "cp2077_autohack";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DOCUMENTATION_LINK: &str = "https://jkchen2.gitlab.io/cpah/";
pub const CONFIG_SCHEMA_VERSION: u32 = 8;
pub const GAME_EXECUTABLE_TITLE: &str = "Cyberpunk 2077 (C) 2020 by CD Projekt RED";

pub const CODE_NAMES: [&str; 6] = ["1C", "55", "7A", "BD", "E9", "FF"];

pub const ANALYSIS_IMAGE_SIZE: (u32, u32) = (1920, 1080);
pub const ANALYSIS_IMAGE_RATIO: f64 = 1920.0 / 1080.0;
pub const CV_MATRIX_GAP_SIZE: f64 = 64.5;
pub const CV_BUFFER_BOX_GAP_SIZE: f64 = 42.0;
pub const CV_SEQUENCES_X_GAP_SIZE: f64 = 42.0;
pub const CV_SEQUENCES_Y_GAP_SIZE: f64 = 70.5;
pub const CV_DAEMONS_GAP_SIZE: f64 = CV_SEQUENCES_Y_GAP_SIZE;
pub const BASE_SEQUENCE_TEMPLATE_WIDTH: u32 = 330;

pub const BUFFER_MIN_X_THRESHOLD: u32 = 35;
pub const BUFFER_COUNT_THRESHOLD: usize = 10;
pub const SEQUENCE_PATH_MAX_SIZE: usize = 8;
pub const VALID_MATRIX_SIZES: RangeInclusive<usize> = 4..=8;
pub const MAX_SOLUTION_PATH_LENGTH: usize = 12;
pub const MAX_SIZE_ESTIMATE_THRESHOLD: usize = 3500;

pub const BEEP_START: f32 = 800.0;
pub const BEEP_SUCCESS: f32 = 1000.0;
pub const BEEP_FAIL: f32 = 625.0;
pub const BEEP_DURATION_MS: u64 = 100;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Daemon {
    DatamineV1,
    DatamineV2,
    DatamineV3,
    Icepick,
    MassVulnerability,
    CameraShutdown,
    FriendlyTurrets,
    TurretShutdown,
    OpticsJammer,
    WeaponsJammer,
    DatamineCopyMalware,
    NeutralizeMalware,
    GainAccess,
    DatamineCraftingSpecs,
    BasicDatamine,
    AdvancedDatamine,
    ExpertDatamine,
}

impl Daemon {
    pub const ALL: [Daemon; 17] = [
        Daemon::DatamineV1,
        Daemon::DatamineV2,
        Daemon::DatamineV3,
        Daemon::Icepick,
        Daemon::MassVulnerability,
        Daemon::CameraShutdown,
        Daemon::FriendlyTurrets,
        Daemon::TurretShutdown,
        Daemon::OpticsJammer,
        Daemon::WeaponsJammer,
        Daemon::DatamineCopyMalware,
        Daemon::NeutralizeMalware,
        Daemon::GainAccess,
        Daemon::DatamineCraftingSpecs,
        Daemon::BasicDatamine,
        Daemon::AdvancedDatamine,
        Daemon::ExpertDatamine,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Daemon::DatamineV1 => "datamine_v1",
            Daemon::DatamineV2 => "datamine_v2",
            Daemon::DatamineV3 => "datamine_v3",
            Daemon::Icepick => "icepick",
            Daemon::MassVulnerability => "mass_vulnerability",
            Daemon::CameraShutdown => "camera_shutdown",
            Daemon::FriendlyTurrets => "friendly_turrets",
            Daemon::TurretShutdown => "turret_shutdown",
            Daemon::OpticsJammer => "optics_jammer",
            Daemon::WeaponsJammer => "weapons_jammer",
            Daemon::DatamineCopyMalware => "datamine_copy_malware",
            Daemon::NeutralizeMalware => "neutralize_malware",
            Daemon::GainAccess => "gain_access",
            Daemon::DatamineCraftingSpecs => "datamine_crafting_specs",
            Daemon::BasicDatamine => "basic_datamine",
            Daemon::AdvancedDatamine => "advanced_datamine",
            Daemon::ExpertDatamine => "expert_datamine",
        }
    }

    pub fn from_str_id(s: &str) -> Option<Self> {
        match s {
            "datamine_v1" => Some(Daemon::DatamineV1),
            "datamine_v2" => Some(Daemon::DatamineV2),
            "datamine_v3" => Some(Daemon::DatamineV3),
            "icepick" => Some(Daemon::Icepick),
            "mass_vulnerability" => Some(Daemon::MassVulnerability),
            "camera_shutdown" => Some(Daemon::CameraShutdown),
            "friendly_turrets" => Some(Daemon::FriendlyTurrets),
            "turret_shutdown" => Some(Daemon::TurretShutdown),
            "optics_jammer" => Some(Daemon::OpticsJammer),
            "weapons_jammer" => Some(Daemon::WeaponsJammer),
            "datamine_copy_malware" => Some(Daemon::DatamineCopyMalware),
            "neutralize_malware" => Some(Daemon::NeutralizeMalware),
            "gain_access" => Some(Daemon::GainAccess),
            "datamine_crafting_specs" => Some(Daemon::DatamineCraftingSpecs),
            "basic_datamine" => Some(Daemon::BasicDatamine),
            "advanced_datamine" => Some(Daemon::AdvancedDatamine),
            "expert_datamine" => Some(Daemon::ExpertDatamine),
            _ => None,
        }
    }

    pub fn is_common(&self) -> bool {
        matches!(
            self,
            Daemon::DatamineV1
                | Daemon::DatamineV2
                | Daemon::DatamineV3
                | Daemon::Icepick
                | Daemon::MassVulnerability
                | Daemon::CameraShutdown
                | Daemon::FriendlyTurrets
                | Daemon::TurretShutdown
                | Daemon::OpticsJammer
                | Daemon::WeaponsJammer
                | Daemon::BasicDatamine
                | Daemon::AdvancedDatamine
                | Daemon::ExpertDatamine
        )
    }

    pub fn is_datamine_v1(&self) -> bool {
        matches!(self, Daemon::DatamineV1 | Daemon::BasicDatamine)
    }

    pub fn is_datamine_v2(&self) -> bool {
        matches!(self, Daemon::DatamineV2 | Daemon::AdvancedDatamine)
    }

    pub fn is_datamine_v3(&self) -> bool {
        matches!(self, Daemon::DatamineV3 | Daemon::ExpertDatamine)
    }

    pub fn is_datamine(&self) -> bool {
        self.is_datamine_v1() || self.is_datamine_v2() || self.is_datamine_v3()
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Title {
    Breach,
    Buffer,
    Sequences,
}

impl Title {
    pub const ALL: [Title; 3] = [Title::Breach, Title::Buffer, Title::Sequences];

    pub fn as_str(&self) -> &'static str {
        match self {
            Title::Breach => "breach",
            Title::Buffer => "buffer",
            Title::Sequences => "sequences",
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct BoundsRect {
    pub x1: u32,
    pub y1: u32,
    pub x2: u32,
    pub y2: u32,
}

impl BoundsRect {
    pub fn width(&self) -> u32 {
        self.x2.saturating_sub(self.x1)
    }

    pub fn height(&self) -> u32 {
        self.y2.saturating_sub(self.y1)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ScreenBounds {
    pub code_matrix: BoundsRect,
    pub buffer_box: BoundsRect,
    pub sequences: BoundsRect,
    pub daemons: BoundsRect,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct BreachProtocolData {
    pub data: Vec<Vec<u8>>,
    pub matrix_size: usize,
    pub buffer_size: usize,
    pub sequences: Vec<Vec<u8>>,
    pub daemons: Vec<Option<Daemon>>,
    pub daemon_names: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SequencePathData {
    pub all_sequence_paths: Vec<Vec<u8>>,
    pub shortest_solution: Option<Vec<u8>>,
    pub shortest_solution_path: Option<Vec<(usize, usize)>>,
    pub solution_valid: bool,
    pub computationally_complex: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnalysisData {
    pub breach_protocol_data: BreachProtocolData,
    pub screen_bounds: ScreenBounds,
    pub screenshot: RgbImage,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutohackKeyBindings {
    pub activation: String,
    pub up: String,
    pub down: String,
    pub left: String,
    pub right: String,
}

impl Default for AutohackKeyBindings {
    fn default() -> Self {
        Self {
            activation: "f".to_string(),
            up: "up".to_string(),
            down: "down".to_string(),
            left: "left".to_string(),
            right: "right".to_string(),
        }
    }
}
