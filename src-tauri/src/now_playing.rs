//! Now-Playing reader for Windows.
//!
//! Sources track metadata from the **System Media Transport Controls**
//! (SMTC) — the OS-level media session every modern player publishes to.
//! That's the same feed the Windows volume-flyout media card shows, so it
//! covers Spotify desktop, YouTube / YouTube Music in Chromium and Firefox
//! browsers, Windows Media Player, foobar2000, etc. for free.
//!
//! Everything here is **blocking** (WinRT async ops resolved via `.get()`)
//! — call [`fetch`] from `spawn_blocking`, never from an async context.
//!
//! Playback position / duration are deliberately **not** read: the TFT
//! can't tick a timer (every visible change is a full re-upload through
//! the firmware's loading animation — see HANDOFF § 6.9j), so the
//! feature renders track identity only and refreshes on media changes.

use std::hash::{Hash, Hasher};

/// Snapshot of the current media session. `art` carries the *encoded*
/// thumbnail bytes (PNG/JPEG as published by the app); `art_hash` is a
/// cheap content fingerprint so the render loop can detect art changes
/// without comparing whole buffers.
#[derive(Debug, Clone, Default)]
pub struct NowPlaying {
    /// Human-readable source app ("Spotify", "Chrome", …).
    pub source: String,
    pub is_playing: bool,
    pub title: Option<String>,
    pub artist: Option<String>,
    /// Encoded album-art thumbnail bytes.
    pub art: Option<Vec<u8>>,
    pub art_hash: u64,
}

impl NowPlaying {
    pub fn none() -> Self {
        Self::default()
    }

    /// True when there's a session with at least a title to show.
    pub fn has_track(&self) -> bool {
        self.title.is_some()
    }
}

/// Fetch the current SMTC session, or `None` when no app is publishing
/// media state. Blocking — resolve from `spawn_blocking`.
#[cfg(target_os = "windows")]
pub fn fetch() -> Option<NowPlaying> {
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager as SessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
    };

    let manager = SessionManager::RequestAsync().ok()?.get().ok()?;
    let session = manager.GetCurrentSession().ok()?;

    let source = session
        .SourceAppUserModelId()
        .map(|s| pretty_source(&s.to_string_lossy()))
        .unwrap_or_else(|_| "Media".to_string());

    let is_playing = session
        .GetPlaybackInfo()
        .and_then(|i| i.PlaybackStatus())
        .map(|s| s == PlaybackStatus::Playing)
        .unwrap_or(false);

    let props = session.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    let non_empty = |s: windows::core::HSTRING| {
        let s = s.to_string_lossy();
        (!s.trim().is_empty()).then(|| s.trim().to_string())
    };
    let title = props.Title().ok().and_then(non_empty);
    let artist = props.Artist().ok().and_then(non_empty);

    let art = read_thumbnail(&props);
    let art_hash = art.as_deref().map(hash_bytes).unwrap_or(0);

    Some(NowPlaying {
        source,
        is_playing,
        title,
        artist,
        art,
        art_hash,
    })
}

#[cfg(not(target_os = "windows"))]
pub fn fetch() -> Option<NowPlaying> {
    None
}

/// Pull the encoded thumbnail bytes out of the session's
/// `IRandomAccessStreamReference`. Best-effort: any failure → `None`,
/// the renderer falls back to the art-less layout.
#[cfg(target_os = "windows")]
fn read_thumbnail(
    props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> Option<Vec<u8>> {
    use windows::Storage::Streams::DataReader;

    let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()?;
    // Thumbnails are typically 300×300 JPEG/PNG (tens of KB). Reject
    // anything absurd so a misbehaving app can't balloon our memory.
    if size == 0 || size > 4 * 1024 * 1024 {
        return None;
    }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let loaded = reader.LoadAsync(size as u32).ok()?.get().ok()?;
    let mut bytes = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    bytes.hash(&mut h);
    // 0 is reserved for "no art".
    h.finish().max(1)
}

/// Map raw AppUserModelIds ("Spotify.exe", "MSEdge", Firefox's install
/// hash, …) to a short display name for the frame footer.
#[allow(dead_code)] // non-Windows builds only see the stub fetch()
fn pretty_source(app_id: &str) -> String {
    let lower = app_id.to_ascii_lowercase();
    for (needle, name) in [
        ("spotify", "Spotify"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("edge", "Edge"),
        ("firefox", "Firefox"),
        ("opera", "Opera"),
        ("brave", "Brave"),
        ("vlc", "VLC"),
        ("zune", "Media Player"),
        ("wmplayer", "Media Player"),
        ("apple", "Apple Music"),
        ("tidal", "TIDAL"),
        ("deezer", "Deezer"),
        ("foobar", "foobar2000"),
    ] {
        if lower.contains(needle) {
            return name.to_string();
        }
    }
    // Strip ".exe" and path-ish noise from whatever's left.
    let base = app_id.rsplit(['\\', '/']).next().unwrap_or(app_id);
    base.trim_end_matches(".exe")
        .trim_end_matches(".EXE")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_source_maps_known_apps() {
        assert_eq!(pretty_source("Spotify.exe"), "Spotify");
        assert_eq!(pretty_source("MSEdge"), "Edge");
        assert_eq!(pretty_source("308046B0AF4A39CB"), "308046B0AF4A39CB");
        assert_eq!(pretty_source("C:\\Apps\\player.exe"), "player");
    }

    #[test]
    fn hash_bytes_never_returns_zero() {
        assert_ne!(hash_bytes(&[]), 0);
        assert_ne!(hash_bytes(&[1, 2, 3]), 0);
    }
}
