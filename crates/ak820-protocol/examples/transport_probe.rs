//! Debug helper: try GET_DEVICE_INFO through every plausible Windows channel
//! and report which one the firmware actually answers on.

use std::time::{Duration, Instant};

const GET_DEVICE_INFO: u8 = 0x10;

fn frame_get_device_info() -> [u8; 64] {
    let mut f = [0u8; 64];
    f[0] = 0xAA;
    f[1] = GET_DEVICE_INFO;
    f[2] = 0x30; // content size 48
    f[6] = 1; // last-packet flag
    f
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn read_until_reply(dev: &hidapi::HidDevice, label: &str, total_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(total_ms);
    let mut buf = [0u8; 65];
    while Instant::now() < deadline {
        match dev.read_timeout(&mut buf, 100) {
            Ok(0) => continue,
            Ok(n) => {
                println!("   [{label}] RX {n} B: {}", hex(&buf[..n.min(24)]));
                let body = if buf[0] == 0x00 {
                    &buf[1..n]
                } else {
                    &buf[..n]
                };
                if body.first() == Some(&0x55) && body.get(1) == Some(&GET_DEVICE_INFO) {
                    println!("   [{label}] *** VALID GET_DEVICE_INFO RESPONSE ***");
                    return true;
                }
            }
            Err(e) => {
                println!("   [{label}] read error: {e}");
                return false;
            }
        }
    }
    println!("   [{label}] no reply within {total_ms} ms");
    false
}

fn open(api: &hidapi::HidApi, usage_page: u16) -> Option<hidapi::HidDevice> {
    let info = api
        .device_list()
        .find(|d| d.vendor_id() == 0x0C45 && d.usage_page() == usage_page)?;
    let dev = info.open_device(api).ok()?;
    dev.set_blocking_mode(true).ok()?;
    Some(dev)
}

fn main() {
    let api = hidapi::HidApi::new().expect("hidapi");
    let frame = frame_get_device_info();

    // --- Strategy A: 0xFF68 output report (65 B buffer, hidapi pads to 4097) ---
    println!("== A: 0xFF68 output write (65 B) → read 0xFF68");
    if let Some(dev) = open(&api, 0xFF68) {
        let mut buf = [0u8; 65];
        buf[1..].copy_from_slice(&frame);
        match dev.write(&buf) {
            Ok(n) => {
                println!("   wrote {n} B");
                if read_until_reply(&dev, "A", 1500) {
                    return;
                }
            }
            Err(e) => println!("   write error: {e}"),
        }
    } else {
        println!("   could not open 0xFF68");
    }

    // --- Strategy B: 0xFF13 output report (65 B, report id 0) → read 0xFF13 ---
    println!("== B: 0xFF13 output write → read 0xFF13");
    if let Some(dev) = open(&api, 0xFF13) {
        let mut buf = [0u8; 65];
        buf[1..].copy_from_slice(&frame);
        match dev.write(&buf) {
            Ok(n) => {
                println!("   wrote {n} B");
                if read_until_reply(&dev, "B", 1500) {
                    return;
                }
            }
            Err(e) => println!("   write error: {e}"),
        }
    } else {
        println!("   could not open 0xFF13");
    }

    // --- Strategy C: 0xFF13 feature report (report id 0), bare frame, then get_feature ---
    println!("== C: 0xFF13 feature report (bare frame) → get_feature_report");
    if let Some(dev) = open(&api, 0xFF13) {
        let mut buf = [0u8; 65];
        buf[1..].copy_from_slice(&frame);
        match dev.send_feature_report(&buf) {
            Ok(()) => {
                println!("   sent feature report");
                std::thread::sleep(Duration::from_millis(100));
                let mut rbuf = [0u8; 65];
                match dev.get_feature_report(&mut rbuf) {
                    Ok(n) => {
                        println!("   [C] feature RX {n} B: {}", hex(&rbuf[..n.min(24)]));
                    }
                    Err(e) => println!("   get_feature error: {e}"),
                }
                // also check the input endpoint
                read_until_reply(&dev, "C-in", 1000);
            }
            Err(e) => println!("   send_feature error: {e}"),
        }
    }

    // --- Strategy D: 0xFF68 write → read on 0xFF13 input ---
    println!("== D: 0xFF68 output write → read 0xFF13 input");
    if let (Some(w), Some(r)) = (open(&api, 0xFF68), open(&api, 0xFF13)) {
        let mut buf = [0u8; 65];
        buf[1..].copy_from_slice(&frame);
        match w.write(&buf) {
            Ok(n) => {
                println!("   wrote {n} B on 0xFF68");
                if read_until_reply(&r, "D", 1500) {
                    return;
                }
            }
            Err(e) => println!("   write error: {e}"),
        }
    }

    println!("no strategy produced a valid response");
}
