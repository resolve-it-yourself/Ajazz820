//! Debug helper #12: corrected hypotheses.
//! A) user-light activation: LED mode byte 0x14, then 0x20 per-key rainbow.
//! B) keymap = [04,19] → [04,15,,8] → 8 packets → [04,02]  (no START/FINISH,
//!    exactly as the official tool does), slot offset (key_index-1)*4.

use ak820_protocol::commands::per_key_rgb::CustomLedMap;
use ak820_protocol::win::{self, WinTransport};
use std::time::Duration;

fn rainbow_table() -> Vec<u8> {
    let mut m = CustomLedMap::default();
    for i in 0..128 {
        let h = (i as f32) / 128.0 * 360.0;
        let c = 255.0;
        let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
        let (r, g, b) = match (h / 60.0) as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        m.set(i, r as u8, g as u8, b as u8);
    }
    win::custom_led_table(&m)
}

fn mode_packet(mode: u8) -> [u8; 64] {
    let mut p = [0u8; 64];
    p[0] = mode;
    p[1] = 0xFF;
    p[9] = 5;
    p[14] = 0xAA;
    p[15] = 0x55;
    p
}

fn main() {
    let t = WinTransport::open().expect("open");

    println!("A) mode 0x14 + per-key rainbow (transactional)");
    t.write_txn(win::CMD_LED_MODE, 0, &mode_packet(0x14))
        .expect("mode 0x14");
    std::thread::sleep(Duration::from_millis(200));
    t.write_txn(win::CMD_CUSTOM_LED, 0, &rainbow_table())
        .expect("0x20");
    std::thread::sleep(Duration::from_millis(300));

    println!("B) keymap via raw [04,19] → [04,15,,8] → 8 pkts → [04,02]");
    let mut table = vec![0u8; 512];
    let off = (80 - 1) * 4; // key_index 80 = M, 1-based
    table[off] = 0x02; // KEYBOARD page
    table[off + 2] = 0x04; // HID 'a'

    t.raw_ctrl(win::CMD_KEYMAP_PREP, 0, 0).expect("0x19");
    std::thread::sleep(Duration::from_millis(35));
    t.raw_ctrl(win::CMD_KEYMAP, 0, 8).expect("0x15");
    std::thread::sleep(Duration::from_millis(15));
    for chunk in table.chunks_exact(64) {
        let mut pkt = [0u8; 64];
        pkt.copy_from_slice(chunk);
        t.raw_data(&pkt).expect("data");
    }
    t.raw_commit().expect("commit");
    println!("done — check: rainbow on LEDs? M types 'a'?");
}
