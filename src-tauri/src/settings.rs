//! Persisted app settings (`$APP_DATA/settings.json`).
//!
//! Small, flat, and forward-compatible: every field carries a serde
//! default so adding settings later never breaks an existing file, and
//! unknown fields from a *newer* build are silently dropped rather than
//! erroring. Writes are atomic-ish (write to `.tmp`, then rename) so a
//! crash mid-save can't leave half a JSON file behind.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Mutex;

/// Now-Playing-on-TFT feature switches.
///
/// Just the master switch: the loop refreshes the panel exclusively on
/// media changes (track / play-pause / art), so there is no cadence to
/// configure. Old settings files may carry `refresh_secs` /
/// `show_progress` from the timer era — serde silently drops them.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NowPlayingSettings {
    /// When true the polling loop starts with the app.
    pub enabled: bool,
}

/// "Keep working when the window is closed" switches.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundSettings {
    /// Closing the window hides to the system tray instead of quitting.
    pub close_to_tray: bool,
    /// Register with Windows startup (launched with `--hidden`).
    pub launch_at_login: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub now_playing: NowPlayingSettings,
    pub background: BackgroundSettings,
}

/// Mutex-guarded settings + their on-disk location.
///
/// `close_to_tray` is mirrored into an atomic because the window
/// close-requested handler is synchronous — it can't await the mutex.
pub struct SettingsStore {
    path: PathBuf,
    data: Mutex<AppSettings>,
    close_to_tray: AtomicBool,
}

impl SettingsStore {
    /// Load from `dir/settings.json`; any read/parse failure falls back to
    /// defaults (first run, corrupted file, …) — never fatal.
    pub fn load(dir: PathBuf) -> Self {
        let path = dir.join("settings.json");
        let data = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<AppSettings>(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            close_to_tray: AtomicBool::new(data.background.close_to_tray),
            data: Mutex::new(data),
        }
    }

    pub async fn get(&self) -> AppSettings {
        *self.data.lock().await
    }

    /// Lock-free read for the synchronous window-event handler.
    pub fn close_to_tray(&self) -> bool {
        self.close_to_tray.load(Ordering::Relaxed)
    }

    /// Mutate + persist. Persist errors are logged, not raised — settings
    /// still apply for the running session.
    pub async fn update(&self, f: impl FnOnce(&mut AppSettings)) -> AppSettings {
        let mut guard = self.data.lock().await;
        f(&mut guard);
        let snapshot = *guard;
        drop(guard);
        self.close_to_tray
            .store(snapshot.background.close_to_tray, Ordering::Relaxed);
        if let Err(e) = self.persist(&snapshot) {
            tracing::warn!("settings persist failed: {e}");
        }
        snapshot
    }

    fn persist(&self, data: &AppSettings) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(data).unwrap_or_default())?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_sane() {
        let s = AppSettings::default();
        assert!(!s.now_playing.enabled);
        assert!(!s.background.close_to_tray);
    }

    #[tokio::test]
    async fn roundtrip_through_disk() {
        let dir = std::env::temp_dir().join(format!("ak820-settings-test-{}", std::process::id()));
        let store = SettingsStore::load(dir.clone());
        store.update(|s| s.now_playing.enabled = true).await;
        let reloaded = SettingsStore::load(dir.clone());
        let got = reloaded.get().await;
        assert!(got.now_playing.enabled);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_fields_dont_break_parse() {
        // Includes the timer-era fields (`refresh_secs`, `show_progress`)
        // that old settings files still carry.
        let json = r#"{ "now_playing": { "enabled": true, "refresh_secs": 15, "show_progress": true }, "whatever": {} }"#;
        let parsed: AppSettings = serde_json::from_str(json).unwrap();
        assert!(parsed.now_playing.enabled);
    }
}
