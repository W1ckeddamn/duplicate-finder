use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub folder: String,
    pub excluded_dirs: String,
    pub patterns: String,
    pub extensions: String,
    pub protected_dirs: String,
    pub min_size: u64,
    pub timeout_secs: u64,
    pub preferred_folder: String,
    pub criterion: usize,
    pub kind: usize,
    pub threshold: u32,
    pub exact: bool,
    pub method: String,
    pub use_cache: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            folder: String::new(),
            excluded_dirs: String::new(),
            patterns: String::new(),
            extensions: String::new(),
            protected_dirs: String::new(),
            min_size: 0,
            timeout_secs: 30,
            preferred_folder: String::new(),
            criterion: 0,
            kind: 0,
            threshold: 5,
            exact: false,
            method: "image-oriented".into(),
            use_cache: true,
        }
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("DUPLICATE_FINDER_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .or_else(|| std::env::var_os("HOME"))
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("DuplicateFinder")
        })
}
pub fn load(path: &Path) -> Result<Settings, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| format!("Настройки повреждены: {e}"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e.to_string()),
    }
}
pub fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = path.with_extension(format!("json.{}.{suffix}.tmp", std::process::id()));
    let result = (|| -> Result<(), String> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        file.write_all(&serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        std::fs::rename(&temporary, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_roundtrip_preserves_protection_and_corruption_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = Settings {
            folder: "D:/Photos".into(),
            protected_dirs: "D:/Originals".into(),
            timeout_secs: 30,
            ..Default::default()
        };
        save(&path, &settings).unwrap();
        assert_eq!(load(&path).unwrap().protected_dirs, "D:/Originals");
        std::fs::write(&path, b"broken").unwrap();
        assert!(load(&path).is_err());
    }
}
