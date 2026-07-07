use ak820_protocol::{
    commands::keymap::Keymap,
    commands::lighting::{Direction, LightingConfig, Mode},
    commands::macros::{Macro, MACRO_BYTE_LIMIT, MACRO_SLOT_COUNT, MAX_ACTIONS_PER_MACRO},
    commands::per_key_rgb::CustomLedMap,
    commands::system::{DeviceInfoReport, GameMode, SleepPreset, SLEEP_PRESETS},
    commands::tft_image::{self, FitMode},
    commands::tft_presets::{self, TftPresetInfo},
    device::ProbeReport,
    Connection, DeviceInfo,
};
use serde::Serialize;
use std::sync::Arc;
use tauri::{Manager, State};
use tokio::sync::Mutex;
use tracing_subscriber::EnvFilter;

mod tft_memory;
use tft_memory::TftMemory;

#[derive(Debug, thiserror::Error, Serialize)]
#[serde(tag = "kind", content = "message")]
pub enum AppError {
    #[error("protocol error: {0}")]
    Protocol(String),
}

impl From<ak820_protocol::Error> for AppError {
    fn from(value: ak820_protocol::Error) -> Self {
        AppError::Protocol(value.to_string())
    }
}

/// Holds a single open control connection across calls so we don't
/// re-enumerate and re-open the HID device on every UI tick.
///
/// **Why `tokio::sync::Mutex`** (not `std::sync::Mutex`):
/// HID I/O is synchronous and can block for tens of milliseconds per call.
/// With a `std` mutex, an awaiting Tauri command parks its tokio worker
/// thread; under modest concurrency that exhausts the worker pool and the
/// webview freezes (we hit this on the System, Macros, and Keymap views).
/// The tokio mutex suspends only the awaiting *task*, leaving the worker
/// free for unrelated commands (probe polling, frontend rendering callbacks,
/// etc.). All HID-touching commands are now `async fn` and acquire this
/// mutex via `.lock().await`.
#[derive(Default)]
pub struct ConnState(Mutex<Option<Connection>>);

impl ConnState {
    /// Acquire the connection slot, run a synchronous closure that may touch
    /// HID, and release the lock. Wraps `tokio::sync::Mutex::lock().await`
    /// so callers don't repeat the boilerplate. The closure itself stays
    /// sync because the underlying `hidapi` I/O is blocking — that's
    /// acceptable because we hold the mutex for short bursts and the
    /// concurrent runtime can still progress other tasks.
    ///
    /// **Auto-reconnect**: if a *cached* `Connection` returns a stale-handle
    /// error (device unplugged, USB sleep, hidapi handle invalidated), the
    /// slot is cleared and the closure runs once more. The retry re-enters
    /// `ensure_open()`, which re-enumerates and re-opens the HID device —
    /// so the first action after a re-plug succeeds transparently without
    /// the user having to click Refresh twice.
    ///
    /// We require `FnMut` (not `FnOnce`) for this. All current call sites
    /// borrow their inputs (`&keymap`, `&map`, etc.) rather than consuming
    /// them, so the closure can be called twice without lifetime issues.
    async fn with<R, F>(&self, mut f: F) -> Result<R, AppError>
    where
        F: FnMut(&mut Option<Connection>) -> Result<R, AppError>,
    {
        let mut guard = self.0.lock().await;
        let had_cached_conn = guard.is_some();
        match f(&mut guard) {
            Ok(v) => Ok(v),
            Err(err) if had_cached_conn && is_stale_handle_error(&err) => {
                // The cached HID handle is no good. Drop it and retry once
                // with a fresh open — covers unplug/replug and USB sleep /
                // wake where hidapi returns "Device is disconnected".
                tracing::info!(?err, "stale HID handle, clearing slot and retrying once");
                *guard = None;
                f(&mut guard)
            }
            Err(err) => Err(err),
        }
    }
}

/// Pattern-match on the stringified error to decide whether the cached HID
/// handle is suspect. Errors raised by `Connection::open_control()` itself
/// (i.e. when the slot was already empty) shouldn't trigger a retry — the
/// caller in [`ConnState::with`] gates this with `had_cached_conn`.
fn is_stale_handle_error(err: &AppError) -> bool {
    let AppError::Protocol(msg) = err;
    // hidapi wraps platform errors with a "HID error: …" prefix, the body
    // typically mentions "disconnected" or "Device not found" depending
    // on which call (read / write / re-enumeration) tripped first.
    msg.contains("disconnected") || msg.contains("Device not found") || msg.contains("HID error")
}

pub(crate) fn ensure_open(slot: &mut Option<Connection>) -> Result<&Connection, AppError> {
    if slot.is_none() {
        *slot = Some(Connection::open_control()?);
    }
    Ok(slot.as_ref().unwrap())
}

#[tauri::command]
fn list_devices() -> Result<Vec<DeviceInfo>, AppError> {
    Ok(ak820_protocol::enumerate()?)
}

/// What the active transport can and cannot do. The Windows-native protocol
/// (hardware switch on "Win") is write-only for most feature families —
/// the UI hides reads/verifies that don't exist there.
#[derive(Serialize, Clone, Copy)]
struct Capabilities {
    /// True when the keyboard is speaking the Windows-native (Win-switch)
    /// feature-report protocol.
    win_native: bool,
    /// Firmware / battery / profile telemetry reads.
    can_read_device_info: bool,
    /// Keymap / game-mode / macro readback (write-then-verify flows).
    can_read_back: bool,
    /// FN-layer remapping.
    can_fn_layer: bool,
    /// Macro upload.
    can_macros: bool,
    /// Selecting the built-in TFT animation (factory default button).
    can_tft_builtin: bool,
    /// Onboard clock sync (drives the TFT clock screens).
    can_clock_sync: bool,
}

#[tauri::command]
async fn get_capabilities(state: State<'_, Arc<ConnState>>) -> Result<Capabilities, AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            let win = conn.is_win_native();
            Ok(Capabilities {
                win_native: win,
                can_read_device_info: !win,
                can_read_back: !win,
                can_fn_layer: !win,
                can_macros: !win,
                can_tft_builtin: !win,
                can_clock_sync: win,
            })
        })
        .await
}

/// Sync the keyboard's onboard clock to the host's local time. Windows-native
/// only; drives the firmware's built-in TFT clock screens.
#[tauri::command]
async fn sync_clock(state: State<'_, Arc<ConnState>>) -> Result<(), AppError> {
    // The firmware clock only drives the on-screen display, so it should
    // show wall-clock local time: read it via GetLocalTime on Windows
    // (no chrono dependency needed); elsewhere fall back to a UTC breakdown.
    #[cfg(target_os = "windows")]
    let (y, mo, d, h, mi, s) = unsafe {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTimeW {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            millis: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLocalTime(t: *mut SystemTimeW);
        }
        let mut t = SystemTimeW::default();
        GetLocalTime(&mut t);
        (t.year, t.month as u8, t.day as u8, t.hour as u8, t.minute as u8, t.second as u8)
    };
    #[cfg(not(target_os = "windows"))]
    let (y, mo, d, h, mi, s) = {
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let days = secs / 86400;
        let (mut yy, mut rem) = (1970u16, days);
        loop {
            let len = if (yy % 4 == 0 && yy % 100 != 0) || yy % 400 == 0 { 366 } else { 365 };
            if rem < len {
                break;
            }
            rem -= len;
            yy += 1;
        }
        let leap = (yy % 4 == 0 && yy % 100 != 0) || yy % 400 == 0;
        let ml = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let mut mm = 0usize;
        while rem >= ml[mm] {
            rem -= ml[mm];
            mm += 1;
        }
        let tod = secs % 86400;
        (yy, (mm + 1) as u8, (rem + 1) as u8, (tod / 3600) as u8, ((tod % 3600) / 60) as u8, (tod % 60) as u8)
    };

    state
        .with(move |slot| {
            let conn = ensure_open(slot)?;
            conn.set_clock(y, mo, d, h, mi, s)?;
            Ok(())
        })
        .await
}

/// Read-only liveness probe. Crucially does NOT touch the cached HID handle
/// in `ConnState` — enumeration is cheap, and locking the mutex from a polling
/// loop would block view-level operations (lighting set / system reads).
#[tauri::command]
fn probe_device() -> Result<ProbeReport, AppError> {
    // 0xFF68 = Mac-mode control channel; 0xFF13 = Win-mode control channel.
    const CONTROL_USAGE_PAGES: [u16; 2] = [0xFF68, 0xFF13];
    let candidates = ak820_protocol::enumerate()?;
    Ok(
        match candidates
            .iter()
            .find(|d| CONTROL_USAGE_PAGES.contains(&d.usage_page))
        {
            Some(d) => ProbeReport {
                connected: true,
                interface: d.interface,
                product: d.product.clone(),
                firmware_version: None,
            },
            None => ProbeReport {
                connected: false,
                interface: -1,
                product: None,
                firmware_version: None,
            },
        },
    )
}

#[tauri::command]
async fn close_device(state: State<'_, Arc<ConnState>>) -> Result<(), AppError> {
    state
        .with(|slot| {
            slot.take();
            Ok(())
        })
        .await
}

#[derive(Serialize)]
struct LightingModeInfo {
    name: &'static str,
    supports_direction: bool,
    directions: Vec<&'static str>,
}

#[tauri::command]
fn list_lighting_modes() -> Vec<LightingModeInfo> {
    Mode::ALL
        .iter()
        .map(|m| {
            let dirs = m.supported_directions();
            LightingModeInfo {
                name: m.name(),
                supports_direction: !dirs.is_empty(),
                directions: dirs.iter().map(direction_name).collect(),
            }
        })
        .collect()
}

#[tauri::command]
async fn get_device_info(state: State<'_, Arc<ConnState>>) -> Result<DeviceInfoReport, AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            Ok(conn.get_device_info()?)
        })
        .await
}

#[tauri::command]
async fn get_game_mode(state: State<'_, Arc<ConnState>>) -> Result<GameMode, AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            Ok(conn.get_game_mode()?)
        })
        .await
}

#[tauri::command]
async fn set_game_mode(
    state: State<'_, Arc<ConnState>>,
    memory: State<'_, Arc<TftMemory>>,
    mode: GameMode,
) -> Result<(), AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            conn.set_game_mode(&mode)?;
            Ok(())
        })
        .await?;
    restore_tft_quietly(memory.inner().clone()).await;
    Ok(())
}

#[tauri::command]
fn list_sleep_presets() -> Vec<SleepPreset> {
    SLEEP_PRESETS.to_vec()
}

#[tauri::command]
async fn get_keymap(state: State<'_, Arc<ConnState>>) -> Result<Keymap, AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            Ok(conn.get_keymap()?)
        })
        .await
}

#[tauri::command]
async fn get_fn_keymap(state: State<'_, Arc<ConnState>>) -> Result<Keymap, AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            Ok(conn.get_fn_keymap()?)
        })
        .await
}

/// Read the firmware's factory-default base-layer keymap without touching
/// the user's current state. The UI uses this to stage a reset that the
/// user reviews before pressing Save.
#[tauri::command]
async fn get_default_keymap(state: State<'_, Arc<ConnState>>) -> Result<Keymap, AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            Ok(conn.get_default_keymap()?)
        })
        .await
}

#[tauri::command]
async fn get_default_fn_keymap(state: State<'_, Arc<ConnState>>) -> Result<Keymap, AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            Ok(conn.get_default_fn_keymap()?)
        })
        .await
}

#[tauri::command]
async fn set_keymap(
    state: State<'_, Arc<ConnState>>,
    memory: State<'_, Arc<TftMemory>>,
    keymap: Keymap,
) -> Result<(), AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            conn.set_keymap(&keymap)?;
            Ok(())
        })
        .await?;
    restore_tft_quietly(memory.inner().clone()).await;
    Ok(())
}

#[tauri::command]
async fn set_fn_keymap(
    state: State<'_, Arc<ConnState>>,
    memory: State<'_, Arc<TftMemory>>,
    keymap: Keymap,
) -> Result<(), AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            conn.set_fn_keymap(&keymap)?;
            Ok(())
        })
        .await?;
    restore_tft_quietly(memory.inner().clone()).await;
    Ok(())
}

#[tauri::command]
async fn get_macros(state: State<'_, Arc<ConnState>>) -> Result<Vec<Macro>, AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            Ok(conn.get_macros()?)
        })
        .await
}

#[tauri::command]
async fn set_macros(
    state: State<'_, Arc<ConnState>>,
    memory: State<'_, Arc<TftMemory>>,
    macros: Vec<Macro>,
) -> Result<(), AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            conn.set_macros(&macros)?;
            Ok(())
        })
        .await?;
    restore_tft_quietly(memory.inner().clone()).await;
    Ok(())
}

#[tauri::command]
async fn get_custom_led(state: State<'_, Arc<ConnState>>) -> Result<CustomLedMap, AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            Ok(conn.get_custom_led()?)
        })
        .await
}

#[tauri::command]
async fn set_custom_led(
    state: State<'_, Arc<ConnState>>,
    memory: State<'_, Arc<TftMemory>>,
    map: CustomLedMap,
) -> Result<(), AppError> {
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            conn.set_custom_led(&map)?;
            Ok(())
        })
        .await?;
    restore_tft_quietly(memory.inner().clone()).await;
    Ok(())
}

#[derive(Serialize)]
struct MacroLimits {
    slot_count: usize,
    byte_limit: usize,
    max_actions_per_macro: usize,
}

#[tauri::command]
fn macro_limits() -> MacroLimits {
    MacroLimits {
        slot_count: MACRO_SLOT_COUNT,
        byte_limit: MACRO_BYTE_LIMIT,
        max_actions_per_macro: MAX_ACTIONS_PER_MACRO,
    }
}

/// Drop any cached HID handle so the next call has to re-enumerate and re-open
/// the device. The UI exposes this as the manual "Reconnect" action and we
/// also use it internally when the keyboard goes away (unplug, sleep, etc.).
#[tauri::command]
async fn force_reconnect(state: State<'_, Arc<ConnState>>) -> Result<(), AppError> {
    state
        .with(|slot| {
            slot.take();
            Ok(())
        })
        .await
}

#[tauri::command]
async fn apply_lighting(
    state: State<'_, Arc<ConnState>>,
    memory: State<'_, Arc<TftMemory>>,
    config: LightingConfig,
) -> Result<(), AppError> {
    // Stale-handle retry is now handled generically by `ConnState::with`.
    state
        .with(|slot| {
            let conn = ensure_open(slot)?;
            conn.set_lighting(&config)?;
            Ok(())
        })
        .await?;
    // SET_LED_EFFECT is observed (and confirmed against the AJAZZ web
    // driver) to reset the TFT to its factory animation. Re-apply what
    // the user last asked the TFT to show.
    restore_tft_quietly(memory.inner().clone()).await;
    Ok(())
}

/// Re-apply the last user-requested TFT content if any. Free no-op when
/// the memory is empty (which is the common case for users who never
/// touch the TFT). Errors are downgraded to a warn-level log because
/// the caller's primary command already succeeded — surfacing a TFT
/// restore failure as a hard error would mis-attribute the blame.
async fn restore_tft_quietly(memory: Arc<TftMemory>) {
    if let Err(e) = memory.restore_after_side_effect().await {
        tracing::warn!("TFT restore after side-effecting command failed: {e:?}");
    }
}

fn direction_name(d: &Direction) -> &'static str {
    match d {
        Direction::Left => "left",
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::Right => "right",
    }
}

/* ------------------------------------------------- TFT presets (Phase 5c) --
 *
 * Two commands the TFT view uses:
 *   list_tft_presets    - returns the static catalogue (id, name, desc,
 *                         frame count, total ms). No device touched.
 *   apply_tft_preset    - builds the named animation, opens the 0xFF67 HID
 *                         interface, and uploads via the chunked-write path.
 *                         Drops the dedicated TFT handle on return — TFT
 *                         transfers are one-shot, no need to cache.
 *
 * The dedicated TFT interface is *not* the same handle as the `ConnState`
 * control connection (0xFF68). Both can be open concurrently. We open +
 * close per upload because TFT writes are infrequent compared to lighting
 * / keymap interactions.
 */

#[tauri::command]
fn list_tft_presets() -> Vec<TftPresetInfo> {
    tft_presets::catalogue()
}

/// Restore the TFT to its firmware-default animation. The web driver
/// surfaces this as a single button. Implementation-wise: ask the
/// device to show built-in animation index 0 — that's the boot-time
/// default on every AK820 Pro firmware we've seen.
///
/// Also clears the TFT memory — the user has explicitly asked for the
/// default, so we don't want a later Lighting change to drag whatever
/// they had before back onto the panel.
#[tauri::command]
async fn tft_factory_default(memory: State<'_, Arc<TftMemory>>) -> Result<(), AppError> {
    tokio::task::spawn_blocking(|| -> Result<(), AppError> {
        let tft = Connection::open_tft().map_err(AppError::from)?;
        tft.set_tft_built_in_index(0).map_err(AppError::from)?;
        Ok(())
    })
    .await
    .map_err(|e| AppError::Protocol(format!("join factory default: {e}")))??;
    memory.forget().await;
    Ok(())
}

/// Upload a user-supplied image (PNG, JPEG, or GIF) to the TFT.
/// `fit` is one of `"fill"` / `"contain"` / `"stretch"`. Reads the file
/// off-thread, decodes + resizes + quantises off-thread, and uploads
/// off-thread — three separate `spawn_blocking` because each stage is
/// synchronous and we don't want to park a tokio worker on disk I/O
/// or 128 × 128 RGB565 quantisation for a multi-frame GIF.
#[tauri::command]
async fn apply_tft_image(
    memory: State<'_, Arc<TftMemory>>,
    path: String,
    fit: String,
) -> Result<(), AppError> {
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(&path))
        .await
        .map_err(|e| AppError::Protocol(format!("join read: {e}")))?
        .map_err(|e| AppError::Protocol(format!("read image: {e}")))?;

    let fit_mode = FitMode::parse_lenient(&fit);
    // Keep a copy for the memory layer — animation_from_bytes consumes
    // the slice but we want to re-decode after side-effecting commands
    // without going back to disk.
    let bytes_for_memory = bytes.clone();
    let anim =
        tokio::task::spawn_blocking(move || tft_image::animation_from_bytes(&bytes, fit_mode))
            .await
            .map_err(|e| AppError::Protocol(format!("join decode: {e}")))?
            .map_err(AppError::from)?;

    tokio::task::spawn_blocking(move || -> Result<(), AppError> {
        let tft = Connection::open_tft().map_err(AppError::from)?;
        tft.upload_tft_animation(&anim).map_err(AppError::from)?;
        Ok(())
    })
    .await
    .map_err(|e| AppError::Protocol(format!("join upload: {e}")))??;
    memory.remember_image(bytes_for_memory, fit_mode).await;
    Ok(())
}

#[tauri::command]
async fn apply_tft_preset(
    memory: State<'_, Arc<TftMemory>>,
    id: String,
) -> Result<(), AppError> {
    // Build the animation off-thread — pixel generation for the busier
    // presets (scanline, checkerboard) does a ~half-megabyte of allocation
    // and we don't want to block the tokio worker on that.
    let id_for_build = id.clone();
    let anim = tokio::task::spawn_blocking(move || tft_presets::build(&id_for_build))
        .await
        .map_err(|e| AppError::Protocol(format!("join build: {e}")))?
        .ok_or_else(|| AppError::Protocol(format!("unknown TFT preset id: {id}")))?;

    // Open the TFT HID interface, upload, drop. spawn_blocking again
    // because hidapi I/O is synchronous and the chunked transfer can take
    // tens of milliseconds for animated presets.
    tokio::task::spawn_blocking(move || -> Result<(), AppError> {
        let tft = Connection::open_tft().map_err(AppError::from)?;
        tft.upload_tft_animation(&anim).map_err(AppError::from)?;
        Ok(())
    })
    .await
    .map_err(|e| AppError::Protocol(format!("join upload: {e}")))??;
    memory.remember_preset(id).await;
    Ok(())
}

/// Explicit user-facing "forget what TFT content was last applied".
/// Use this when the user doesn't want a stale preset re-uploaded after
/// a side-effecting lighting or keymap change.
#[tauri::command]
async fn tft_forget_memory(memory: State<'_, Arc<TftMemory>>) -> Result<(), AppError> {
    memory.forget().await;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    tauri::Builder::default()
        .manage(Arc::new(ConnState::default()))
        .manage(Arc::new(TftMemory::default()))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            list_devices,
            get_capabilities,
            sync_clock,
            probe_device,
            close_device,
            list_lighting_modes,
            apply_lighting,
            get_device_info,
            get_game_mode,
            set_game_mode,
            list_sleep_presets,
            force_reconnect,
            get_keymap,
            get_fn_keymap,
            get_default_keymap,
            get_default_fn_keymap,
            set_keymap,
            set_fn_keymap,
            get_macros,
            set_macros,
            macro_limits,
            get_custom_led,
            set_custom_led,
            list_tft_presets,
            apply_tft_preset,
            apply_tft_image,
            tft_factory_default,
            tft_forget_memory,
        ])
        .setup(|app| {
            use tauri::menu::{AboutMetadataBuilder, Menu, MenuItem, PredefinedMenuItem, SubmenuBuilder};

            // About-dialog payload: version, copyright, "by wsclx" attribution,
            // and a homepage link so users discover the GitHub repo.
            let about_meta = AboutMetadataBuilder::new()
                .name(Some("AK820 Pro Modder"))
                .version(Some(env!("CARGO_PKG_VERSION")))
                .copyright(Some("Copyright (c) 2026 wsclx · MIT licensed"))
                .authors(Some(vec!["wsclx".to_string()]))
                .website(Some("https://github.com/wsclx/ak820pro-modder"))
                .website_label(Some("github.com/wsclx/ak820pro-modder"))
                .comments(Some(
                    "Open-source Windows control software for the Epomaker / Ajazz AK820 Pro mechanical keyboard.",
                ))
                .build();

            // Native menu bar — Windows-friendly layout with standard
            // Edit / View / Window shortcuts (Ctrl+R reload, etc.).
            let app_menu = SubmenuBuilder::new(app, "AK820 Pro Modder")
                .item(&PredefinedMenuItem::about(app, Some("About AK820 Pro Modder"), Some(about_meta))?)
                .separator()
                .item(&PredefinedMenuItem::quit(app, None)?)
                .build()?;

            let edit_menu = SubmenuBuilder::new(app, "Edit")
                .item(&PredefinedMenuItem::undo(app, None)?)
                .item(&PredefinedMenuItem::redo(app, None)?)
                .separator()
                .item(&PredefinedMenuItem::cut(app, None)?)
                .item(&PredefinedMenuItem::copy(app, None)?)
                .item(&PredefinedMenuItem::paste(app, None)?)
                .item(&PredefinedMenuItem::select_all(app, None)?)
                .build()?;

            let view_menu = SubmenuBuilder::new(app, "View")
                .item(&MenuItem::with_id(
                    app, "reload", "Reload", true, Some("CmdOrCtrl+R"),
                )?)
                .separator()
                .item(&MenuItem::with_id(
                    app, "toggle_devtools", "Toggle DevTools", true, Some("CmdOrCtrl+Alt+I"),
                )?)
                .build()?;

            let window_menu = SubmenuBuilder::new(app, "Window")
                .item(&PredefinedMenuItem::minimize(app, None)?)
                .item(&PredefinedMenuItem::maximize(app, None)?)
                .build()?;

            let menu = Menu::with_items(app, &[&app_menu, &edit_menu, &view_menu, &window_menu])?;
            app.set_menu(menu)?;

            app.on_menu_event(|app, event| match event.id().as_ref() {
                "reload" => {
                    if let Some(win) = app.get_webview_window("main") {
                        let _ = win.eval("location.reload()");
                    }
                }
                "toggle_devtools" => {
                    if let Some(win) = app.get_webview_window("main") {
                        if win.is_devtools_open() {
                            win.close_devtools();
                        } else {
                            win.open_devtools();
                        }
                    }
                }
                _ => {}
            });

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running AK820 Pro app");
}
