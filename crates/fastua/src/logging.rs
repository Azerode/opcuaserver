//! Log sink behind [`crate::log!`]: stderr by default, or an append-only
//! file (`--log-file`, and always for the Windows service, which has no
//! console). The file is rotated to `<name>.1` when it passes
//! [`ROTATE_BYTES`]. Logging is never on the request path.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Size at which the log file is renamed to `<name>.1` (the previous `.1`
/// is dropped).
pub const ROTATE_BYTES: u64 = 10 * 1024 * 1024;

struct Sink {
    path: PathBuf,
    file: File,
    size: u64,
}

static FILE: OnceLock<Mutex<Sink>> = OnceLock::new();

/// Sends every later log line to `path` (created with its parent
/// directory, appended to). Only the first call takes effect.
pub fn to_file(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = FILE.set(Mutex::new(Sink { path: path.to_path_buf(), file, size }));
    Ok(())
}

/// True once [`to_file`] succeeded.
pub fn is_file() -> bool {
    FILE.get().is_some()
}

/// Writes one timestamped line (seconds.milliseconds since the Unix epoch).
pub fn line(args: std::fmt::Arguments) {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let Some(sink) = FILE.get() else {
        eprintln!("[{}.{:03}] {}", d.as_secs(), d.subsec_millis(), args);
        return;
    };
    let text = format!("[{}.{:03}] {}\n", d.as_secs(), d.subsec_millis(), args);
    let mut s = sink.lock().unwrap_or_else(|e| e.into_inner());
    if s.size + text.len() as u64 > ROTATE_BYTES && s.size > 0 {
        let mut old = s.path.clone().into_os_string();
        old.push(".1");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&s.path, &old);
        if let Ok(f) = OpenOptions::new().create(true).append(true).open(&s.path) {
            s.file = f;
            s.size = 0;
        }
    }
    if s.file.write_all(text.as_bytes()).is_ok() {
        s.size += text.len() as u64;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rotates_the_file() {
        let dir = std::env::temp_dir().join(format!("fastua-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("sub").join("fastua.log");
        super::to_file(&path).unwrap();
        assert!(super::is_file());
        let big = "x".repeat(1024 * 1024);
        for _ in 0..11 {
            crate::log!("{big}");
        }
        let mut rotated = path.clone().into_os_string();
        rotated.push(".1");
        assert!(std::fs::metadata(&rotated).unwrap().len() > 8 * 1024 * 1024);
        assert!(std::fs::metadata(&path).unwrap().len() < super::ROTATE_BYTES);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
