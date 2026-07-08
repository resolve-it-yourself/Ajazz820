//! Debug helper: spy on the 0xFF13 feature-report buffer while the official
//! AJAZZ Windows tool talks to the keyboard. Logs every distinct buffer state
//! with a timestamp. Also drains both interrupt-IN endpoints.
//!
//! Usage: cargo run -p ak820-protocol --example feature_spy -- <seconds> <logfile>

use std::io::Write as _;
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(30);
    let logpath = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| "feature_spy.log".into());

    let api = hidapi::HidApi::new().expect("hidapi");
    let ff13 = open(&api, 0xFF13).expect("open 0xFF13");
    let ff68 = open(&api, 0xFF68);

    let mut log = std::fs::File::create(&logpath).expect("logfile");
    let t0 = Instant::now();
    let deadline = t0 + Duration::from_secs(secs);

    let mut last_feat = [0u8; 65];
    let mut n_events = 0u32;

    eprintln!("spying for {secs}s -> {logpath}");
    while Instant::now() < deadline {
        // feature buffer on 0xFF13
        let mut fbuf = [0u8; 65];
        if let Ok(n) = ff13.get_feature_report(&mut fbuf) {
            if fbuf[..n] != last_feat[..n] {
                let ms = t0.elapsed().as_millis();
                writeln!(log, "{ms:7} FEAT {}", hex(&fbuf[..n])).ok();
                last_feat[..n].copy_from_slice(&fbuf[..n]);
                n_events += 1;
            }
        }
        // interrupt-IN on 0xFF13 (non-blocking-ish small timeout)
        let mut ibuf = [0u8; 65];
        if let Ok(n) = ff13.read_timeout(&mut ibuf, 1) {
            if n > 0 {
                let ms = t0.elapsed().as_millis();
                writeln!(log, "{ms:7} IN13 {}", hex(&ibuf[..n])).ok();
                n_events += 1;
            }
        }
        if let Some(ref d68) = ff68 {
            let mut obuf = [0u8; 65];
            if let Ok(n) = d68.read_timeout(&mut obuf, 1) {
                if n > 0 {
                    let ms = t0.elapsed().as_millis();
                    writeln!(log, "{ms:7} IN68 {}", hex(&obuf[..n])).ok();
                    n_events += 1;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    eprintln!("done, {n_events} events");
}
