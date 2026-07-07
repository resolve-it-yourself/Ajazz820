//! Debug helper #11: pin down the user-light activation sequence.

use ak820_protocol::commands::per_key_rgb::CustomLedMap;
use ak820_protocol::win::{self, WinTransport};
use std::time::Duration;

fn rainbow() -> CustomLedMap {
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
    m
}

fn snapshot(t: &WinTransport, label: &str) {
    match t.read_txn(win::CMD_READ_CUSTOM_LED, 0, 9) {
        Ok(raw) => {
            let mut set = std::collections::HashSet::new();
            for rec in raw.chunks_exact(4) {
                let c = (rec[1], rec[2], rec[3]);
                if c != (0, 0, 0) {
                    set.insert(c);
                }
            }
            // sample a few records
            let s: Vec<String> = raw
                .chunks_exact(4)
                .skip(1)
                .take(4)
                .map(|r| format!("{:02x}:{:02x},{:02x},{:02x}", r[0], r[1], r[2], r[3]))
                .collect();
            println!("[{label}] distinct={} sample={}", set.len(), s.join(" "));
        }
        Err(e) => println!("[{label}] F5 failed: {e}"),
    }
    std::thread::sleep(Duration::from_millis(100));
}

fn mode_packet(mode: u8) -> [u8; 64] {
    let mut p = [0u8; 64];
    p[0] = mode;
    p[1] = 0xFF; // r
    p[2] = 0xFF;
    p[3] = 0xFF;
    p[9] = 5; // brightness
    p[10] = 3;
    p[14] = 0xAA;
    p[15] = 0x55;
    p
}

fn main() {
    let t = WinTransport::open().expect("open");

    snapshot(&t, "baseline (display=breath magenta?)");

    println!("write 0x20 rainbow");
    t.write_txn(win::CMD_CUSTOM_LED, 0, &win::custom_led_table(&rainbow()))
        .expect("0x20");
    std::thread::sleep(Duration::from_millis(300));
    snapshot(&t, "after 0x20");

    for mode in [0x14u8, 0x15, 0x80] {
        println!("mode 0x{mode:02x}");
        match t.write_txn(win::CMD_LED_MODE, 0, &mode_packet(mode)) {
            Ok(()) => {
                std::thread::sleep(Duration::from_millis(400));
                snapshot(&t, &format!("after mode 0x{mode:02x}"));
            }
            Err(e) => println!("   rejected: {e}"),
        }
        // re-write the table in case the mode write cleared it
        t.write_txn(win::CMD_CUSTOM_LED, 0, &win::custom_led_table(&rainbow()))
            .expect("0x20 again");
        std::thread::sleep(Duration::from_millis(300));
        snapshot(&t, &format!("after mode 0x{mode:02x} + rewrite 0x20"));
    }
}
