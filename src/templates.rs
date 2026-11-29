use std::collections::HashMap;

use image::ImageFormat;
use serde::Deserialize;

use crate::error::CpahError;
use crate::models::{CODE_NAMES, CV_DAEMONS_GAP_SIZE, Daemon, Title};

include!(concat!(env!("OUT_DIR"), "/embedded_templates.rs"));

#[derive(Clone, Debug)]
pub struct PreparedTemplate {
    pub width: u32,
    pub height: u32,
    pub zero_mean_rgb: Vec<f32>,
    pub norm: f64,
}

impl PreparedTemplate {
    pub fn from_png_bytes(bytes: &[u8]) -> Result<Self, CpahError> {
        let img = image::load_from_memory_with_format(bytes, ImageFormat::Png)
            .map_err(|err| CpahError::ScreenshotParseFailed(format!("Failed to decode template PNG: {err}")))?
            .to_rgb8();

        let width = img.width();
        let height = img.height();
        let raw = img.as_raw();
        let pixel_count = (width as usize) * (height as usize);
        if pixel_count == 0 {
            return Err(CpahError::ScreenshotParseFailed(
                "Template PNG has zero pixels".to_string(),
            ));
        }

        let mut sum = [0.0f64; 3];
        for px in raw.chunks_exact(3) {
            sum[0] += f64::from(px[0]);
            sum[1] += f64::from(px[1]);
            sum[2] += f64::from(px[2]);
        }
        let n = pixel_count as f64;
        let mean = [sum[0] / n, sum[1] / n, sum[2] / n];

        let mut zero_mean_rgb = Vec::with_capacity(raw.len());
        let mut sq_sum = 0.0f64;
        for px in raw.chunks_exact(3) {
            for c in 0..3 {
                let diff = f64::from(px[c]) - mean[c];
                sq_sum += diff * diff;
                zero_mean_rgb.push(diff as f32);
            }
        }

        Ok(Self {
            width,
            height,
            zero_mean_rgb,
            norm: sq_sum.sqrt(),
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
struct LanguageMeta {
    name: String,
    daemons_gap_size: Option<f64>,
    daemons: HashMap<String, String>,
}

struct LanguageEntry {
    dir: &'static str,
    meta: LanguageMeta,
}

pub struct TemplateBank {
    languages: Vec<LanguageEntry>,
    buffer_box: PreparedTemplate,
    default_codes: [PreparedTemplate; 6],
    default_small_codes: [PreparedTemplate; 6],
    codes: Option<[PreparedTemplate; 6]>,
    small_codes: Option<[PreparedTemplate; 6]>,
    titles: Option<HashMap<Title, PreparedTemplate>>,
    daemons: Option<HashMap<Daemon, PreparedTemplate>>,
    daemon_names: Option<HashMap<Daemon, String>>,
    daemons_gap_size: Option<f64>,
    current_language: Option<String>,
}

fn load_template(rel_path: &str) -> Result<PreparedTemplate, CpahError> {
    let bytes = get_template_bytes(rel_path).ok_or_else(|| {
        CpahError::ScreenshotParseFailed(format!("Missing embedded template: {rel_path}"))
    })?;
    PreparedTemplate::from_png_bytes(bytes)
}

fn load_code_array(prefix: &str, small: bool) -> Result<[PreparedTemplate; 6], CpahError> {
    let suffix = if small { "_small.png" } else { ".png" };
    let t0 = load_template(&format!("{prefix}code_0{suffix}"))?;
    let t1 = load_template(&format!("{prefix}code_1{suffix}"))?;
    let t2 = load_template(&format!("{prefix}code_2{suffix}"))?;
    let t3 = load_template(&format!("{prefix}code_3{suffix}"))?;
    let t4 = load_template(&format!("{prefix}code_4{suffix}"))?;
    let t5 = load_template(&format!("{prefix}code_5{suffix}"))?;
    let _ = CODE_NAMES;
    Ok([t0, t1, t2, t3, t4, t5])
}

fn load_language_entries() -> Result<Vec<LanguageEntry>, CpahError> {
    let mut entries = Vec::with_capacity(LANGUAGE_DIRS.len());
    for &dir in LANGUAGE_DIRS {
        let meta_path = format!("languages/{dir}/meta.json");
        let bytes = get_template_bytes(&meta_path).ok_or_else(|| {
            CpahError::InvalidConfig(format!("Missing embedded metadata: {meta_path}"))
        })?;
        let meta: LanguageMeta = serde_json::from_slice(bytes).map_err(|err| {
            CpahError::InvalidConfig(format!("Invalid metadata in {meta_path}: {err}"))
        })?;
        entries.push(LanguageEntry { dir, meta });
    }
    Ok(entries)
}

impl TemplateBank {
    pub fn new() -> Result<Self, CpahError> {
        let languages = load_language_entries()?;
        let buffer_box = load_template("buffer_box.png")?;
        let default_codes = load_code_array("", false)?;
        let default_small_codes = load_code_array("", true)?;

        Ok(Self {
            languages,
            buffer_box,
            default_codes,
            default_small_codes,
            codes: None,
            small_codes: None,
            titles: None,
            daemons: None,
            daemon_names: None,
            daemons_gap_size: None,
            current_language: None,
        })
    }

    pub fn supported_languages() -> Vec<String> {
        load_language_entries()
            .map(|entries| entries.into_iter().map(|e| e.meta.name).collect())
            .unwrap_or_default()
    }

    pub fn load_language(&mut self, language: &str) -> Result<(), CpahError> {
        let entry = self
            .languages
            .iter()
            .find(|e| e.meta.name == language)
            .ok_or_else(|| {
                CpahError::InvalidNewConfig(format!(
                    "Detection language {language} is not supported"
                ))
            })?;

        let lang_prefix = format!("languages/{}/", entry.dir);

        if get_template_bytes(&format!("{lang_prefix}code_0.png")).is_some() {
            self.codes = Some(load_code_array(&lang_prefix, false)?);
            self.small_codes = Some(load_code_array(&lang_prefix, true)?);
        } else {
            self.codes = Some(self.default_codes.clone());
            self.small_codes = Some(self.default_small_codes.clone());
        }

        let mut titles = HashMap::with_capacity(Title::ALL.len());
        for title in Title::ALL {
            let path = format!("{lang_prefix}title_{}.png", title.as_str());
            titles.insert(title, load_template(&path)?);
        }

        let mut daemons = HashMap::new();
        for daemon in Daemon::ALL {
            let path = format!("{lang_prefix}daemon_{}.png", daemon.as_str());
            if let Some(bytes) = get_template_bytes(&path) {
                daemons.insert(daemon, PreparedTemplate::from_png_bytes(bytes)?);
            }
        }

        let mut daemon_names = HashMap::new();
        for (key, name) in &entry.meta.daemons {
            if let Some(daemon) = Daemon::from_str_id(key) {
                daemon_names.insert(daemon, name.clone());
            }
        }

        self.titles = Some(titles);
        self.daemons = Some(daemons);
        self.daemon_names = Some(daemon_names);
        self.daemons_gap_size = Some(entry.meta.daemons_gap_size.unwrap_or(CV_DAEMONS_GAP_SIZE));
        self.current_language = Some(entry.meta.name.clone());

        Ok(())
    }

    pub fn buffer_box(&self) -> &PreparedTemplate {
        &self.buffer_box
    }

    pub fn codes(&self) -> Result<&[PreparedTemplate; 6], CpahError> {
        self.codes.as_ref().ok_or_else(|| {
            CpahError::InvalidNewConfig("TemplateBank::codes requires a loaded language".into())
        })
    }

    pub fn small_codes(&self) -> Result<&[PreparedTemplate; 6], CpahError> {
        self.small_codes.as_ref().ok_or_else(|| {
            CpahError::InvalidNewConfig(
                "TemplateBank::small_codes requires a loaded language".into(),
            )
        })
    }

    pub fn titles(&self) -> Result<&HashMap<Title, PreparedTemplate>, CpahError> {
        self.titles.as_ref().ok_or_else(|| {
            CpahError::InvalidNewConfig("TemplateBank::titles requires a loaded language".into())
        })
    }

    pub fn daemons(&self) -> Result<&HashMap<Daemon, PreparedTemplate>, CpahError> {
        self.daemons.as_ref().ok_or_else(|| {
            CpahError::InvalidNewConfig("TemplateBank::daemons requires a loaded language".into())
        })
    }

    pub fn daemon_names(&self) -> Result<&HashMap<Daemon, String>, CpahError> {
        self.daemon_names.as_ref().ok_or_else(|| {
            CpahError::InvalidNewConfig(
                "TemplateBank::daemon_names requires a loaded language".into(),
            )
        })
    }

    pub fn daemons_gap_size(&self) -> Result<f64, CpahError> {
        self.daemons_gap_size.ok_or_else(|| {
            CpahError::InvalidNewConfig(
                "TemplateBank::daemons_gap_size requires a loaded language".into(),
            )
        })
    }

    pub fn current_language(&self) -> Option<&str> {
        self.current_language.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_12_languages_load_cleanly() {
        let langs = TemplateBank::supported_languages();
        assert_eq!(langs.len(), 12);
        assert_eq!(LANGUAGE_DIRS.len(), 12);

        let mut bank = TemplateBank::new().expect("TemplateBank::new should succeed");
        assert!(bank.buffer_box().width > 0);
        assert!(bank.buffer_box().norm > 0.0);

        for lang in &langs {
            bank.load_language(lang)
                .unwrap_or_else(|e| panic!("Failed to load language {lang}: {e}"));
            assert_eq!(bank.current_language(), Some(lang.as_str()));
            assert_eq!(bank.codes().unwrap().len(), 6);
            assert_eq!(bank.small_codes().unwrap().len(), 6);
            assert_eq!(bank.titles().unwrap().len(), 3);
            assert!(!bank.daemons().unwrap().is_empty());
            assert!(!bank.daemon_names().unwrap().is_empty());
            assert!(bank.daemons_gap_size().unwrap() > 0.0);
        }

        bank.load_language("简体中文").unwrap();
        let zh_daemons = bank.daemons().unwrap();
        assert!(zh_daemons.contains_key(&Daemon::BasicDatamine));
        assert!(zh_daemons.contains_key(&Daemon::AdvancedDatamine));
        assert!((bank.daemons_gap_size().unwrap() - 62.0).abs() < 1e-9);
    }
}
