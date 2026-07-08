//! Debug helper #6: read-semantics variants for 0xF5 / 0x11.

use std::time::Duration;

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn open13(api: &hidapi::HidApi) -> hidapi::HidDevice {
    let info = api
        .device_list()
        .find(|d| d.vendor_id() == 0x0C45 && d.usage_page() == 0xFF13)
        .expect("find");
    let dev = info.open_device(api).expect("open");
    dev.set_blocking_mode(true).ok();
    dev
}

fn send_feat(dev: &hidapi::HidDevice, frame: &[u8; 64]) {
    let mut buf = [0u8; 65];
    buf[1..].copy_from_slice(frame);
    dev.send_feature_report(&buf).expect("send");
}

fn ctrl(cmd: u8, b2: u8, b8: u8) -> [u8; 64] {
    let mut f = [0u8; 64];
    f[0] = 0x04;
    f[1] = cmd;
    f[2] = b2;
    f[8] = b8;
    f
}

fn poll(dev: &hidapi::HidDevice, label: &str, rounds: usize, delay_ms: u64) -> usize {
    let mut distinct = 0;
    let mut last = [0u8; 65];
    for i in 0..rounds {
        std::thread::sleep(Duration::from_millis(delay_ms));
        let mut buf = [0u8; 65];
        if let Ok(n) = dev.get_feature_report(&mut buf) {
            if buf[..n] != last[..n] {
                let f = &buf[1..n];
                if !f.iter().all(|&b| b == 0) {
                    println!("   [{label} {i}] {}", hex(&f[..f.len().min(64)]));
                }
                last[..n].copy_from_slice(&buf[..n]);
                distinct += 1;
            }
        }
    }
    distinct
}

fn main() {
    let api = hidapi::HidApi::new().expect("hidapi");
    let dev = open13(&api);

    println!("== V1: bare [04,F5,,1], fast poll");
    send_feat(&dev, &ctrl(0xF5, 0, 1));
    poll(&dev, "V1", 40, 8);

    std::thread::sleep(Duration::from_millis(300));
    println!("== V2: bare [04,F5,,9], fast poll");
    send_feat(&dev, &ctrl(0xF5, 0, 9));
    poll(&dev, "V2", 60, 8);

    std::thread::sleep(Duration::from_millis(300));
    println!("== V3: bare [04,11,,9], fast poll");
    send_feat(&dev, &ctrl(0x11, 0, 9));
    poll(&dev, "V3", 60, 8);

    std::thread::sleep(Duration::from_millis(300));
    println!("== V4: START + [04,11,,9], fast poll, then FINISH");
    send_feat(&dev, &ctrl(0x18, 0, 0));
    std::thread::sleep(Duration::from_millis(35));
    send_feat(&dev, &ctrl(0x11, 0, 9));
    poll(&dev, "V4", 80, 8);
    send_feat(&dev, &ctrl(0xF0, 0, 0));
}
