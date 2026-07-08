//! Now-Playing on the TFT — background polling loop (Phase 5e/6e).
//!
//! Polls the Windows SMTC feed every second, renders the track (album
//! art + title/artist) into a 128 × 128 frame via
//! [`crate::now_playing_render`], and uploads it **only when the media
//! changed**: new track, play/pause flip, or new album art. Nothing
//! time-based ever re-uploads — every TFT write replays the firmware's
//! loading animation (HANDOFF § 6.9j), so the card is deliberately
//! static between media changes.
//!
//! ## Transport discipline (important, Win mode)
//!
//! Every upload goes through the shared [`ConnState`] mutex instead of
//! opening its own HID handle. The Win-native protocol is a stateful
//! START…COMMIT…FINISH transaction on a feature-report channel — if a
//! background upload interleaved with, say, `apply_lighting` on a second
//! handle, the firmware state machine wedges (§ 3b foot-gun in
//! HANDOFF.md). Serialising on the same mutex the Tauri commands use
//! makes that impossible. In Mac mode the panel has its own dedicated
//! 4 KB interface; we still do the upload under the mutex so a lighting
//! write can't trigger the firmware's TFT-reset coupling mid-transfer.
//!
//! ## Interaction with `TftMemory`
//!
//! When Now-Playing is active it owns the panel: `memory.forget()` runs
//! on start, and `lib.rs::restore_tft_quietly` calls
//! [`NowPlayingTftState::force_refresh`] instead of re-applying a stale
//! preset, so the next tick repaints the live card after any
//! side-effecting command resets the TFT.

use ak820_protocol::commands::tft::{TftAnimation, TftFrame};
use ak820_protocol::Connection;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{watch, Mutex, Notify};
use tokio::task::JoinHandle;

use crate::now_playing::{self, NowPlaying};
use crate::tft_memory::TftMemory;
use crate::{AppError, ConnState};

/// SMTC poll cadence. Cheap (in-process WinRT calls), and 1 s keeps
/// track-change latency imperceptible; actual TFT uploads are gated by
/// the change signature, not this interval.
const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// What the UI's status poll sees.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TrackStatus {
    pub running: bool,
    pub source: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub is_playing: bool,
}

struct Inner {
    stop_tx: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

#[derive(Default)]
pub struct NowPlayingTftState {
    inner: Mutex<Option<Inner>>,
    /// Set + notified when something outside the loop invalidated the
    /// panel (a side-effecting command reset the TFT) — forces a
    /// re-upload even though the track signature is unchanged.
    force_flag: Arc<AtomicBool>,
    force_notify: Arc<Notify>,
    status: Arc<StdMutex<TrackStatus>>,
}

impl NowPlayingTftState {
    pub async fn is_running(&self) -> bool {
        self.inner.lock().await.is_some()
    }

    pub fn status(&self) -> TrackStatus {
        self.status.lock().expect("status lock poisoned").clone()
    }

    /// Repaint on the next tick even if the track didn't change. Called
    /// after commands the firmware couples to a TFT reset.
    pub fn force_refresh(&self) {
        self.force_flag.store(true, Ordering::Relaxed);
        self.force_notify.notify_one();
    }

    /// Start the polling loop. No-op if already running (double-click
    /// in the UI shouldn't error). `memory.forget()` because the loop
    /// owns the panel from here on.
    pub async fn start(self: &Arc<Self>, conn: Arc<ConnState>, memory: Arc<TftMemory>) {
        let mut guard = self.inner.lock().await;
        if guard.is_some() {
            tracing::debug!("now_playing_tft: already running, ignoring start");
            return;
        }
        memory.forget().await;

        let (stop_tx, stop_rx) = watch::channel(false);
        let state = self.clone();
        let force_flag = self.force_flag.clone();
        let force_notify = self.force_notify.clone();
        let status = self.status.clone();
        status.lock().expect("status lock poisoned").running = true;

        let handle = tokio::spawn(async move {
            run_loop(conn, stop_rx, force_flag, force_notify, status.clone()).await;
            *status.lock().expect("status lock poisoned") = TrackStatus::default();
            *state.inner.lock().await = None;
            tracing::info!("now_playing_tft: loop exited, state cleared");
        });

        *guard = Some(Inner { stop_tx, handle });
        tracing::info!("now_playing_tft: started");
    }

    pub async fn stop(&self) {
        let Some(inner) = self.inner.lock().await.take() else {
            return;
        };
        let _ = inner.stop_tx.send(true);
        inner.handle.abort();
        *self.status.lock().expect("status lock poisoned") = TrackStatus::default();
        tracing::info!("now_playing_tft: stop requested");
    }
}

/// Change signature: any difference re-uploads. Deliberately contains
/// nothing time-based — only media identity and play state — so the
/// panel repaints exactly when the music itself changes.
type Signature = (String, bool, Option<String>, Option<String>, u64);

fn signature(np: &NowPlaying) -> Signature {
    (
        np.source.clone(),
        np.is_playing,
        np.title.clone(),
        np.artist.clone(),
        np.art_hash,
    )
}

async fn run_loop(
    conn: Arc<ConnState>,
    mut stop_rx: watch::Receiver<bool>,
    force_flag: Arc<AtomicBool>,
    force_notify: Arc<Notify>,
    status: Arc<StdMutex<TrackStatus>>,
) {
    let mut last_sig: Option<Signature> = None;
    // Album art frozen per track: some sources re-encode the thumbnail on
    // every SMTC read, so raw bytes (and our hash) can differ each poll
    // even though the picture is identical — without this, the loop would
    // re-upload every second and the panel would never leave the
    // firmware's loading animation. The first non-empty art we see for a
    // (title, artist) wins; a later transient fetch miss reuses it too.
    struct ArtLock {
        track_key: (Option<String>, Option<String>),
        bytes: Vec<u8>,
        hash: u64,
    }
    let mut art_lock: Option<ArtLock> = None;

    loop {
        if *stop_rx.borrow_and_update() {
            break;
        }

        let mut np = match tokio::task::spawn_blocking(now_playing::fetch).await {
            Ok(Some(v)) => v,
            Ok(None) | Err(_) => NowPlaying::none(),
        };

        let track_key = (np.title.clone(), np.artist.clone());
        match &art_lock {
            Some(lock) if lock.track_key == track_key => {
                np.art = Some(lock.bytes.clone());
                np.art_hash = lock.hash;
            }
            _ => {
                art_lock = np.art.clone().map(|bytes| ArtLock {
                    track_key,
                    bytes,
                    hash: np.art_hash,
                });
            }
        }

        *status.lock().expect("status lock poisoned") = TrackStatus {
            running: true,
            source: np.has_track().then(|| np.source.clone()),
            title: np.title.clone(),
            artist: np.artist.clone(),
            is_playing: np.is_playing,
        };

        let sig = signature(&np);
        let forced = force_flag.swap(false, Ordering::Relaxed);
        if forced || Some(&sig) != last_sig.as_ref() {
            // Render off-thread: album-art decode + resize is a few ms of
            // pure CPU, and `image` allocations don't belong on a worker.
            let frame =
                tokio::task::spawn_blocking(move || crate::now_playing_render::render(&np)).await;

            match frame {
                Ok(frame) => match upload_frame(&conn, frame).await {
                    Ok(()) => {
                        last_sig = Some(sig);
                    }
                    Err(e) => {
                        // Keyboard unplugged / asleep / mid-reconnect: log,
                        // keep last_sig unset so the next tick retries
                        // instead of wedging on one failed write.
                        last_sig = None;
                        tracing::debug!(?e, "now_playing_tft: upload failed, will retry");
                    }
                },
                Err(e) => tracing::warn!(?e, "now_playing_tft: render task join failed"),
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(POLL_INTERVAL) => {}
            _ = stop_rx.changed() => {}
            _ = force_notify.notified() => {}
        }
    }
}

/// Upload one frame through the shared connection mutex (see module docs
/// for why this must not open its own Win-mode handle).
async fn upload_frame(conn: &ConnState, frame: TftFrame) -> Result<(), AppError> {
    let anim = TftAnimation {
        frames: vec![frame],
    };
    conn.with(|slot| {
        let c = crate::ensure_open(slot)?;
        if c.is_win_native() {
            // Win mode: TFT upload rides the same transport as control
            // commands — reuse the cached connection.
            c.upload_tft_animation(&anim).map_err(AppError::from)
        } else {
            // Mac mode: dedicated 0xFF67 4 KB interface, opened per
            // upload (matches the apply_tft_* commands). Still under the
            // mutex so control writes can't interleave with the transfer.
            let tft = Connection::open_tft().map_err(AppError::from)?;
            tft.upload_tft_animation(&anim).map_err(AppError::from)
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing() -> NowPlaying {
        NowPlaying {
            source: "Spotify".into(),
            is_playing: true,
            title: Some("Midnight City".into()),
            artist: Some("M83".into()),
            ..Default::default()
        }
    }

    #[test]
    fn same_media_has_stable_signature() {
        // Two polls of the same playing track — nothing time-based may
        // leak into the signature, or the panel would re-upload (and
        // replay the firmware's loading animation) without a real change.
        assert_eq!(signature(&playing()), signature(&playing()));
    }

    #[test]
    fn play_pause_changes_signature() {
        let mut paused = playing();
        paused.is_playing = false;
        assert_ne!(signature(&playing()), signature(&paused));
    }

    #[test]
    fn track_change_changes_signature() {
        let mut other = playing();
        other.title = Some("Wait".into());
        assert_ne!(signature(&playing()), signature(&other));
    }

    #[test]
    fn art_change_changes_signature() {
        let mut with_art = playing();
        with_art.art_hash = 42;
        assert_ne!(signature(&playing()), signature(&with_art));
    }
}
