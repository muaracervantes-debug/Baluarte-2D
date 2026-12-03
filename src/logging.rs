//! File-based diagnostics written next to the executable.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use log::{Level, LevelFilter, Log, Metadata, Record};

struct FileLogger {
    file: Mutex<File>,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= Level::Trace
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }

        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();

        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        // Flush every entry immediately: the application may abort after a panic,
        // and the last diagnostic must not remain only in a userspace buffer.
        let _ = writeln!(
            file,
            "[{}.{:03}] [{:<5}] {}",
            elapsed.as_secs(),
            elapsed.subsec_millis(),
            record.level(),
            record.args()
        );
        let _ = file.flush();
    }

    fn flush(&self) {
        if let Ok(mut file) = self.file.lock() {
            let _ = file.flush();
        }
    }
}

static LOGGER: OnceLock<FileLogger> = OnceLock::new();

/// Starts logging to `baluarte.log` in the same directory as the executable.
/// The returned path is useful for showing the user exactly where diagnostics go.
pub fn init() -> Result<PathBuf, String> {
    let executable_path = std::env::current_exe()
        .map_err(|error| format!("Could not locate the executable: {error}"))?;
    let executable_directory = executable_path
        .parent()
        .ok_or_else(|| "The executable path has no parent directory.".to_owned())?;
    let log_path = executable_directory.join("baluarte.log");

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|error| {
            format!(
                "Could not create the log file at '{}': {error}",
                log_path.display()
            )
        })?;

    LOGGER
        .set(FileLogger {
            file: Mutex::new(file),
        })
        .map_err(|_| "The file logger was initialized more than once.".to_owned())?;

    log::set_logger(LOGGER.get().expect("Logger was just initialized"))
        .map_err(|error| format!("Could not register the file logger: {error}"))?;
    log::set_max_level(LevelFilter::Trace);

    std::panic::set_hook(Box::new(|panic_info| {
        log::error!("APPLICATION PANIC: {panic_info}");
        log::error!(
            "PANIC BACKTRACE:\n{}",
            std::backtrace::Backtrace::force_capture()
        );
    }));

    log::info!("============================================================");
    log::info!("Baluarte 2D starting");
    log::info!("Version: {}", env!("CARGO_PKG_VERSION"));
    log::info!("Executable: {}", executable_path.display());
    log::info!("Working directory: {:?}", std::env::current_dir());
    log::info!(
        "Platform: {} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    log::info!("Log file: {}", log_path.display());

    Ok(log_path)
}
