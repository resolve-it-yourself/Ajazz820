//! Debug helper: hex-dump the raw HID report descriptor of every vendor
//! (0xFFxx usage-page) collection on the AK820, so we can see report IDs
//! and report sizes exactly as Windows exposes them.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let api = hidapi::HidApi::new()?;
    for dev in api.device_list() {
        if dev.vendor_id() != 0x0C45 {
            continue;
        }
        if dev.usage_page() < 0xFF00 {
            continue;
        }
        println!(
            "== iface {} usage_page 0x{:04X} usage 0x{:02X}  {}",
            dev.interface_number(),
            dev.usage_page(),
            dev.usage(),
            dev.path().to_string_lossy()
        );
        match dev.open_device(&api) {
            Ok(d) => {
                let mut buf = vec![0u8; 8192];
                match d.get_report_descriptor(&mut buf) {
                    Ok(n) => {
                        for chunk in buf[..n].chunks(16) {
                            let hex: Vec<String> =
                                chunk.iter().map(|b| format!("{b:02x}")).collect();
                            println!("   {}", hex.join(" "));
                        }
                    }
                    Err(e) => println!("   get_report_descriptor failed: {e}"),
                }
            }
            Err(e) => println!("   open failed: {e}"),
        }
        println!();
    }
    Ok(())
}
