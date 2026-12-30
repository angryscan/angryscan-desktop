//! Atomic persistence for desktop UI preferences (`<config_dir>/desktop.toml`).

use std::fmt;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tempfile::NamedTempFile;

use crate::HostError;
use crate::dto::{DesktopPrefsDto, UpdateDesktopPrefsRequest};

/// File name stored inside `<config_dir>`.
pub const DESKTOP_PREFS_FILE_NAME: &str = "desktop.toml";

/// Supported `desktop.toml` schema version.
pub const DESKTOP_PREFS_SCHEMA_VERSION: u32 = 1;

/// Thread-safe, atomic store for `<config_dir>/desktop.toml`.
#[derive(Clone)]
pub struct DesktopPrefsStore {
    path: PathBuf,
    write_lock: Arc<Mutex<()>>,
}

impl fmt::Debug for DesktopPrefsStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DesktopPrefsStore")
            .field("file_name", &DESKTOP_PREFS_FILE_NAME)
            .finish_non_exhaustive()
    }
}

impl DesktopPrefsStore {
    /// Creates a store targeting `<config_dir>/desktop.toml`.
    #[must_use]
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            path: config_dir.into().join(DESKTOP_PREFS_FILE_NAME),
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Returns the path to `desktop.toml`.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads preferences from disk, returning [`DesktopPrefsDto::default`] if the file does not exist.
    pub fn load_or_default(&self) -> Result<DesktopPrefsDto, HostError> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(contents) => contents,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(DesktopPrefsDto::default()),
            Err(err) => return Err(HostError::Io(err)),
        };

        let prefs: DesktopPrefsDto = toml::from_str(&raw).map_err(|_| {
            HostError::InvalidInput("invalid desktop preferences file format".to_owned())
        })?;

        if prefs.schema_version != DESKTOP_PREFS_SCHEMA_VERSION {
            return Err(HostError::InvalidInput(format!(
                "unsupported desktop preferences schema_version: {}",
                prefs.schema_version
            )));
        }

        Ok(prefs)
    }

    /// Atomically persists updated preferences to `<config_dir>/desktop.toml`.
    pub fn save(&self, req: &UpdateDesktopPrefsRequest) -> Result<DesktopPrefsDto, HostError> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);

        let prefs = DesktopPrefsDto {
            schema_version: DESKTOP_PREFS_SCHEMA_VERSION,
            theme: req.theme,
            locale: req.locale,
            shell: req.shell,
            sidebar_collapsed: req.sidebar_collapsed,
            close_to_tray: req.close_to_tray,
            notifications_enabled: req.notifications_enabled,
            hide_values_on_blur: req.hide_values_on_blur,
        };

        let serialized = toml::to_string_pretty(&prefs).map_err(|_| {
            HostError::InvalidInput("failed to serialize desktop preferences".to_owned())
        })?;

        let parent = self
            .path
            .parent()
            .ok_or_else(|| HostError::InvalidInput("invalid preferences path".to_owned()))?;
        std::fs::create_dir_all(parent)?;

        let mut temp = NamedTempFile::new_in(parent)?;
        temp.write_all(serialized.as_bytes())?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist(&self.path)
            .map_err(|err| HostError::Io(err.error))?;

        Ok(prefs)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;
    use std::thread;

    use tempfile::tempdir;

    use super::{DESKTOP_PREFS_FILE_NAME, DESKTOP_PREFS_SCHEMA_VERSION, DesktopPrefsStore};
    use crate::HostError;
    use crate::dto::{
        DesktopPrefsDto, LocaleDto, ShellLayoutDto, ThemeDto, UpdateDesktopPrefsRequest,
    };

    #[test]
    fn load_or_default_returns_defaults_when_file_missing() {
        let dir = tempdir().expect("temp dir");
        let store = DesktopPrefsStore::new(dir.path());
        let prefs = store.load_or_default().expect("load defaults");
        assert_eq!(prefs, DesktopPrefsDto::default());
        assert_eq!(prefs.schema_version, DESKTOP_PREFS_SCHEMA_VERSION);
    }

    #[test]
    fn save_persists_atomically_and_roundtrips() {
        let dir = tempdir().expect("temp dir");
        let store = DesktopPrefsStore::new(dir.path());

        let req = UpdateDesktopPrefsRequest {
            theme: ThemeDto::Light,
            locale: LocaleDto::En,
            shell: ShellLayoutDto::Topbar,
            sidebar_collapsed: true,
            close_to_tray: false,
            notifications_enabled: false,
            hide_values_on_blur: false,
        };

        let saved = store.save(&req).expect("save prefs");
        assert_eq!(saved.schema_version, DESKTOP_PREFS_SCHEMA_VERSION);
        assert_eq!(saved.theme, ThemeDto::Light);
        assert_eq!(saved.locale, LocaleDto::En);
        assert_eq!(saved.shell, ShellLayoutDto::Topbar);
        assert!(saved.sidebar_collapsed);
        assert!(!saved.close_to_tray);
        assert!(!saved.notifications_enabled);
        assert!(!saved.hide_values_on_blur);

        let loaded = store.load_or_default().expect("load saved prefs");
        assert_eq!(loaded, saved);

        let dbg = format!("{store:?}");
        assert!(!dbg.contains(&dir.path().display().to_string()));
    }

    #[test]
    fn load_rejects_unsupported_schema_version_and_corrupt_toml() {
        let dir = tempdir().expect("temp dir");
        let store = DesktopPrefsStore::new(dir.path());
        let path = dir.path().join(DESKTOP_PREFS_FILE_NAME);

        let bad_version = r#"
schema_version = 99
theme = "dark"
locale = "ru"
shell = "sidebar"
sidebar_collapsed = false
close_to_tray = true
notifications_enabled = true
hide_values_on_blur = true
"#;
        fs::write(&path, bad_version).expect("write bad version");
        let err = store
            .load_or_default()
            .expect_err("reject unsupported schema");
        assert!(matches!(err, HostError::InvalidInput(_)));

        fs::write(&path, "not valid toml = [[[").expect("write corrupt toml");
        let err = store.load_or_default().expect_err("reject corrupt toml");
        assert!(matches!(err, HostError::InvalidInput(_)));
    }

    #[test]
    fn concurrent_saves_remain_valid_and_atomic() {
        let dir = tempdir().expect("temp dir");
        let store = Arc::new(DesktopPrefsStore::new(dir.path()));

        let handles: Vec<_> = (0..8)
            .map(|idx| {
                let store = Arc::clone(&store);
                thread::spawn(move || {
                    for step in 0..10 {
                        let req = UpdateDesktopPrefsRequest {
                            theme: if (idx + step) % 2 == 0 {
                                ThemeDto::Dark
                            } else {
                                ThemeDto::Light
                            },
                            locale: if idx % 2 == 0 {
                                LocaleDto::Ru
                            } else {
                                LocaleDto::En
                            },
                            shell: ShellLayoutDto::Sidebar,
                            sidebar_collapsed: step % 2 == 1,
                            close_to_tray: true,
                            notifications_enabled: true,
                            hide_values_on_blur: true,
                        };
                        store.save(&req).expect("concurrent save");
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().expect("thread join");
        }

        let loaded = store.load_or_default().expect("final load valid");
        assert_eq!(loaded.schema_version, DESKTOP_PREFS_SCHEMA_VERSION);
    }
}
