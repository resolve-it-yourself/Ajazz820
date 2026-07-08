//! Debug helper #2: exercise the TaxMachine-style Windows protocol on the
//! 0xFF13 feature-report channel, and probe how GETs answer.
//!
//! T1: lighting write via START(0x18) / MODE(0x13) / data / FINISH(0xF0)
//!     — success is the keyboard visibly switching to static red.
//! T2: GET_DEVICE_INFO attempts on the same channel.
//! T3: 0xFF68 output-report GET preceded by COMMUNICATION_START.

use std::time::{Duration, Instant};

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn open(api: &hidapi::HidApi, usage_page: u16) -> Option<hidapi::HidDevice> {
    let info = api
        .device_list()
        .find(|d| d.vendor_id() == 0x0C45 && d.usage_page() == usage_page)?;
    let dev = info.open_device(api).ok()?;
    dev.set_blocking_mode(true).ok()?;
    Some(dev)
}

/// Send one 64-byte frame as an unnumbered feature report (65-byte buffer,
/// report id 0), then read the feature buffer back and print it.
fn feat_roundtrip(dev: &hidapi::HidDevice, label: &str, frame: &[u8; 64]) {
    let mut buf = [0u8; 65];
    buf[1..].copy_from_slice(frame);
    match dev.send_feature_report(&buf) {
        Ok(()) => print!("   [{label}] sent"),
        Err(e) => {
            println!("   [{label}] send error: {e}");
            return;
        }
    }
    std::thread::sleep(Duration::from_millis(50));
    let mut rbuf = [0u8; 65];
    match dev.get_feature_report(&mut rbuf) {
        Ok(n) => println!("  | RX {n} B: {}", hex(&rbuf[..n.min(20)])),
        Err(e) => println!("  | get error: {e}"),
    }
}

fn ctrl(cmd: u8, b2: u8, b8: u8) -> [u8; 64] {
    let mut f = [0u8; 64];
    f[0] = 0x04;
    f[1] = cmd;
    f[2] = b2;
    f[8] = b8;
    f
}

fn main() {
    let api = hidapi::HidApi::new().expect("hidapi");

    println!("== T1: TaxMachine lighting write on 0xFF13 (expect keyboard -> static RED)");
    if let Some(dev) = open(&api, 0xFF13) {
        let start = ctrl(0x18, 0, 1);
        let mode_sel = ctrl(0x13, 0, 1);
        let finish = ctrl(0xF0, 0, 1);

        let mut data = [0u8; 64];
        data[0] = 0x01; // STATIC
        data[1] = 0xFF; // R
        data[2] = 0x00; // G
        data[3] = 0x00; // B
        data[8] = 0x00; // rainbow off
        data[9] = 5; // brightness
        data[10] = 3; // speed
        data[11] = 0; // direction
        data[14] = 0x55;
        data[15] = 0xAA;

        feat_roundtrip(&dev, "START", &start);
        feat_roundtrip(&dev, "MODE ", &mode_sel);
        feat_roundtrip(&dev, "DATA ", &data);
        feat_roundtrip(&dev, "FINISH", &finish);
    } else {
        println!("   could not open 0xFF13");
    }

    println!();
    println!("== T2: GET attempts on 0xFF13 after START");
    if let Some(dev) = open(&api, 0xFF13) {
        let start = ctrl(0x18, 0, 1);
        let finish = ctrl(0xF0, 0, 1);
        feat_roundtrip(&dev, "START", &start);

        // 2a: 0x04-prefixed GET_DEVICE_INFO (0x10)
        let getinfo_prefixed = ctrl(0x10, 0x30, 1);
        feat_roundtrip(&dev, "GET(04,10)", &getinfo_prefixed);

        // 2b: bare online-driver frame inside the transaction
        let mut bare = [0u8; 64];
        bare[0] = 0xAA;
        bare[1] = 0x10;
        bare[2] = 0x30;
        bare[6] = 1;
        feat_roundtrip(&dev, "GET(AA,10)", &bare);

        feat_roundtrip(&dev, "FINISH", &finish);
    }

    println!();
    println!("== T3: 0xFF68 COMMUNICATION_START + GET_DEVICE_INFO, read input");
    if let Some(dev) = open(&api, 0xFF68) {
        let mut start = [0u8; 65];
        start[1] = 0xAA;
        start[2] = 0x01; // COMMUNICATION_START
        start[7] = 1;
        let mut get = [0u8; 65];
        get[1] = 0xAA;
        get[2] = 0x10;
        get[3] = 0x30;
        get[7] = 1;
        for (label, pkt) in [("COMM_START", &start), ("GET_INFO", &get)] {
            match dev.write(pkt) {
                Ok(n) => println!("   [{label}] wrote {n} B"),
                Err(e) => println!("   [{label}] write error: {e}"),
            }
            let deadline = Instant::now() + Duration::from_millis(800);
            let mut buf = [0u8; 65];
            while Instant::now() < deadline {
                match dev.read_timeout(&mut buf, 100) {
                    Ok(0) => continue,
                    Ok(n) => {
                        println!("   [{label}] RX {n} B: {}", hex(&buf[..n.min(20)]));
                        break;
                    }
                    Err(e) => {
                        println!("   [{label}] read error: {e}");
                        break;
                    }
                }
            }
        }
    }
}
