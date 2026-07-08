//! Debug helper #7: F5 read — full 9-page stream inside a transaction,
//! plus page-addressing variants.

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

fn get(dev: &hidapi::HidDevice) -> Vec<u8> {
    let mut buf = [0u8; 65];
    match dev.get_feature_report(&mut buf) {
        Ok(n) => buf[1..n].to_vec(),
        Err(_) => vec![],
    }
}

fn main() {
    let api = hidapi::HidApi::new().expect("hidapi");
    let dev = open13(&api);

    println!("== T: START + [04,F5,,9] + rapid gets + FINISH");
    send_feat(&dev, &ctrl(0x18, 0, 0));
    std::thread::sleep(Duration::from_millis(35));
    send_feat(&dev, &ctrl(0xF5, 0, 9));
    let mut pages = 0;
    for i in 0..120 {
        std::thread::sleep(Duration::from_millis(5));
        let f = get(&dev);
        if f.is_empty() || f.iter().all(|&b| b == 0) {
            continue;
        }
        if f[0] == 0x04 {
            if f[3] == 0xFF {
                println!("   NACK at round {i}");
                break;
            }
            continue; // echo/ack
        }
        println!("   page: {}", hex(&f[..24.min(f.len())]));
        pages += 1;
        if pages >= 9 {
            break;
        }
    }
    send_feat(&dev, &ctrl(0xF0, 0, 0));
    println!("   pages received: {pages}");

    std::thread::sleep(Duration::from_millis(300));
    println!("== U: bare [04,F5,page,..,1] for pages 0..3");
    for page in 0..4u8 {
        send_feat(&dev, &ctrl(0xF5, page, 1));
        std::thread::sleep(Duration::from_millis(40));
        let f = get(&dev);
        println!("   p{page}: {}", hex(&f[..24.min(f.len())]));
        std::thread::sleep(Duration::from_millis(40));
    }
}
