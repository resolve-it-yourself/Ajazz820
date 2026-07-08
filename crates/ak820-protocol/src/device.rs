use hidapi::{HidApi, HidDevice};
use serde::{Deserialize, Serialize};
use tracing::{debug, info, trace};

use crate::commands::keymap::{Keymap, KEYMAP_BYTES};
use crate::commands::lighting::{self, LightingConfig, Mode};
use crate::commands::macros::{
    self as macro_cmds, IndexEntry, Macro, MACRO_DATA_ADDR, MACRO_INDEX_BYTES,
};
use crate::commands::per_key_rgb::{CustomLedMap, CUSTOM_LED_BYTES};
use crate::commands::system::{DeviceInfoReport, GameMode};
use crate::commands::tft::{build_tft_header, TftAnimation};
use crate::protocol::{
    build_frame, cmd, HEADER_LEN, MAGIC_INCOMING, PACKET_LEN, PAYLOAD_PER_PACKET, REPORT_ID,
};
use crate::{error::*, CONTROL_INTERFACE, PRODUCT_IDS, VENDOR_ID};

#[cfg(target_os = "windows")]
use crate::win::{self, WinTransport};
#[cfg(target_os = "windows")]
use std::sync::Mutex;

/// Default response timeout (ms) for non-streaming GET/SET commands.
const DEFAULT_TIMEOUT_MS: i32 = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub vid: u16,
    pub pid: u16,
    pub interface: i32,
    pub usage_page: u16,
    pub usage: u16,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    pub path: String,
}

/// Summary of one HID interface's report-descriptor properties.
///
/// We use this to find the right interface for chunked TFT uploads: the
/// `SET_TFT_USER_ANIMATION` path needs an output-report payload of ~4096
/// bytes, which is wildly different from the 64-byte control interface.
/// Opening the wrong interface and writing big chunks ends with cryptic
/// "frame too long" / IOHIDDevice errors on macOS.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterfaceProbe {
    /// Per-interface DeviceInfo (path, usage_page, product, …).
    pub info: DeviceInfo,
    /// Largest output-report size observed in the descriptor, in bytes
    /// (excluding the report-ID prefix). `None` means we couldn't open the
    /// device or the descriptor was empty.
    pub max_output_report_bytes: Option<usize>,
    /// Raw report descriptor bytes for the curious / for future RE.
    pub raw_descriptor_hex: Option<String>,
}

/// Open every AK820 candidate, read its report descriptor, and return a
/// summary used by RE / interface-selection logic.
///
/// **Caveat**: this acquires an exclusive HID handle for each interface in
/// turn. Don't call it while the Tauri shell already holds a connection.
pub fn probe_interfaces() -> Result<Vec<InterfaceProbe>> {
    let api = HidApi::new()?;
    let infos = enumerate()?;
    let mut out = Vec::with_capacity(infos.len());
    for info in infos {
        let opened = api.open_path(&std::ffi::CString::new(info.path.clone()).unwrap());
        let mut probe = InterfaceProbe {
            info: info.clone(),
            max_output_report_bytes: None,
            raw_descriptor_hex: None,
        };
        if let Ok(dev) = opened {
            let mut buf = vec![0u8; 4096];
            if let Ok(n) = dev.get_report_descriptor(&mut buf) {
                let desc = &buf[..n];
                probe.raw_descriptor_hex = Some(hex::encode(desc));
                probe.max_output_report_bytes = parse_max_output_report_size(desc);
            }
        }
        out.push(probe);
    }
    Ok(out)
}

/// Minimal HID-descriptor walker: returns the largest payload size (in bytes)
/// of any report of the given Main-item kind in the descriptor.
///
/// `main_tag` is `0x80` for Input or `0x90` for Output.
fn parse_max_report_size(desc: &[u8], main_tag: u8) -> Option<usize> {
    let mut i = 0;
    let mut report_size_bits: u32 = 0;
    let mut report_count: u32 = 0;
    let mut max_bytes: usize = 0;
    while i < desc.len() {
        let head = desc[i];
        let size_code = head & 0x03;
        let size = match size_code {
            0 => 0,
            1 => 1,
            2 => 2,
            3 => 4,
            _ => 0,
        };
        let tag = head & 0xFC;
        if i + 1 + size > desc.len() {
            break;
        }
        let data: u32 = match size {
            0 => 0,
            1 => desc[i + 1] as u32,
            2 => (desc[i + 1] as u32) | ((desc[i + 2] as u32) << 8),
            4 => {
                (desc[i + 1] as u32)
                    | ((desc[i + 2] as u32) << 8)
                    | ((desc[i + 3] as u32) << 16)
                    | ((desc[i + 4] as u32) << 24)
            }
            _ => 0,
        };
        match tag {
            0x74 => report_size_bits = data,
            0x94 => report_count = data,
            tag if tag == main_tag => {
                let bits = report_size_bits.saturating_mul(report_count);
                let bytes = bits.div_ceil(8) as usize;
                if bytes > max_bytes {
                    max_bytes = bytes;
                }
            }
            _ => {}
        }
        i += 1 + size;
    }
    if max_bytes == 0 {
        None
    } else {
        Some(max_bytes)
    }
}

pub(crate) fn parse_max_output_report_size(desc: &[u8]) -> Option<usize> {
    parse_max_report_size(desc, 0x90)
}

pub fn enumerate() -> Result<Vec<DeviceInfo>> {
    let api = HidApi::new()?;
    let mut found = Vec::new();
    for d in api.device_list() {
        if d.vendor_id() != VENDOR_ID || !PRODUCT_IDS.contains(&d.product_id()) {
            continue;
        }
        let info = DeviceInfo {
            vid: d.vendor_id(),
            pid: d.product_id(),
            interface: d.interface_number(),
            usage_page: d.usage_page(),
            usage: d.usage(),
            manufacturer: d.manufacturer_string().map(str::to_owned),
            product: d.product_string().map(str::to_owned),
            serial: d.serial_number().map(str::to_owned),
            path: d.path().to_string_lossy().into_owned(),
        };
        debug!(?info, "candidate HID device");
        found.push(info);
    }
    info!(count = found.len(), "enumerated AK820 candidates");
    Ok(found)
}

/// Transport backend. macOS (and Mac-switch keyboards on any OS) speak the
/// online-driver `0xAA` frame protocol over output reports; Win-switch
/// keyboards on Windows speak the native `0x04`-prefix feature-report
/// protocol (see `crate::win`).
enum Backend {
    Frames {
        device: HidDevice,
        /// Total HID output-report buffer size **including** the report-ID byte.
        io_report_len: usize,
    },
    #[cfg(target_os = "windows")]
    Win(Mutex<WinTransport>),
}

pub struct Connection {
    backend: Backend,
    info: DeviceInfo,
}

fn open_device_at(path: &str) -> Result<(HidDevice, usize)> {
    let api = HidApi::new()?;
    let device = api.open_path(&std::ffi::CString::new(path).unwrap())?;
    device.set_blocking_mode(true)?;
    let mut desc_buf = vec![0u8; 4096];
    let out_payload = device
        .get_report_descriptor(&mut desc_buf)
        .ok()
        .and_then(|n| parse_max_output_report_size(&desc_buf[..n]));
    let io_report_len = (out_payload.unwrap_or(PACKET_LEN) + 1).max(PACKET_LEN + 1);
    Ok((device, io_report_len))
}

impl Connection {
    /// Open the AK820 control endpoint. Selection precedence:
    ///   1. `AK820_IFACE=N` → first device with `interface_number == N`
    ///   2. `AK820_USAGE_PAGE=0xFFXX` → first device with that usage page
    ///   3. Windows: the Win-mode native channel (`0xFF13`) if present
    ///   4. the online-driver usage-page preference list (`0xFF68`, …)
    pub fn open_control() -> Result<Self> {
        let candidates = enumerate()?;

        let by_iface_env = std::env::var("AK820_IFACE")
            .ok()
            .and_then(|v| v.parse::<i32>().ok());
        let by_usage_env = std::env::var("AK820_USAGE_PAGE")
            .ok()
            .and_then(|v| u16::from_str_radix(v.trim_start_matches("0x"), 16).ok());

        // Windows + Win-switch keyboard: the native feature-report protocol.
        // (If the user forces an interface/usage page via env we honour that
        // and speak the frame protocol instead — RE/debug escape hatch.)
        #[cfg(target_os = "windows")]
        if by_iface_env.is_none() && by_usage_env.is_none() {
            if let Some(ctrl) = candidates
                .iter()
                .find(|d| d.usage_page == win::WIN_CONTROL_USAGE_PAGE)
            {
                let transport = WinTransport::open()?;
                return Ok(Self {
                    backend: Backend::Win(Mutex::new(transport)),
                    info: ctrl.clone(),
                });
            }
        }

        // The official AJAZZ online driver filters collections by usage page —
        // `q(x)` in the source accepts [0xFF68, 0xFF80, 0xFF60, 0xFF00, 0xFF01, 0xFF1B].
        // On the AK820 Pro that's interface 2 (0xFF68), not interface 3 (0xFF67).
        const PREFERRED_USAGE_PAGES: &[u16] = &[0xFF68, 0xFF80, 0xFF60, 0xFF00, 0xFF01, 0xFF1B];

        let pick = if let Some(want) = by_iface_env {
            candidates.iter().find(|d| d.interface == want).cloned()
        } else if let Some(want) = by_usage_env {
            candidates.iter().find(|d| d.usage_page == want).cloned()
        } else {
            PREFERRED_USAGE_PAGES
                .iter()
                .find_map(|page| candidates.iter().find(|d| d.usage_page == *page))
                .or_else(|| candidates.iter().find(|d| d.interface == CONTROL_INTERFACE))
                .cloned()
        };

        let control = pick.ok_or(Error::DeviceNotFound {
            vid: VENDOR_ID,
            interface: CONTROL_INTERFACE,
        })?;

        let (device, io_report_len) = open_device_at(&control.path)?;
        info!(
            path = %control.path,
            interface = control.interface,
            usage_page = format!("0x{:04x}", control.usage_page),
            io_report_len,
            "opened control interface (frame protocol)"
        );

        Ok(Self {
            backend: Backend::Frames {
                device,
                io_report_len,
            },
            info: control,
        })
    }

    pub fn info(&self) -> &DeviceInfo {
        &self.info
    }

    /// True when this connection speaks the Windows-native (Win-switch)
    /// protocol, which has no device-info / keymap / macro **read** support.
    pub fn is_win_native(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            matches!(self.backend, Backend::Win(_))
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    #[cfg(target_os = "windows")]
    fn win(&self) -> Result<std::sync::MutexGuard<'_, WinTransport>> {
        match &self.backend {
            Backend::Win(t) => Ok(t.lock().expect("win transport lock poisoned")),
            _ => Err(Error::NotImplemented(
                "not a Win-native connection — use the frame-protocol path",
            )),
        }
    }

    fn frames_device(&self) -> Result<(&HidDevice, usize)> {
        match &self.backend {
            Backend::Frames {
                device,
                io_report_len,
            } => Ok((device, *io_report_len)),
            #[cfg(target_os = "windows")]
            Backend::Win(_) => Err(Error::NotImplemented(
                "frame-protocol op called on a Win-native connection",
            )),
        }
    }

    pub fn probe(&self) -> Result<ProbeReport> {
        Ok(ProbeReport {
            connected: true,
            interface: self.info.interface,
            product: self.info.product.clone(),
            firmware_version: None,
        })
    }

    /// Send one output report on this interface (frame protocol).
    fn write_output_report(&self, frame: &[u8; PACKET_LEN]) -> Result<()> {
        let (device, _) = self.frames_device()?;
        let mut buf = [0u8; PACKET_LEN + 1];
        buf[0] = REPORT_ID;
        buf[1..].copy_from_slice(frame);
        trace!(report_id = REPORT_ID, hex = %hex::encode(&buf[1..16]), "TX");
        device.write(&buf)?;
        Ok(())
    }

    /// Read one input report until either it matches `expected_cmd` or the
    /// timeout elapses. Returns the payload (bytes 8…end of one frame).
    fn read_response(&self, expected_cmd: u8, timeout_ms: i32) -> Result<Vec<u8>> {
        let (device, _) = self.frames_device()?;
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64);
        // On Windows, `read_timeout` wants a buffer of at least the input-
        // report length **plus** the report-ID byte the OS prepends.
        let mut buf = [0u8; PACKET_LEN + 1];
        loop {
            let remaining_ms = deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_millis()
                .min(i32::MAX as u128) as i32;
            if remaining_ms == 0 {
                return Err(Error::UnexpectedResponse(format!(
                    "timeout waiting for cmd 0x{:02x}",
                    expected_cmd,
                )));
            }
            let n = device.read_timeout(&mut buf, remaining_ms)?;
            if n == 0 {
                continue;
            }
            // Unnumbered input reports arrive with a 0x00 report-ID prefix on
            // Windows; macOS delivers the bare frame.
            let frame: &[u8] = if buf[0] == MAGIC_INCOMING {
                &buf[..n]
            } else if n > 1 && buf[0] == 0x00 {
                &buf[1..n]
            } else {
                trace!(magic = buf[0], "ignoring non-response packet");
                continue;
            };
            if frame.first() != Some(&MAGIC_INCOMING) {
                trace!(
                    magic = frame.first().copied().unwrap_or(0),
                    "ignoring non-response packet"
                );
                continue;
            }
            if frame.get(1) != Some(&expected_cmd) {
                trace!(
                    cmd = frame.get(1).copied().unwrap_or(0),
                    "ignoring response for different cmd"
                );
                continue;
            }
            return Ok(frame[HEADER_LEN..frame.len().min(PACKET_LEN)].to_vec());
        }
    }

    /// Run a single-chunk GET transaction: send request header, await response,
    /// return up to `content_size` payload bytes from the first response packet.
    fn get(&self, cmd_byte: u8, content_size: usize) -> Result<Vec<u8>> {
        if content_size > PAYLOAD_PER_PACKET {
            return Err(Error::NotImplemented("multi-chunk GET not yet supported"));
        }
        let frame = build_frame(cmd_byte, content_size as u8, 0, &[], true);
        trace!(cmd = cmd_byte, content_size, "GET");
        self.write_output_report(&frame)?;
        let payload = self.read_response(cmd_byte, DEFAULT_TIMEOUT_MS)?;
        Ok(payload.into_iter().take(content_size).collect())
    }

    /// Run a single-chunk SET transaction.
    fn set(&self, cmd_byte: u8, payload: &[u8]) -> Result<()> {
        if payload.len() > PAYLOAD_PER_PACKET {
            return Err(Error::NotImplemented("multi-chunk SET not yet supported"));
        }
        let frame = build_frame(cmd_byte, payload.len() as u8, 0, payload, true);
        trace!(cmd = cmd_byte, len = payload.len(), "SET");
        self.write_output_report(&frame)?;
        // Set commands echo a response — drain it so it doesn't pollute the
        // next read. Ignore errors: some firmwares don't respond to SET ops.
        let _ = self.read_response(cmd_byte, DEFAULT_TIMEOUT_MS);
        Ok(())
    }

    /// Multi-chunk GET transaction. Sends one request per chunk and concatenates
    /// the responses. Mirrors the official driver's `C()` loop for content sizes
    /// that exceed a single packet's 56-byte payload (e.g. keymap reads at 512 B).
    fn get_many(&self, cmd_byte: u8, content_size: usize) -> Result<Vec<u8>> {
        self.get_many_at(cmd_byte, 0, content_size)
    }

    /// Multi-chunk SET transaction. Slices the payload into ≤56-byte chunks
    /// and sends one request per chunk; the firmware acks each.
    fn set_many(&self, cmd_byte: u8, payload: &[u8]) -> Result<()> {
        self.set_many_at(cmd_byte, 0, payload, true)
    }

    /// Multi-chunk GET starting at an arbitrary base address.
    ///
    /// Matches the official driver's `C()` semantics: addr per chunk is
    /// `addr_base + i * PAYLOAD_PER_PACKET`.
    fn get_many_at(&self, cmd_byte: u8, addr_base: u16, content_size: usize) -> Result<Vec<u8>> {
        let chunk = PAYLOAD_PER_PACKET;
        let num_chunks = content_size.div_ceil(chunk).max(1);
        let mut out = Vec::with_capacity(content_size);
        for i in 0..num_chunks {
            let addr = addr_base.wrapping_add((i * chunk) as u16);
            let remaining = content_size - i * chunk;
            let this_size = remaining.min(chunk);
            let is_last = i == num_chunks - 1;
            let frame = build_frame(cmd_byte, this_size as u8, addr, &[], is_last);
            trace!(cmd = cmd_byte, chunk = i, addr, this_size, "GET chunk");
            self.write_output_report(&frame)?;
            let payload = self.read_response(cmd_byte, DEFAULT_TIMEOUT_MS)?;
            let take = payload.len().min(this_size);
            out.extend_from_slice(&payload[..take]);
        }
        out.truncate(content_size);
        Ok(out)
    }

    /// Multi-chunk SET starting at an arbitrary base address with explicit
    /// commit semantics.
    ///
    /// - `addr_base`: bytes 3..4 of each frame increment from this base.
    /// - `commit_on_last`: if `true`, the final chunk sets the last-packet
    ///   flag (byte 6 = 1), telling the firmware to commit the transaction.
    ///   If `false`, *every* chunk has the flag cleared (used for two-phase
    ///   writes like `SET_MACRO` where the index page is written first with
    ///   `commit=false` and the data area follows with `commit=true`).
    fn set_many_at(
        &self,
        cmd_byte: u8,
        addr_base: u16,
        payload: &[u8],
        commit_on_last: bool,
    ) -> Result<()> {
        let chunk = PAYLOAD_PER_PACKET;
        let num_chunks = payload.len().div_ceil(chunk).max(1);
        for i in 0..num_chunks {
            let addr = addr_base.wrapping_add((i * chunk) as u16);
            let start = i * chunk;
            let this_size = (payload.len() - start).min(chunk);
            let is_final_chunk = i == num_chunks - 1;
            let last_flag = commit_on_last && is_final_chunk;
            let frame = build_frame(
                cmd_byte,
                this_size as u8,
                addr,
                &payload[start..start + this_size],
                last_flag,
            );
            trace!(
                cmd = cmd_byte,
                chunk = i,
                addr,
                this_size,
                last_flag,
                "SET chunk"
            );
            self.write_output_report(&frame)?;
            let _ = self.read_response(cmd_byte, DEFAULT_TIMEOUT_MS);
        }
        Ok(())
    }

    /// Read the full 128-slot keymap (one chunked GET_KEY transaction).
    ///
    /// Win-native: the protocol has no keymap read — returns the all-default
    /// map so the UI starts from a clean slate, mirroring how the official
    /// Windows tool works purely from local state.
    pub fn get_keymap(&self) -> Result<Keymap> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            return Ok(Keymap::decode(&[]));
        }
        let payload = self.get_many(cmd::GET_KEY, KEYMAP_BYTES)?;
        Ok(Keymap::decode(&payload))
    }

    /// Read the FN-layer keymap (same shape as the base layer).
    pub fn get_fn_keymap(&self) -> Result<Keymap> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            return Ok(Keymap::decode(&[]));
        }
        let payload = self.get_many(cmd::GET_FN_KEY, KEYMAP_BYTES)?;
        Ok(Keymap::decode(&payload))
    }

    /// Read the firmware's **factory-default** base keymap — what the user
    /// would get after a full reset, without actually issuing the reset.
    pub fn get_default_keymap(&self) -> Result<Keymap> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            return Ok(Keymap::decode(&[]));
        }
        let payload = self.get_many(cmd::GET_DEFAULT_KEY_MATRIX, KEYMAP_BYTES)?;
        Ok(Keymap::decode(&payload))
    }

    /// Read the firmware's factory-default Fn-layer keymap.
    pub fn get_default_fn_keymap(&self) -> Result<Keymap> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            return Ok(Keymap::decode(&[]));
        }
        let payload = self.get_many(cmd::GET_DEFAULT_FN_KEY_MATRIX, KEYMAP_BYTES)?;
        Ok(Keymap::decode(&payload))
    }

    /// Write the full keymap (base layer).
    pub fn set_keymap(&self, km: &Keymap) -> Result<()> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            let table = win::keymap_table(km);
            info!(
                bytes = table.len(),
                "Win-mode keymap write (cmd 0x19 + 0x15)"
            );
            return self.win()?.write_keymap(&table);
        }
        let payload = km.encode();
        info!(bytes = payload.len(), "SET_KEY");
        self.set_many(cmd::SET_KEY, &payload)
    }

    /// Write the FN-layer keymap.
    ///
    /// Win-native: the FN-layer wire format hasn't been captured yet.
    pub fn set_fn_keymap(&self, km: &Keymap) -> Result<()> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            // Writing the base-layer table with a guessed selector could
            // corrupt the base keymap — refuse until it's captured.
            return Err(Error::NotImplemented(
                "FN-layer remapping on the Windows-native protocol is still being reverse-engineered",
            ));
        }
        let payload = km.encode();
        info!(bytes = payload.len(), "SET_FN_KEY");
        self.set_many(cmd::SET_FN_KEY, &payload)
    }

    /// Apply a complete lighting configuration.
    pub fn set_lighting(&self, cfg: &LightingConfig) -> Result<()> {
        let (r, g, b) = cfg.rgb();
        info!(
            mode = cfg.mode.name(),
            r, g, b,
            color_mode = cfg.color_mode,
            brightness = cfg.brightness,
            speed = cfg.speed,
            direction = ?cfg.direction,
            "SET_LED_EFFECT"
        );
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            // `Mode::Custom` maps to the Win user-light mode byte 0x14 inside
            // `led_mode_packet` — the per-key table (cmd 0x20) renders then.
            let pkt = win::led_mode_packet(cfg);
            return self.win()?.write_txn(win::CMD_LED_MODE, 0, &pkt);
        }
        let _ = Mode::Custom; // keep the import warm on non-windows builds
        let payload = lighting::led_effect_payload(cfg);
        self.set(cmd::SET_LED_EFFECT, &payload)
    }

    /// Read every defined macro from the device.
    ///
    /// Win-native: no macro read — returns an empty list (official tool
    /// behaviour: macros live in local state).
    pub fn get_macros(&self) -> Result<Vec<Macro>> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            return Ok(Vec::new());
        }
        let index = self.get_many_at(cmd::GET_MACRO, 0, MACRO_INDEX_BYTES)?;
        let entries = macro_cmds::parse_index(&index);
        info!(slots_used = entries.len(), "GET_MACRO index");

        let mut macros = Vec::with_capacity(entries.len());
        for IndexEntry { macro_id, addr } in entries {
            let header = self.get_many_at(cmd::GET_MACRO, addr as u16, 4)?;
            if header.len() < 4 {
                continue;
            }
            let action_count = macro_cmds::parse_block_header(&header);
            let actions = if action_count > 0 {
                let bytes = self.get_many_at(
                    cmd::GET_MACRO,
                    addr.wrapping_add(4) as u16,
                    action_count * 4,
                )?;
                macro_cmds::parse_actions(&bytes, action_count)
            } else {
                Vec::new()
            };
            macros.push(Macro {
                macro_id,
                name: None,
                actions,
            });
        }
        Ok(macros)
    }

    /// Write a complete macro list to the device.
    ///
    /// Win-native: the macro-bank wire format (cmd 0x19 + 0x15) is only
    /// partially decoded — not implemented yet.
    pub fn set_macros(&self, macros: &[Macro]) -> Result<()> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            return Err(Error::NotImplemented(
                "macro upload on the Windows-native protocol is still being reverse-engineered",
            ));
        }
        let (index, data) = macro_cmds::encode_macros(macros)?;
        info!(
            slots = macros.iter().filter(|m| !m.actions.is_empty()).count(),
            data_bytes = data.len(),
            "SET_MACRO"
        );

        // Phase 1: write index (no commit yet).
        self.set_many_at(cmd::SET_MACRO, 0, &index, false)?;

        // Phase 2: write data area (commits the transaction).
        if !data.is_empty() {
            self.set_many_at(cmd::SET_MACRO, MACRO_DATA_ADDR, &data, true)?;
        }
        Ok(())
    }

    /// Switch which TFT animation the display plays back (frame protocol,
    /// cmd 81). Win-native has no direct equivalent decoded yet.
    pub fn set_tft_built_in_index(&self, index: u8) -> Result<()> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            return Err(Error::NotImplemented(
                "built-in TFT slot selection on the Windows-native protocol is still being reverse-engineered",
            ));
        }
        info!(index, "SET_TFT_BUILT_IN_INDEX");
        self.set(cmd::SET_TFT_BUILT_IN_INDEX, &[index])
    }

    /// Open the **TFT upload** interface.
    ///
    /// - macOS: a dedicated `0xFF67` collection with 4 KB output reports.
    /// - Windows (Win-switch): TFT upload runs through the same Win-native
    ///   transport as everything else (`0x72` transaction + bulk chunks on
    ///   `0xFF68`), so this just opens a regular control connection.
    pub fn open_tft() -> Result<Self> {
        #[cfg(target_os = "windows")]
        {
            let candidates = enumerate()?;
            if candidates
                .iter()
                .any(|d| d.usage_page == win::WIN_CONTROL_USAGE_PAGE)
            {
                return Self::open_control();
            }
        }

        let candidates = enumerate()?;
        let want_usage_page = std::env::var("AK820_TFT_USAGE_PAGE")
            .ok()
            .and_then(|v| u16::from_str_radix(v.trim_start_matches("0x"), 16).ok())
            .unwrap_or(0xFF67);
        let pick = candidates
            .iter()
            .find(|d| d.usage_page == want_usage_page)
            .cloned()
            .ok_or(Error::DeviceNotFound {
                vid: VENDOR_ID,
                interface: -1,
            })?;
        let (device, io_report_len) = open_device_at(&pick.path)?;
        info!(
            path = %pick.path,
            interface = pick.interface,
            usage_page = format!("0x{:04x}", pick.usage_page),
            io_report_len,
            "opened TFT upload interface"
        );
        Ok(Self {
            backend: Backend::Frames {
                device,
                io_report_len,
            },
            info: pick,
        })
    }

    /// Upload a TFT animation.
    ///
    /// - Frame protocol (macOS): chunked `SET_TFT_USER_ANIMATION` (cmd 80)
    ///   with the bespoke 8-byte chunk header on the 4 KB interface.
    /// - Win-native: `0x72` transaction with the raw 256-B-header + RGB565
    ///   stream pushed as 4096-byte output reports on `0xFF68`.
    pub fn upload_tft_animation(&self, anim: &TftAnimation) -> Result<()> {
        let payload = anim.encode()?;

        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            // arg 0x02 = image/animation upload (0x03 selects built-in screens).
            return self.win()?.upload_bulk(0x02, &payload);
        }

        let (device, io_report_len) = self.frames_device()?;
        if io_report_len < 1024 {
            return Err(Error::UnexpectedResponse(format!(
                "upload_tft_animation needs a ≥1 KB HID report; this interface only has {} B",
                io_report_len
            )));
        }

        const TFT_HEADER_LEN: usize = 8;
        let hid_payload = io_report_len.saturating_sub(1);
        let tft_payload_len = hid_payload.saturating_sub(TFT_HEADER_LEN);

        let total_chunks = payload.len().div_ceil(tft_payload_len).max(1);
        if total_chunks > u16::MAX as usize {
            return Err(Error::OutOfRange {
                field: "tft chunk count",
                value: total_chunks as i64,
                max: u16::MAX as i64,
            });
        }

        info!(
            bytes = payload.len(),
            chunks = total_chunks,
            "SET_TFT_USER_ANIMATION upload"
        );

        // Pre-allocated per-chunk buffer: report-id byte + HID payload.
        let mut report = vec![0u8; io_report_len];
        for i in 0..total_chunks {
            let start = i * tft_payload_len;
            let end = (start + tft_payload_len).min(payload.len());
            let header =
                build_tft_header(cmd::SET_TFT_USER_ANIMATION, i as u16, total_chunks as u16);

            for b in &mut report[1..] {
                *b = 0;
            }
            report[0] = REPORT_ID;
            report[1..1 + TFT_HEADER_LEN].copy_from_slice(&header);
            let dst = &mut report[1 + TFT_HEADER_LEN..1 + TFT_HEADER_LEN + (end - start)];
            dst.copy_from_slice(&payload[start..end]);

            trace!(chunk = i, total = total_chunks, "TFT TX");
            device.write(&report)?;
        }
        Ok(())
    }

    /// Read the 128-LED per-key colour map.
    pub fn get_custom_led(&self) -> Result<CustomLedMap> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            let raw = self.win()?.read_txn(win::CMD_READ_CUSTOM_LED, 0, 9)?;
            return Ok(win::decode_custom_led(&raw));
        }
        let payload = self.get_many_at(cmd::GET_CUSTOM_LED_DATA, 0, CUSTOM_LED_BYTES)?;
        Ok(CustomLedMap::decode(&payload))
    }

    /// Write the 128-LED per-key colour map. Caller is responsible for
    /// switching the active lighting effect to one that reads from this
    /// buffer (the standard 20 modes ignore it). Win-native: the per-key
    /// write activates the custom surface by itself.
    pub fn set_custom_led(&self, map: &CustomLedMap) -> Result<()> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            let table = win::custom_led_table(map);
            info!(bytes = table.len(), "Win-mode per-key RGB write (cmd 0x20)");
            return self.win()?.write_txn(win::CMD_CUSTOM_LED, 0, &table);
        }
        let payload = map.encode();
        info!(bytes = payload.len(), "SET_CUSTOM_LED_DATA");
        self.set_many_at(cmd::SET_CUSTOM_LED_DATA, 0, &payload, true)
    }

    /// Read the device-info struct (firmware, battery, profile, …).
    ///
    /// Win-native: the protocol exposes **no** device-info read — the
    /// returned struct carries the USB identity from enumeration and zeroed
    /// telemetry. `is_win_native()` (surfaced to the UI as a capability
    /// flag) tells callers to hide those fields.
    pub fn get_device_info(&self) -> Result<DeviceInfoReport> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            let mut synth = DeviceInfoReport::parse(&[]);
            synth.vid = self.info.vid;
            synth.pid = self.info.pid;
            return Ok(synth);
        }
        let payload = self.get(cmd::GET_DEVICE_INFO, 48)?;
        Ok(DeviceInfoReport::parse(&payload))
    }

    /// Read the game-mode struct (sleep timer, key delay, report rate, …).
    ///
    /// Win-native: no read — returns defaults (all zeros).
    pub fn get_game_mode(&self) -> Result<GameMode> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            return Ok(GameMode::parse(&[]));
        }
        let payload = self.get(cmd::GET_GAME_MODE, 56)?;
        Ok(GameMode::parse(&payload))
    }

    /// Write the game-mode struct.
    ///
    /// Win-native: only the sleep timer is carried (cmd 0x17); the other
    /// fields have no decoded equivalent on this channel yet.
    pub fn set_game_mode(&self, gm: &GameMode) -> Result<()> {
        info!(
            sleep_time = gm.sleep_time,
            game_mode = gm.game_mode,
            "SET_GAME_MODE"
        );
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            let pkt = win::settings_packet(gm.sleep_time);
            return self.win()?.write_txn(win::CMD_SETTINGS, 1, &pkt);
        }
        let payload = gm.serialize();
        self.set(cmd::SET_GAME_MODE, &payload)
    }

    /// Sync the keyboard's onboard clock (drives the TFT clock screens).
    ///
    /// Win-native only for now (cmd 0x28, straight from the official tool's
    /// startup sequence). The Mac-protocol equivalent (`setTftDateTime` via
    /// cmd 52) is documented but not yet implemented.
    #[allow(clippy::too_many_arguments)]
    pub fn set_clock(
        &self,
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<()> {
        #[cfg(target_os = "windows")]
        if self.is_win_native() {
            let pkt = win::time_packet(year, month, day, hour, minute, second);
            info!(
                year,
                month, day, hour, minute, second, "Win-mode clock sync (cmd 0x28)"
            );
            return self.win()?.write_txn(win::CMD_SET_TIME, 0, &pkt);
        }
        let _ = (year, month, day, hour, minute, second);
        Err(Error::NotImplemented(
            "clock sync over the frame protocol (cmd 52) is not implemented yet",
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeReport {
    pub connected: bool,
    pub interface: i32,
    pub product: Option<String>,
    pub firmware_version: Option<String>,
}
