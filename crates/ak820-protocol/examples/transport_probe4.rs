//! Debug helper #4: clean lighting write via the Win-mode 0x04 protocol.
//! Sets STATIC GREEN, brightness 5, speed 0. Visible confirmation wanted.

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

fn send_and_poll(dev: &hidapi::HidDevice, label: &str, frame: &[u8; 64]) {
    let mut buf = [0u8; 65];
    buf[1..].copy_from_slice(frame);
    if let Err(e) = dev.send_feature_report(&buf) {
        println!("[{label}] send error: {e}");
        return;
    }
    // poll until the status byte moves off 0x00 or we give up
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(20));
        let mut rbuf = [0u8; 65];
        if let Ok(n) = dev.get_feature_report(&mut rbuf) {
            let status = rbuf[4]; // byte 3 of the frame (after report-id byte)
            if status != 0x00 {
                println!(
                    "[{label}] status 0x{status:02x}  buf: {}",
                    hex(&rbuf[..n.min(20)])
                );
                return;
            }
        }
    }
    println!("[{label}] status stayed 0x00");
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
    let dev = open(&api, 0xFF13).expect("open 0xFF13");

    let mut data = [0u8; 64];
    data[0] = 0x01; // STATIC
    data[1] = 0x00; // R
    data[2] = 0xFF; // G
    data[3] = 0x00; // B
    data[8] = 0x00; // rainbow off
    data[9] = 5; // brightness
    data[10] = 0; // speed
    data[11] = 0; // direction
    data[14] = 0x55;
    data[15] = 0xAA;

    send_and_poll(&dev, "START ", &ctrl(0x18, 0, 1));
    send_and_poll(&dev, "MODE  ", &ctrl(0x13, 0, 1));
    send_and_poll(&dev, "DATA  ", &data);
    send_and_poll(&dev, "FINISH", &ctrl(0xF0, 0, 1));

    println!("--- expected: keyboard backlight now STATIC GREEN ---");
}
