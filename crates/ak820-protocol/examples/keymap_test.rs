//! Hardware test: remap M → 'A' on the base layer via the public
//! Connection API, so the user can verify with a keypress.
//! Run with arg `revert` to write an all-default keymap instead.

use ak820_protocol::commands::keymap::{KeyAction, Keymap};
use ak820_protocol::Connection;

fn main() {
    let revert = std::env::args().nth(1).as_deref() == Some("revert");
    let conn = Connection::open_control().expect("open");
    let mut km = Keymap::decode(&[]); // all Default
    if !revert {
        // Mac slot 71 = M on ISO-DE; HID usage 4 = 'a'.
        km.slots[71] = KeyAction::Keyboard { usage: 4 };
    }
    conn.set_keymap(&km).expect("set_keymap");
    println!(
        "keymap written: {}",
        if revert { "all defaults" } else { "M -> 'a'" }
    );
}
