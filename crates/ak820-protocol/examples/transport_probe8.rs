//! Debug helper #8: find the Win-mode "custom / user light" activation.
//! Writes a per-key rainbow, then tries LED-mode candidates and verifies
//! via the 0xF5 live-colour read whether the display switched.

use ak820_protocol::commands::lighting::{Direction, LightingConfig, Mode};
use ak820_protocol::commands::per_key_rgb::CustomLedMap;
use ak820_protocol::win::{self, WinTransport};

fn rainbow() -> CustomLedMap {
    let mut m = CustomLedMap::default();
    for i in 0..128 {
        let h = (i as f32) / 128.0 * 360.0;
        let (r, g, b) = hsv(h);
        m.set(i, r, g, b);
    }
    m
}

fn hsv(h: f32) -> (u8, u8, u8) {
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
    (r as u8, g as u8, b as u8)
}

/// Count distinct non-zero colours in an F5 snapshot.
fn distinct_colors(t: &WinTransport) -> usize {
    let Ok(raw) = t.read_txn(win::CMD_READ_CUSTOM_LED, 0, 9) else {
        return usize::MAX;
    };
    let mut set = std::collections::HashSet::new();
    for rec in raw.chunks_exact(4) {
        let c = (rec[1], rec[2], rec[3]);
        if c != (0, 0, 0) {
            set.insert(c);
        }
    }
    set.len()
}

fn main() {
    let t = WinTransport::open().expect("open");

    println!("baseline distinct colours: {}", distinct_colors(&t));

    println!("writing per-key rainbow (0x20)…");
    let table = win::custom_led_table(&rainbow());
    t.write_txn(win::CMD_CUSTOM_LED, 0, &table).expect("0x20");
    std::thread::sleep(std::time::Duration::from_millis(300));
    println!("after 0x20 write: {} distinct colours", distinct_colors(&t));

    for mode_byte in [0x80u8, 0x14, 0x15] {
        println!("trying LED mode 0x{mode_byte:02x} via 0x13…");
        let mut cfg = LightingConfig {
            mode: Mode::Static,
            color: "FFFFFF".into(),
            secondary: None,
            color_mode: 0,
            effect_mode_type: 0,
            brightness: 5,
            speed: 0,
            direction: Direction::Left,
        };
        cfg.mode = Mode::Static; // placeholder; we override byte 0 below
        let mut pkt = win::led_mode_packet(&cfg);
        pkt[0] = mode_byte;
        match t.write_txn(win::CMD_LED_MODE, 0, &pkt) {
            Ok(()) => {
                std::thread::sleep(std::time::Duration::from_millis(400));
                let n = distinct_colors(&t);
                println!("   mode 0x{mode_byte:02x} accepted — {n} distinct colours now");
                if n > 20 {
                    println!(
                        "   *** RAINBOW VISIBLE — mode 0x{mode_byte:02x} is the custom mode ***"
                    );
                    return;
                }
            }
            Err(e) => println!("   mode 0x{mode_byte:02x} rejected: {e}"),
        }
    }
    println!("no candidate activated the custom surface");
}
