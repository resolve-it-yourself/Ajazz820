//! Debug helper #9: what does the feature buffer look like after an F5 read,
//! and why does the next START get NACK'd?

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

fn send(dev: &hidapi::HidDevice, frame: &[u8; 64]) {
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

fn get(dev: &hidapi::HidDevice) -> Vec<u8> {
    let mut buf = [0u8; 65];
    match dev.get_feature_report(&mut buf) {
        Ok(n) => buf[1..n].to_vec(),
        Err(_) => vec![],
    }
}

fn show(dev: &hidapi::HidDevice, label: &str) {
    let f = get(dev);
    println!("   [{label}] {}", hex(&f[..f.len().min(16)]));
}

fn main() {
    let api = hidapi::HidApi::new().expect("hidapi");
    let dev = open13(&api);

    println!("== F5 read (collect all 9 pages)");
    send(&dev, &ctrl(0x18, 0, 0));
    std::thread::sleep(Duration::from_millis(50));
    show(&dev, "after START");
    send(&dev, &ctrl(0xF5, 0, 9));
    let mut pages = 0;
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(5));
        let f = get(&dev);
        if f.is_empty() || f.iter().all(|&b| b == 0) {
            continue;
        }
        if f[0] == 0x04 {
            continue;
        }
        pages += 1;
        if pages >= 9 {
            break;
        }
    }
    println!("   pages: {pages}");
    send(&dev, &ctrl(0xF0, 0, 0));
    for i in 0..6 {
        std::thread::sleep(Duration::from_millis(20));
        show(&dev, &format!("after FINISH poll {i}"));
    }

    println!("== now try START (watch echo)");
    send(&dev, &ctrl(0x18, 0, 0));
    for i in 0..8 {
        std::thread::sleep(Duration::from_millis(20));
        show(&dev, &format!("START poll {i}"));
    }

    println!("== try FINISH + wait 300ms + START");
    send(&dev, &ctrl(0xF0, 0, 0));
    std::thread::sleep(Duration::from_millis(300));
    send(&dev, &ctrl(0x18, 0, 0));
    for i in 0..8 {
        std::thread::sleep(Duration::from_millis(20));
        show(&dev, &format!("START2 poll {i}"));
    }
}
