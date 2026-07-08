//! Windows-native wire protocol for the AK820 Pro.
//!
//! With the hardware Mac/Win switch on **Win**, the keyboard exposes a
//! completely different USB personality than in Mac mode:
//!
//! - iface 2, usage page `0xFF68`: 64 B interrupt-IN + **4096 B** output
//!   reports (bulk data: TFT/image upload).
//! - iface 3, usage page `0xFF13`: 64 B unnumbered **feature reports** —
//!   the control channel.
//!
//! The online-driver `0xAA` frame protocol (what we speak on macOS via
//! `0xFF68` output reports) is **rejected** by Win-mode firmware — byte 3
//! of the echoed feature buffer comes back `0xFF` (NACK). Instead the
//! official Windows tool (`DeviceDriver.exe` V1.0.0.5) speaks a prefix-`0x04`
//! transaction protocol, reverse-engineered live against firmware 1.07 on
//! 2026-07-07 by spying on the tool's feature-report buffer:
//!
//! ```text
//! control frame (64 B): [0x04, cmd, arg, 0,0,0,0,0, n_data_packets, 0…]
//! echo/handshake: the device echoes the frame with byte 3 = status
//!                 (0x00 pending, 0x01 ACK, 0xFF NACK)
//!
//! WRITE:  [04,18] START → [04,cmd,arg,…,N] → N × 64 B raw data packets
//!         → [04,02] COMMIT (echo carries u16-LE byte-sum of all data)
//!         → [04,F0] FINISH
//! READ:   [04,18] START → [04,cmd,arg,…,N] → N packets stream through the
//!         feature buffer (each get_feature consumes one) → [04,F0] FINISH
//!
//! commands: 0x02 commit/save · 0x11 keymap write (9 pkts = 144 slots × 4 B,
//!           same 4-byte action codec as the Mac protocol) · 0x13 LED mode
//!           (1 pkt) · 0x15 macro bank write (8 pkts, after 0x19 prep) ·
//!           0x17 sleep/settings (1 pkt) · 0x18 start · 0x20 per-key RGB
//!           write (8 pkts of 16 × [idx,r,g,b]) · 0x28 set clock (1 pkt) ·
//!           0x72 TFT upload (arg=2, 9 × 4096 B chunks on the 0xFF68
//!           interface, each acked with a [0x5A,0x02,…] feature frame) ·
//!           0xF0 finish · 0xF5 per-key RGB read (9 pkts)
//! ```
//!
//! There are **no** device-info / battery / keymap read commands on this
//! channel — the official tool is write-only apart from `0xF5` and syncs
//! from local state. Callers must degrade gracefully.

use hidapi::{HidApi, HidDevice};
use tracing::{debug, info, trace, warn};

use crate::error::*;

pub const WIN_CONTROL_USAGE_PAGE: u16 = 0xFF13;
pub const WIN_BULK_USAGE_PAGE: u16 = 0xFF68;

/// 144 four-byte slots in the Win-mode keymap / LED tables (9 × 64 B packets).
pub const WIN_SLOTS: usize = 144;
pub const WIN_TABLE_BYTES: usize = WIN_SLOTS * 4;

const FRAME_LEN: usize = 64;
const CMD_PREFIX: u8 = 0x04;
const CMD_SAVE: u8 = 0x02;
const CMD_START: u8 = 0x18;
const CMD_FINISH: u8 = 0xF0;

/// Settings blob the official tool re-uploads periodically (9 packets;
/// contains key-response-time-like values). Not decoded / not used yet.
pub const CMD_SETTINGS_BLOB: u8 = 0x11;
pub const CMD_LED_MODE: u8 = 0x13;
/// Keymap table write: 8 packets = 512 B = 128 slots × 4 B, slot offset
/// `(win_key_index − 1) × 4`, same 4-byte action codec as the Mac protocol.
/// Hardware-verified (M → 'a') on fw 1.07.
pub const CMD_KEYMAP: u8 = 0x15;
pub const CMD_SETTINGS: u8 = 0x17;
/// Sent immediately before every `CMD_KEYMAP` upload (no data packets).
pub const CMD_KEYMAP_PREP: u8 = 0x19;
pub const CMD_CUSTOM_LED: u8 = 0x20;
pub const CMD_SET_TIME: u8 = 0x28;
pub const CMD_TFT: u8 = 0x72;
pub const CMD_READ_CUSTOM_LED: u8 = 0xF5;

/// LED-mode byte that renders the per-key table written via `CMD_CUSTOM_LED`.
/// (The Mac protocol uses 0x80 for the same thing.) Hardware-verified.
pub const WIN_MODE_USER_LIGHT: u8 = 0x14;

/// `cmd_delaytime` from the official tool's config.xml.
const CMD_DELAY_MS: u64 = 35;
/// Handshake poll interval / budget.
const ACK_POLL_MS: u64 = 10;
const ACK_POLL_ROUNDS: usize = 40;

/// Translate a Mac-protocol slot number (what the frontend layouts and the
/// rest of this crate use — derived from the AJAZZ web driver's ISO-DE
/// export, 16 columns per row) into the Win-mode table index (18 columns
/// per row, from the V1.0.0.5 tool's rgb-keyboard.xml).
///
/// Verified anchors: Esc 0→1, F1..F12 1..12→2..13, number row 16..→19..,
/// Tab row 32..→37.., Caps row 48..→55.., Shift row 64..→73.., bottom row
/// 80..→91.., arrows 88..91→99..102, Enter 76→85, Backspace 92→103.
/// Nav cluster maps by HID code (Home 74→117, PgUp 75→118, Del 76→119,
/// End 77→120, PgDn 78→121).
///
/// ⚠ The two ISO-DE-specific keys (`#'` slot 97, `<>` slot 98) don't exist
/// on the ANSI reference board; their Win indices are educated guesses
/// pending hardware verification.
pub fn mac_slot_to_win_index(slot: usize) -> Option<usize> {
    match slot {
        // main matrix: win = slot + 2*row + 1
        0..=95 => Some(slot + 2 * (slot / 16) + 1),
        // ISO-DE `#'` — guess: the ANSI `|\` position (win 67)
        97 => Some(67),
        // ISO-DE `<>` — guess: after R-Shift in the win row-4 window
        98 => Some(86),
        // right-hand nav column (by HID: 75/76/77/78 → 118/119/120/121)
        105 => Some(118), // Bild↑ / PgUp
        106 => Some(119), // Entf / Delete
        107 => Some(120), // Ende / End
        108 => Some(121), // Bild↓ / PgDn
        _ => None,
    }
}

/// Win-mode control transport on the `0xFF13` feature-report channel.
pub struct WinTransport {
    dev: HidDevice,
    /// Companion handle on `0xFF68` for 4096-byte bulk writes (TFT upload).
    /// Opened lazily since most operations don't need it.
    bulk: Option<HidDevice>,
    bulk_report_len: usize,
}

fn open_usage_page(api: &HidApi, usage_page: u16) -> Result<(HidDevice, String)> {
    let info = api
        .device_list()
        .find(|d| {
            d.vendor_id() == crate::VENDOR_ID
                && crate::PRODUCT_IDS.contains(&d.product_id())
                && d.usage_page() == usage_page
        })
        .ok_or(Error::DeviceNotFound {
            vid: crate::VENDOR_ID,
            interface: -1,
        })?;
    let path = info.path().to_string_lossy().into_owned();
    let dev = info.open_device(api)?;
    dev.set_blocking_mode(true)?;
    Ok((dev, path))
}

impl WinTransport {
    pub fn open() -> Result<Self> {
        let api = HidApi::new()?;
        let (dev, path) = open_usage_page(&api, WIN_CONTROL_USAGE_PAGE)?;
        info!(%path, "opened Win-mode control channel (0xFF13 feature reports)");
        Ok(Self {
            dev,
            bulk: None,
            bulk_report_len: 0,
        })
    }

    fn ensure_bulk(&mut self) -> Result<(&HidDevice, usize)> {
        if self.bulk.is_none() {
            let api = HidApi::new()?;
            let (dev, path) = open_usage_page(&api, WIN_BULK_USAGE_PAGE)?;
            // Read the output-report size from the descriptor (4096 + 1).
            let mut desc = vec![0u8; 4096];
            let report_len = dev
                .get_report_descriptor(&mut desc)
                .ok()
                .and_then(|n| crate::device::parse_max_output_report_size(&desc[..n]))
                .unwrap_or(4096)
                + 1;
            info!(%path, report_len, "opened Win-mode bulk channel (0xFF68)");
            self.bulk = Some(dev);
            self.bulk_report_len = report_len;
        }
        Ok((self.bulk.as_ref().unwrap(), self.bulk_report_len))
    }

    fn send(&self, frame: &[u8; FRAME_LEN]) -> Result<()> {
        let mut buf = [0u8; FRAME_LEN + 1];
        buf[1..].copy_from_slice(frame);
        trace!(hex = %hex::encode(&frame[..12]), "WIN TX");
        self.dev.send_feature_report(&buf)?;
        Ok(())
    }

    fn get(&self) -> Result<Vec<u8>> {
        let mut buf = [0u8; FRAME_LEN + 1];
        let n = self.dev.get_feature_report(&mut buf)?;
        Ok(buf[1..n.max(1)].to_vec())
    }

    fn ctrl_frame(cmd: u8, arg: u8, n_packets: u8) -> [u8; FRAME_LEN] {
        let mut f = [0u8; FRAME_LEN];
        f[0] = CMD_PREFIX;
        f[1] = cmd;
        f[2] = arg;
        f[8] = n_packets;
        f
    }

    /// Send a `[0x04, cmd, …]` control frame and wait for the firmware to
    /// stamp its status byte. Returns the final echoed frame. Non-matching
    /// buffer contents (stale data from a previous transaction) are skipped.
    fn ctrl(&self, cmd: u8, arg: u8, n_packets: u8) -> Result<Vec<u8>> {
        self.send(&Self::ctrl_frame(cmd, arg, n_packets))?;
        for _ in 0..ACK_POLL_ROUNDS {
            std::thread::sleep(std::time::Duration::from_millis(ACK_POLL_MS));
            let echo = self.get()?;
            if echo.len() >= 4 && echo[0] == CMD_PREFIX && echo[1] == cmd {
                match echo[3] {
                    0x00 => continue, // pending
                    0xFF => {
                        return Err(Error::UnexpectedResponse(format!(
                            "firmware NACK for Win-mode cmd 0x{cmd:02x}"
                        )))
                    }
                    _ => return Ok(echo),
                }
            }
        }
        Err(Error::UnexpectedResponse(format!(
            "timeout waiting for Win-mode cmd 0x{cmd:02x} handshake"
        )))
    }

    /// One raw 64-byte data packet. Mirrors the official tool / TaxMachine:
    /// exactly one trailing get_feature as a pacing handshake, result ignored.
    fn data(&self, pkt: &[u8; FRAME_LEN]) -> Result<()> {
        self.send(pkt)?;
        std::thread::sleep(std::time::Duration::from_millis(ACK_POLL_MS));
        let _ = self.get();
        Ok(())
    }

    /// COMMIT ([04,02]) and verify the firmware's byte-sum of the received
    /// data. A mismatch is only logged — some transactions (e.g. TFT) sum
    /// differently and the write itself has already landed.
    fn commit(&self, expected_sum: u16) -> Result<()> {
        self.send(&Self::ctrl_frame(CMD_SAVE, 0, 0))?;
        for _ in 0..ACK_POLL_ROUNDS {
            std::thread::sleep(std::time::Duration::from_millis(ACK_POLL_MS));
            let echo = self.get()?;
            if echo.len() >= 6 && echo[0] == CMD_PREFIX && echo[1] == CMD_SAVE {
                match echo[3] {
                    0x00 => continue,
                    0xFF => {
                        return Err(Error::UnexpectedResponse(
                            "firmware NACK on Win-mode COMMIT".into(),
                        ))
                    }
                    _ => {
                        let got = (echo[4] as u16) | ((echo[5] as u16) << 8);
                        if got != 0 && got != expected_sum {
                            warn!(got, expected_sum, "Win-mode COMMIT checksum mismatch");
                        } else {
                            trace!(got, "COMMIT checksum ok");
                        }
                        return Ok(());
                    }
                }
            }
        }
        // The official tool doesn't hard-fail on a silent commit either.
        debug!("no COMMIT echo observed — continuing");
        Ok(())
    }

    fn start(&self) -> Result<()> {
        match self.ctrl(CMD_START, 0, 0) {
            Ok(_) => Ok(()),
            Err(_) => {
                // A NACK'd / timed-out START usually means a previous
                // transaction is still open — close it and retry once.
                debug!("START refused — sending FINISH and retrying");
                let _ = self.ctrl(CMD_FINISH, 0, 0);
                std::thread::sleep(std::time::Duration::from_millis(CMD_DELAY_MS));
                self.ctrl(CMD_START, 0, 0).map(|_| ())
            }
        }
    }

    fn finish(&self) -> Result<()> {
        // FINISH echo is best-effort: after aborted transactions the firmware
        // stamps 0xFF here, which is not actionable for the caller.
        let _ = self.ctrl(CMD_FINISH, 0, 0);
        std::thread::sleep(std::time::Duration::from_millis(CMD_DELAY_MS));
        Ok(())
    }

    fn sum16(data: &[u8]) -> u16 {
        data.iter().fold(0u16, |acc, &b| acc.wrapping_add(b as u16))
    }

    /// Keymap upload. Unlike other writes this flow has **no START/FINISH**
    /// bracket — the official tool sends `[04,19]` → `[04,15,,8]` → 8 data
    /// packets → `[04,02]` COMMIT, verbatim. Hardware-verified.
    pub fn write_keymap(&self, table: &[u8]) -> Result<()> {
        debug_assert_eq!(table.len(), 512);
        self.ctrl(CMD_KEYMAP_PREP, 0, 0)?;
        std::thread::sleep(std::time::Duration::from_millis(CMD_DELAY_MS));
        self.ctrl(CMD_KEYMAP, 0, (table.len() / FRAME_LEN) as u8)?;
        std::thread::sleep(std::time::Duration::from_millis(ACK_POLL_MS));
        for chunk in table.chunks_exact(FRAME_LEN) {
            let mut pkt = [0u8; FRAME_LEN];
            pkt.copy_from_slice(chunk);
            self.data(&pkt)?;
        }
        self.commit(Self::sum16(table))?;
        std::thread::sleep(std::time::Duration::from_millis(CMD_DELAY_MS));
        Ok(())
    }

    /// Raw building blocks, exposed for reverse-engineering probes
    /// (`examples/transport_probe*.rs`). Production code should prefer
    /// `write_txn` / `read_txn`.
    pub fn raw_ctrl(&self, cmd: u8, arg: u8, n_packets: u8) -> Result<()> {
        self.ctrl(cmd, arg, n_packets).map(|_| ())
    }

    pub fn raw_data(&self, pkt: &[u8; FRAME_LEN]) -> Result<()> {
        self.data(pkt)
    }

    pub fn raw_commit(&self) -> Result<()> {
        self.commit(0)
    }

    /// Full write transaction: START → selector → data packets → COMMIT → FINISH.
    /// `data.len()` must be a multiple of 64.
    pub fn write_txn(&self, cmd: u8, arg: u8, data: &[u8]) -> Result<()> {
        debug_assert!(data.len() % FRAME_LEN == 0);
        let n = (data.len() / FRAME_LEN) as u8;
        self.start()?;
        std::thread::sleep(std::time::Duration::from_millis(CMD_DELAY_MS));
        self.ctrl(cmd, arg, n)?;
        std::thread::sleep(std::time::Duration::from_millis(ACK_POLL_MS));
        for chunk in data.chunks_exact(FRAME_LEN) {
            let mut pkt = [0u8; FRAME_LEN];
            pkt.copy_from_slice(chunk);
            self.data(&pkt)?;
        }
        self.commit(Self::sum16(data))?;
        self.finish()
    }

    /// Full read transaction: START → selector → collect N packets → FINISH.
    pub fn read_txn(&self, cmd: u8, arg: u8, n_packets: usize) -> Result<Vec<u8>> {
        self.start()?;
        std::thread::sleep(std::time::Duration::from_millis(CMD_DELAY_MS));
        self.send(&Self::ctrl_frame(cmd, arg, n_packets as u8))?;
        let mut out = Vec::with_capacity(n_packets * FRAME_LEN);
        let mut collected = 0;
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_millis(400 + 200 * n_packets as u64);
        while collected < n_packets && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
            let f = self.get()?;
            if f.is_empty() || f.iter().all(|&b| b == 0) {
                continue;
            }
            if f[0] == CMD_PREFIX && f.len() >= 4 && f[1] == cmd {
                if f[3] == 0xFF {
                    let _ = self.finish();
                    return Err(Error::UnexpectedResponse(format!(
                        "firmware NACK for Win-mode read 0x{cmd:02x}"
                    )));
                }
                continue; // echo/ack — data hasn't started yet
            }
            let mut pkt = f;
            pkt.resize(FRAME_LEN, 0);
            out.extend_from_slice(&pkt);
            collected += 1;
        }
        // Reads terminate with SAVE *then* FINISH — a bare FINISH after a
        // read stream is NACK'd and wedges the transaction state machine
        // for tens of seconds (hardware-observed).
        self.commit(0)?;
        self.finish()?;
        if collected < n_packets {
            return Err(Error::UnexpectedResponse(format!(
                "Win-mode read 0x{cmd:02x}: got {collected}/{n_packets} packets"
            )));
        }
        Ok(out)
    }

    /// TFT / image upload: selector on the control channel, bulk chunks on
    /// the 4096-byte 0xFF68 interface, then COMMIT + FINISH.
    ///
    /// The official tool sends 9 chunks with ~140 ms spacing; the firmware
    /// acks each chunk with a `[0x5A, 0x02, …]` frame in the feature buffer.
    pub fn upload_bulk(&mut self, arg: u8, payload: &[u8]) -> Result<()> {
        let (_, report_len) = self.ensure_bulk()?;
        let chunk_len = report_len - 1; // minus report-id byte
        let n_chunks = payload.len().div_ceil(chunk_len).max(1);

        info!(
            bytes = payload.len(),
            n_chunks, chunk_len, "Win-mode bulk upload (cmd 0x72)"
        );

        self.start()?;
        std::thread::sleep(std::time::Duration::from_millis(CMD_DELAY_MS));
        self.ctrl(CMD_TFT, arg, n_chunks as u8)?;
        std::thread::sleep(std::time::Duration::from_millis(CMD_DELAY_MS));

        let bulk = self.bulk.as_ref().unwrap();
        let mut report = vec![0u8; report_len];
        for i in 0..n_chunks {
            let start = i * chunk_len;
            let end = (start + chunk_len).min(payload.len());
            report[1..].fill(0xFF); // official tool pads chunks with 0xFF
            report[0] = 0;
            report[1..1 + (end - start)].copy_from_slice(&payload[start..end]);
            bulk.write(&report)?;
            trace!(chunk = i, "bulk chunk written");

            // Wait for the firmware's per-chunk ack ([0x5A, 0x02, …]), but
            // only up to ~the official tool's inter-chunk spacing (~140 ms).
            // On firmware that never surfaces the ack in our feature buffer,
            // a longer deadline turns a 9-chunk frame into 9+ s of transfer
            // — during which the panel sits in its "loading" animation.
            // 150 ms keeps the no-ack worst case at ~1.4 s per frame while
            // still pacing chunks the way the official tool does.
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(150);
            loop {
                std::thread::sleep(std::time::Duration::from_millis(15));
                let f = self.get()?;
                if f.len() >= 2 && f[0] == 0x5A {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    debug!(chunk = i, "no 0x5A chunk ack — continuing");
                    break;
                }
            }
        }

        self.commit(0)?; // firmware sums bulk data internally; skip verify
        self.finish()
    }
}

// ---------------------------------------------------------------------------
// Packet builders (64-byte data packets for the write transactions)
// ---------------------------------------------------------------------------

use crate::commands::keymap::Keymap;
use crate::commands::lighting::{LightingConfig, Mode};
use crate::commands::per_key_rgb::{CustomLedMap, LED_COUNT};

/// Win-mode LED-effect data packet (cmd 0x13). Layout from the V1.0.0.5
/// capture: `[mode, r, g, b, 0×4, rainbow, brightness, speed, direction,
/// 0, 0, 0xAA, 0x55, 0…]`. Note: no secondary colour / driverSetting byte —
/// this channel's packet is simpler than the Mac `SET_LED_EFFECT` payload.
/// `Mode::Custom` (0x80 on the Mac protocol) maps to the Win-mode user-light
/// mode byte 0x14.
pub fn led_mode_packet(cfg: &LightingConfig) -> [u8; 64] {
    let (r, g, b) = cfg.rgb();
    let mut p = [0u8; 64];
    p[0] = if cfg.mode == Mode::Custom {
        WIN_MODE_USER_LIGHT
    } else {
        cfg.mode as u8
    };
    p[1] = r;
    p[2] = g;
    p[3] = b;
    p[8] = (cfg.color_mode > 0) as u8; // "rainbow" flag
    p[9] = cfg.brightness.min(5);
    p[10] = cfg.speed.min(5);
    p[11] = cfg.direction as u8;
    p[14] = 0xAA;
    p[15] = 0x55;
    p
}

/// Win-mode keymap table (cmd 0x15): 128 slots × 4 bytes at offset
/// `(win_key_index − 1) × 4`, same per-slot action codec as the Mac
/// protocol. Unmapped Mac slots and slots with no Win equivalent stay
/// `[0,0,0,0]` (= firmware default). Hardware-verified via M → 'a'.
pub fn keymap_table(km: &Keymap) -> Vec<u8> {
    let encoded = km.encode(); // 128 × 4 B in Mac slot order
    let mut out = vec![0u8; 512];
    for mac_slot in 0..encoded.len() / 4 {
        let Some(win) = mac_slot_to_win_index(mac_slot) else {
            continue;
        };
        if win == 0 || win > 128 {
            continue;
        }
        let off = (win - 1) * 4;
        out[off..off + 4].copy_from_slice(&encoded[mac_slot * 4..mac_slot * 4 + 4]);
    }
    out
}

/// Win-mode per-key RGB table (cmd 0x20): 128 records of `[win_index, r, g, b]`
/// covering Win indices 0..127 in order.
pub fn custom_led_table(map: &CustomLedMap) -> Vec<u8> {
    // Invert the slot translation: win index → colour.
    let mut out = vec![0u8; 128 * 4];
    for (i, rec) in out.chunks_exact_mut(4).enumerate() {
        rec[0] = i as u8;
    }
    for mac_slot in 0..LED_COUNT {
        let Some(win) = mac_slot_to_win_index(mac_slot) else {
            continue;
        };
        if win >= 128 {
            continue;
        }
        if let Some(led) = map.leds.get(mac_slot) {
            out[win * 4 + 1] = led.red;
            out[win * 4 + 2] = led.green;
            out[win * 4 + 3] = led.blue;
        }
    }
    out
}

/// Decode a 0xF5 read (9 × 64 B of `[win_index, r, g, b]` records) back into
/// the Mac-slot-ordered `CustomLedMap`.
pub fn decode_custom_led(payload: &[u8]) -> CustomLedMap {
    // Build win-index → rgb lookup first (records carry their own index).
    let mut by_win = [(0u8, 0u8, 0u8); WIN_SLOTS];
    for rec in payload.chunks_exact(4) {
        let idx = rec[0] as usize;
        if idx < WIN_SLOTS {
            by_win[idx] = (rec[1], rec[2], rec[3]);
        }
    }
    let mut map = CustomLedMap::default();
    for mac_slot in 0..LED_COUNT {
        if let Some(win) = mac_slot_to_win_index(mac_slot) {
            let (r, g, b) = by_win[win];
            map.set(mac_slot, r, g, b);
        }
    }
    map
}

/// Win-mode sleep/settings packet (cmd 0x17, arg 0x01). Template from the
/// V1.0.0.5 capture: bytes 1 and 6 are always 0x01 (semantics unknown),
/// byte 8 carries the sleep-timer index, bytes 62/63 = 0xAA 0x55.
pub fn settings_packet(sleep_time: u8) -> [u8; 64] {
    let mut p = [0u8; 64];
    p[1] = 0x01;
    p[6] = 0x01;
    p[8] = sleep_time;
    p[62] = 0xAA;
    p[63] = 0x55;
    p
}

/// Win-mode clock-sync packet (cmd 0x28). From the capture:
/// `[0x00, 0x01, 0x5A, year-2000, month, day, hour, minute, second, 0x00,
///  0x02, 0…, 0xAA, 0x55]`.
#[allow(clippy::too_many_arguments)]
pub fn time_packet(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> [u8; 64] {
    let mut p = [0u8; 64];
    p[1] = 0x01;
    p[2] = 0x5A;
    p[3] = year.saturating_sub(2000).min(255) as u8;
    p[4] = month;
    p[5] = day;
    p[6] = hour;
    p[7] = minute;
    p[8] = second;
    p[10] = 0x02;
    p[62] = 0xAA;
    p[63] = 0x55;
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_translation_anchors() {
        assert_eq!(mac_slot_to_win_index(0), Some(1)); // Esc
        assert_eq!(mac_slot_to_win_index(12), Some(13)); // F12
        assert_eq!(mac_slot_to_win_index(16), Some(19)); // ^°
        assert_eq!(mac_slot_to_win_index(32), Some(37)); // Tab
        assert_eq!(mac_slot_to_win_index(48), Some(55)); // Caps
        assert_eq!(mac_slot_to_win_index(49), Some(56)); // A
        assert_eq!(mac_slot_to_win_index(64), Some(73)); // L-Shift
        assert_eq!(mac_slot_to_win_index(71), Some(80)); // M
        assert_eq!(mac_slot_to_win_index(76), Some(85)); // Enter
        assert_eq!(mac_slot_to_win_index(80), Some(91)); // Strg
        assert_eq!(mac_slot_to_win_index(83), Some(94)); // Space
        assert_eq!(mac_slot_to_win_index(88), Some(99)); // ←
        assert_eq!(mac_slot_to_win_index(90), Some(101)); // ↑
        assert_eq!(mac_slot_to_win_index(92), Some(103)); // Backspace
        assert_eq!(mac_slot_to_win_index(106), Some(119)); // Entf
        assert_eq!(mac_slot_to_win_index(127), None);
    }

    #[test]
    fn sum16_matches_captured_checksums() {
        // Lighting packet from the V1.0.0.5 capture: sum = 0x0368.
        let mut led = [0u8; 64];
        led[0] = 0x01;
        led[1] = 0xFE;
        led[2] = 0xE9;
        led[3] = 0x78;
        led[8] = 0x01;
        led[9] = 0x05;
        led[10] = 0x03;
        led[14] = 0xAA;
        led[15] = 0x55;
        assert_eq!(WinTransport::sum16(&led), 0x0368);

        // Sleep/settings packet: sum = 0x0103.
        let mut sleep = [0u8; 64];
        sleep[1] = 0x01;
        sleep[6] = 0x01;
        sleep[8] = 0x02;
        sleep[62] = 0xAA;
        sleep[63] = 0x55;
        assert_eq!(WinTransport::sum16(&sleep), 0x0103);
    }
}
