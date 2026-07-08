//! Debug helper #3: hunt for the GET/read path on the 0xFF13 channel.
//! The official Windows tool sends prefix frames [0x04, cmd] with cmd in
//! {0x02, 0xF5, 0x18, 0x13, 0xF0}. We try each and poll both the feature
//! buffer and the interrupt-IN endpoints of 0xFF13 and 0xFF68.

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

fn send_feat(dev: &hidapi::HidDevice, frame: &[u8; 64]) -> bool {
    let mut buf = [0u8; 65];
    buf[1..].copy_from_slice(frame);
    dev.send_feature_report(&buf).is_ok()
}

/// Poll the feature buffer + both interrupt-IN endpoints for up to `ms`,
/// printing everything non-zero that shows up.
fn poll_all(ff13: &hidapi::HidDevice, ff68: &hidapi::HidDevice, label: &str, ms: u64) {
    let rounds = ms / 50;
    for round in 0..rounds {
        // feature buffer on 0xFF13
        let mut fbuf = [0u8; 65];
        if let Ok(n) = ff13.get_feature_report(&mut fbuf) {
            if fbuf[..n].iter().any(|&b| b != 0) {
                println!("   [{label} r{round}] FEAT13: {}", hex(&fbuf[..n.min(24)]));
            }
        }
        // interrupt-IN on 0xFF13
        let mut ibuf = [0u8; 65];
        if let Ok(n) = ff13.read_timeout(&mut ibuf, 10) {
            if n > 0 {
                println!("   [{label} r{round}] IN13:   {}", hex(&ibuf[..n.min(24)]));
            }
        }
        // interrupt-IN on 0xFF68
        let mut obuf = [0u8; 65];
        if let Ok(n) = ff68.read_timeout(&mut obuf, 10) {
            if n > 0 {
                println!("   [{label} r{round}] IN68:   {}", hex(&obuf[..n.min(24)]));
            }
        }
        std::thread::sleep(Duration::from_millis(30));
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
    let ff13 = open(&api, 0xFF13).expect("open 0xFF13");
    let ff68 = open(&api, 0xFF68).expect("open 0xFF68");

    println!("== step 1: [04, F5] probe (no START)");
    send_feat(&ff13, &ctrl(0xF5, 0, 1));
    poll_all(&ff13, &ff68, "F5", 300);

    println!("== step 2: [04, 02] probe (no START)");
    send_feat(&ff13, &ctrl(0x02, 0, 1));
    poll_all(&ff13, &ff68, "02", 300);

    println!("== step 3: START then [04, F5]");
    send_feat(&ff13, &ctrl(0x18, 0, 1));
    std::thread::sleep(Duration::from_millis(30));
    send_feat(&ff13, &ctrl(0xF5, 0, 1));
    poll_all(&ff13, &ff68, "S+F5", 400);
    send_feat(&ff13, &ctrl(0xF0, 0, 1));

    println!("== step 4: START then [04, 10, 30] GET_DEVICE_INFO guess, long poll");
    send_feat(&ff13, &ctrl(0x18, 0, 1));
    std::thread::sleep(Duration::from_millis(30));
    send_feat(&ff13, &ctrl(0x10, 0x30, 1));
    poll_all(&ff13, &ff68, "S+10", 800);
    send_feat(&ff13, &ctrl(0xF0, 0, 1));

    println!("== step 5: START then bare 0xAA GET, poll interrupt-INs too");
    send_feat(&ff13, &ctrl(0x18, 0, 1));
    std::thread::sleep(Duration::from_millis(30));
    let mut bare = [0u8; 64];
    bare[0] = 0xAA;
    bare[1] = 0x10;
    bare[2] = 0x30;
    bare[6] = 1;
    send_feat(&ff13, &bare);
    poll_all(&ff13, &ff68, "S+AA", 500);
    send_feat(&ff13, &ctrl(0xF0, 0, 1));

    println!("done");
}
