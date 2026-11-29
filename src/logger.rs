use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::config::log_file_path;

const MAX_LOG_BYTES: u64 = 500_000;

struct CpahLogger {
    file: Mutex<Option<BufWriter<File>>>,
}

impl CpahLogger {
    fn open_log_writer() -> Option<BufWriter<File>> {
        let path = log_file_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() >= MAX_LOG_BYTES {
                let mut backup = path.as_os_str().to_os_string();
                backup.push(".1");
                let _ = fs::rename(&path, backup);
            }
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()
            .map(BufWriter::new)
    }
}

impl Log for CpahLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= Level::Debug
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let timestamp = format_utc_timestamp();
        let line = format!(
            "{} [{}] [CPAH] ({}): {}\n",
            timestamp,
            record.level(),
            record.target(),
            record.args()
        );
        eprint!("{line}");

        if let Ok(mut guard) = self.file.lock() {
            if guard.is_none() {
                *guard = Self::open_log_writer();
            }
            if let Some(writer) = guard.as_mut() {
                let _ = writer.write_all(line.as_bytes());
                let _ = writer.flush();
            }
        }
    }

    fn flush(&self) {
        if let Ok(mut guard) = self.file.lock() {
            if let Some(writer) = guard.as_mut() {
                let _ = writer.flush();
            }
        }
    }
}

fn format_utc_timestamp() -> String {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = duration.as_secs();
    let millis = duration.subsec_millis();

    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (UTC)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}:{second:02}.{millis:03}")
}

static LOGGER_INIT: OnceLock<()> = OnceLock::new();

pub fn init_logger() {
    LOGGER_INIT.get_or_init(|| {
        let logger = CpahLogger {
            file: Mutex::new(CpahLogger::open_log_writer()),
        };
        if log::set_boxed_logger(Box::new(logger)).is_ok() {
            log::set_max_level(LevelFilter::Debug);
        }
    });
}
