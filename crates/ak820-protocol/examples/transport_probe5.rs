//! Debug helper #5: clean multi-packet reads of cmd 0x11 and 0xF5 on the
//! Win-mode channel. Sends [04, cmd, 0, ..., N] and then get_feature's the
//! response packets one by one, printing everything.

use std::time::Duration;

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

fn read_n(dev: &hidapi::HidDevice, cmd: u8, n_packets: usize, label: &str) {
    println!("== {label}: [04, {cmd:02x}, .., {n_packets}]");
    send_feat(dev, &ctrl(0x18, 0, 0));
    std::thread::sleep(Duration::from_millis(35));
    send_feat(dev, &ctrl(cmd, 0, n_packets as u8));

    // wait for ACK (status byte flips to 1)
    let mut got_ack = false;
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(10));
        let mut buf = [0u8; 65];
        if let Ok(n) = dev.get_feature_report(&mut buf) {
            let f = &buf[1..n];
            if f.len() >= 4 && f[0] == 0x04 && f[1] == cmd {
                if f[3] == 0x01 {
                    got_ack = true;
                    break;
                }
                if f[3] == 0xFF {
                    println!("   NACK");
                    send_feat(dev, &ctrl(0xF0, 0, 0));
                    return;
                }
            } else if !f.iter().all(|&b| b == 0) {
                // buffer already moved on to data
                println!("   pk?: {}", hex(&f[..f.len().min(64)]));
                got_ack = true;
                break;
            }
        }
    }
    println!("   ack: {got_ack}");

    // now fetch packets
    let mut count = 0;
    for i in 0..n_packets * 3 {
        std::thread::sleep(Duration::from_millis(15));
        let mut buf = [0u8; 65];
        let Ok(n) = dev.get_feature_report(&mut buf) else {
            continue;
        };
        let f = &buf[1..n];
        if f.iter().all(|&b| b == 0) {
            println!("   [{i}] (all zero)");
            continue;
        }
        println!("   [{i}] {}", hex(f));
        count += 1;
        if count >= n_packets + 2 {
            break;
        }
    }
    send_feat(dev, &ctrl(0xF0, 0, 0));
    std::thread::sleep(Duration::from_millis(35));
    println!();
}

fn main() {
    let api = hidapi::HidApi::new().expect("hidapi");
    let dev = open(&api, 0xFF13).expect("open 0xFF13");

    read_n(&dev, 0x11, 9, "cmd 0x11");
    std::thread::sleep(Duration::from_millis(200));
    read_n(&dev, 0xF5, 9, "cmd 0xF5");
}
