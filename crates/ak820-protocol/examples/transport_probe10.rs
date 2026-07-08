//! Debug helper #10: recover a stuck transaction state machine, then find
//! the correct read-termination sequence (SAVE vs FINISH).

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

fn status_of(dev: &hidapi::HidDevice, cmd: u8) -> Option<u8> {
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(10));
        let f = get(dev);
        if f.len() >= 4 && f[0] == 0x04 && f[1] == cmd {
            if f[3] == 0 {
                continue;
            }
            return Some(f[3]);
        }
    }
    None
}

fn try_start(dev: &hidapi::HidDevice, label: &str) -> bool {
    send(dev, &ctrl(0x18, 0, 0));
    let st = status_of(dev, 0x18);
    println!("   [{label}] START status: {st:02x?}");
    st == Some(1)
}

fn main() {
    let api = hidapi::HidApi::new().expect("hidapi");
    let dev = open13(&api);

    println!("== recovery attempts on (possibly) stuck device");
    if try_start(&dev, "raw") {
        println!("   not stuck");
    } else {
        // try SAVE
        send(&dev, &ctrl(0x02, 0, 0));
        let st = status_of(&dev, 0x02);
        println!("   SAVE status: {st:02x?}");
        if !try_start(&dev, "after SAVE") {
            // try FINISH with b8=1 (TaxMachine style)
            send(&dev, &ctrl(0xF0, 0, 1));
            let st = status_of(&dev, 0xF0);
            println!("   FINISH(b8=1) status: {st:02x?}");
            if !try_start(&dev, "after FINISH b8=1") {
                for wait_s in [1u64, 2, 4, 8] {
                    std::thread::sleep(Duration::from_secs(wait_s));
                    if try_start(&dev, &format!("after +{wait_s}s")) {
                        break;
                    }
                }
            }
        }
    }

    println!("== F5 read ending with SAVE instead of FINISH");
    send(&dev, &ctrl(0xF5, 0, 9));
    let mut pages = 0;
    for _ in 0..300 {
        std::thread::sleep(Duration::from_millis(5));
        let f = get(&dev);
        if f.is_empty() || f.iter().all(|&b| b == 0) || f[0] == 0x04 {
            continue;
        }
        pages += 1;
        if pages >= 9 {
            break;
        }
    }
    println!("   pages: {pages}");
    send(&dev, &ctrl(0x02, 0, 0));
    let st = status_of(&dev, 0x02);
    println!("   SAVE status: {st:02x?}");
    send(&dev, &ctrl(0xF0, 0, 0));
    let st = status_of(&dev, 0xF0);
    println!("   FINISH status: {st:02x?}");

    println!("== immediate next write transaction (0x13 static green)");
    if try_start(&dev, "write") {
        send(&dev, &ctrl(0x13, 0, 1));
        let st = status_of(&dev, 0x13);
        println!("   0x13 status: {st:02x?}");
        let mut data = [0u8; 64];
        data[0] = 0x01;
        data[2] = 0xFF;
        data[9] = 5;
        data[14] = 0xAA;
        data[15] = 0x55;
        send(&dev, &data);
        std::thread::sleep(Duration::from_millis(10));
        let _ = get(&dev);
        send(&dev, &ctrl(0x02, 0, 0));
        std::thread::sleep(Duration::from_millis(30));
        println!("   SAVE echo: {}", hex(&get(&dev)[..8]));
        send(&dev, &ctrl(0xF0, 0, 0));
        let st = status_of(&dev, 0xF0);
        println!("   FINISH status: {st:02x?}");
    }
}
