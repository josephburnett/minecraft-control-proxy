//! File logger. stdout carries MCP, so logs never go there.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct FileLogger {
    file: Mutex<File>,
    level: log::LevelFilter,
}

impl FileLogger {
    pub fn open(path: &Path, level: log::LevelFilter) -> std::io::Result<FileLogger> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(FileLogger {
            file: Mutex::new(file),
            level,
        })
    }

    /// Install as the global logger.
    pub fn install(self) -> Result<(), String> {
        let level = self.level;
        log::set_logger(Box::leak(Box::new(self))).map_err(|e| e.to_string())?;
        log::set_max_level(level);
        Ok(())
    }
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` for milliseconds since the Unix epoch.
pub fn timestamp(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60,
        ms % 1000
    )
}

pub fn format_record(ms: u64, record: &log::Record) -> String {
    format!(
        "{} {:<5} {}: {}\n",
        timestamp(ms),
        record.level(),
        record.target(),
        record.args()
    )
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= self.level
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let line = format_record(ms, record);
        let mut f = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let _ = f.write_all(line.as_bytes());
    }

    fn flush(&self) {
        let _ = self.file.lock().unwrap_or_else(|e| e.into_inner()).flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log::Log;

    #[test]
    fn timestamps() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(timestamp(951_782_400_123), "2000-02-29T00:00:00.123Z");
        assert_eq!(timestamp(1_793_534_400_000), "2026-11-01T12:00:00.000Z");
    }

    #[test]
    fn writes_filtered_lines() {
        let path = std::env::temp_dir().join(format!("mcbridge-log-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let l = FileLogger::open(&path, log::LevelFilter::Info).unwrap();
        l.log(
            &log::Record::builder()
                .level(log::Level::Info)
                .target("mcbridge::serve")
                .args(format_args!("hello {}", 1))
                .build(),
        );
        l.log(
            &log::Record::builder()
                .level(log::Level::Debug)
                .target("x")
                .args(format_args!("hidden"))
                .build(),
        );
        l.flush();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("INFO  mcbridge::serve: hello 1"), "{text}");
        std::fs::remove_file(&path).ok();
    }
}
