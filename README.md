<div align="center">

# AK820 Pro Modder

**Open-source, Windows-native control software for the Epomaker / Ajazz AK820 Pro mechanical keyboard.**

A clean replacement for the official AJAZZ tool — transparent, scriptable, and MIT-licensed.

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Status: Beta](https://img.shields.io/badge/status-beta-orange.svg)](#status)
[![Built with Tauri](https://img.shields.io/badge/built%20with-Tauri%202-24C8DB)](https://tauri.app)
[![Rust](https://img.shields.io/badge/rust-1.82%2B-orange)](https://www.rust-lang.org)
[![Windows](https://img.shields.io/badge/Windows-10%2B-blue)](#install)

</div>

---

## Why

The official Epomaker / Ajazz driver is closed-source, bloated, and hard to script. This project reverse-engineers the wire protocol against the official online driver and re-implements the core feature surface in a clean, native, open stack.

| | Official AJAZZ tool | **AK820 Pro Modder** |
|---|---|---|
| Open source | ❌ | ✅ MIT |
| CLI / scripting | ❌ | ✅ `ak820` headless binary |
| Transparent protocol | ❌ closed | ✅ [`docs/PROTOCOL.md`](docs/PROTOCOL.md) — every byte documented |
| 20 lighting modes | ✅ | ✅ |
| Per-key RGB | ✅ | ✅ click-to-paint surface |
| Keymap remap | ✅ | ✅ base + Fn layer + factory-default reset |
| Macro recorder | ✅ | ✅ live capture in the app |
| TFT image upload | ✅ | ✅ presets, custom PNG/JPEG/GIF, factory reset |
| Now-Playing on the TFT | ❌ | ✅ album art + track + progress bar from Spotify / YouTube / any media app, keeps running from the tray |
| Knob remapping | ✅ | ✅ dedicated control in the Keymap view |
| Cross-platform builds | ❌ Windows only | 🛣 macOS + Linux on the roadmap |

## Status

**Version 0.7.0-beta.** Lighting (including per-key paint), keymap (with factory-default reset and knob control), macros, system settings, and TFT display management are implemented and exercised on the AK820 Pro running firmware 1.07 (**ISO-DE** German QWERTZ layout). CI builds unsigned **MSI** and **NSIS** Windows installers on every push to `main`. See the [Roadmap](#roadmap) for what's next.

> ⚠️ **Layout scope.** This build targets the AK820 Pro **ISO-DE** variant only. The wire protocol is layout-agnostic — lighting, system, per-key RGB, and TFT paths work on every AK820 Pro variant — but the on-screen keyboard surface in the Keymap view will mislabel keys on ANSI, ISO-FR, ISO-ES, ISO-UK, or JIS hardware.

> ⚠️ Beta software. Read-only paths are safe; write paths have been used extensively on a single physical device without bricking, but there are no warranties. The keyboard's hidden bootloader (under the spacebar, see hardware notes) is your rescue path if anything ever goes sideways.

## Quick start

### Install (Windows)

**From CI artefacts** (unsigned, for testing):

1. Open the latest [CI workflow run](https://github.com/wsclx/ak820pro-modder/actions) on `main`.
2. Download the `ak820pro-modder-windows-<sha>` artefact.
3. Run the `.msi` installer or the NSIS `*-setup.exe`.

**Build from source:**

```bash
# Prerequisites: Rust 1.82+, Node.js 20+, pnpm
git clone https://github.com/wsclx/ak820pro-modder.git
cd ak820pro-modder
pnpm install
pnpm tauri:build
```

Installers land in `target/release/bundle/msi/` and `target/release/bundle/nsis/`.

Signed releases will land on the [Releases](https://github.com/wsclx/ak820pro-modder/releases) page once the codesigning pipeline is wired up.

### macOS / Linux

The Rust protocol stack and Tauri shell compile on macOS and Linux, but **Windows is the only supported and CI-tested platform today**. To experiment on macOS:

```bash
pnpm install
pnpm tauri:build
open src-tauri/target/release/bundle/macos/*.app   # or the .dmg if produced
```

### CLI usage

```bash
cargo build -p ak820-cli --release
./target/release/ak820 list                  # enumerate every HID interface
./target/release/ak820 probe                 # open control endpoint, sanity check
./target/release/ak820 info                  # firmware + battery + profile
./target/release/ak820 lighting set --mode static --color FF00AA
./target/release/ak820 rgb fill --color 00FF80   # per-key static colour
./target/release/ak820 rgb rainbow               # 128-LED rainbow gradient
./target/release/ak820 macros list           # dump every stored macro
./target/release/ak820 tft solid --color FF0000  # solid-colour TFT frame
./target/release/ak820 hid-descriptors       # debug: report sizes per interface
```

Full CLI help is `ak820 --help`.

## Features

### Connectivity
- Live HID enumeration with usage-page highlighting — shows which interface accepts control commands (`0xFF68`)
- Background probe every 4 s with one-click force-reconnect after unplug/replug

### Lighting
- All 20 effect modes from the official driver (static, breathing, spectrum, ripples, flowing, …)
- RGB picker with HSL preview
- Dual-tone secondary colour for the modes that support it
- Brightness + speed 0–5
- Direction (left / right / up / down) where the mode honours it
- Live apply with debounce; toggle to manual mode for slower-feedback tweaks

### Keymap & layers
- Visual ISO-DE keyboard surface, resizable via window drag (CSS `transform: scale()` for pixel-perfect re-render)
- Click any key → pick a new action → save writes both base + Fn layers atomically
- **Knob control** — remap the rotary encoder independently of the key matrix
- 128 slots, every keystroke type covered: HID keyboard, consumer (media), mouse, layer toggle, macro trigger, raw-passthrough for unknown classes
- Factory-default reset for both base and Fn layers

### Macros
- Record macros directly in the app — every `keydown` / `keyup` becomes a wire event with millisecond delays
- Up to 100 slots × 320 bytes (~79 actions per macro)
- Two-phase atomic commit so a partial write can't leave the keyboard in a weird state
- Assignable to any key from the **Macros** action group in the keymap picker

### System
- Firmware version + battery level + charge state + active profile slot
- Sleep-timer presets (never / 1m / 5m / 10m / 15m / 30m)
- Live device info read-back after every write to confirm the keyboard actually accepted what we sent

### Per-key RGB
- Click-to-paint surface that mirrors the ISO-DE keyboard layout
- Brush palette + Fill-all / Clear-all helpers
- Auto-apply with 120 ms debounce so painting feels real-time on the hardware
- Hidden under the Lighting view's `custom` effect mode (`SET_LED_EFFECT` with mode byte `0x80`)

### TFT Display
- Dedicated tab with built-in preset animations (clock, weather, system stats, …)
- Custom image upload — PNG, JPEG, or GIF with fill / contain / stretch fit modes
- Factory-default restore to the firmware's stock animation
- CLI smoke tests (`ak820 tft solid`, `ak820 tft cycle`, `ak820 tft select-index`) for headless verification

### Theming
- Dark + Light themes, both with foreground contrast above WCAG AA on every text-on-surface combination (primaries hit AAA)
- System-pref aware on first launch (`prefers-color-scheme`)
- Manual toggle in the sidebar footer · persisted to `localStorage`
- Driven by CSS custom properties under `data-theme="dark|light"` on `<html>`

### Coming next
See the [Roadmap](#roadmap) section and the [`docs/HANDOFF.md`](docs/HANDOFF.md) file for the engineering trail.

## Architecture

```
ak820pro-modder/
├── crates/
│   ├── ak820-protocol/      Pure-Rust library — HID framing, command encoders/decoders
│   │   └── src/commands/    One module per feature family (lighting, keymap, macros, tft, …)
│   └── ak820-cli/           `ak820` headless binary (scripting + RE / smoke tests)
├── src-tauri/               Tauri 2 shell — async commands marshal between UI and protocol crate
├── src/                     React 19 + TypeScript + Tailwind 3 frontend
│   ├── views/               One file per top-level tab (Connect, Lighting, Keymap, Macros, TFT, System)
│   ├── components/          Shared UI primitives (Card, Button, Slider, …)
│   └── data/                Static layout descriptors + curated action catalogues
├── docs/
│   ├── PROTOCOL.md          Living byte-level wire documentation
│   ├── ARCHITECTURE.md      High-level design + tech stack rationale
│   ├── HANDOFF.md           Engineering handoff: foot-guns, decisions, debug trail
│   └── reverse-engineering/ Scraped vendor bundles + USB pcap captures (gitignored)
└── tests/                   Hardware-in-the-loop fixtures (gitignored)
```

[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) explains why Tauri + Rust over Electron / PyQt / WebHID.

## Hardware reference

| Component | Part | Notes |
|---|---|---|
| Main MCU | HFD80CP100 (Sonix SN32F299 clone) | 6 × 15 key matrix |
| Wireless | WCH CH582F | BLE 5.1 + 2.4 GHz, I²C to MCU |
| Flash | PY25Q128HA | 16 MB SPI — firmware + configs + GIF frames |
| Display | NFP085B-10AF, 0.85″ 128 × 128 | GC9107 controller, SPI |
| Bootloader | Hidden pins under spacebar | ISP-mode VID/PID `0x0C45 / 0x7140` |
| Operating VID/PID | `0x0C45 / 0x8009` (wired + 2.4 GHz) | `0xFEFE` for BT, control on HID interface 2 (`usage_page 0xFF68`) |
| **Tested layout** | **ISO-DE** (German QWERTZ) | The wire protocol is layout-agnostic; only the rendered keyboard surface in the Keymap view is layout-specific. |

Credit to the [fpb/ajazz-ak820-pro](https://github.com/fpb/ajazz-ak820-pro) hardware-doc project for the early MCU / wireless / flash identification — see [Acknowledgements](#acknowledgements).

## Roadmap

| Phase | Status | Description |
|---|---|---|
| 0 — Foundation | ✅ | Tauri shell, workspace, HID transport, probe handshake |
| 1 — Lighting | ✅ | 20 modes + secondary colour + brightness / speed / direction |
| 2 — System | ✅ | Device info, battery, sleep timer, profile, game-mode |
| 3 — Keymap | ✅ | Base + Fn layer editor, visual ISO-DE surface, 128-slot round-trip, factory-default reset, knob remapping |
| 4 — Macros | ✅ | Recorder, editor, ActionCatalog integration, hardware-verified |
| 5a — Per-key RGB | ✅ | Protocol + CLI + click-to-paint UI in the Lighting view |
| 5b — TFT display | ✅ | Protocol + CLI + in-app UI (presets, custom upload, factory reset) |
| 6 — Windows CI | ✅ | GitHub Actions on `windows-latest` — fmt, clippy, test, MSI + NSIS bundle artefacts |
| 7 — Multi-layout | 🛣 | ANSI, ISO-UK, ISO-ES, ISO-FR variants with a sidebar layout picker. JIS deferred — needs hardware verification. |
| 8 — Cross-platform | 🛣 | macOS + Linux signed builds, parity testing |

## Contributing

This is an open project. We need:

- 🧪 **Hardware testers** — especially on **non-ISO-DE** AK820 Pro variants. The wire protocol still works (lighting, system, per-key RGB, TFT), but the Keymap surface will be mislabelled until multi-layout support lands.
- 🕵️ **Reverse engineers** — USB pcap captures of the official Windows tool doing specific actions we haven't fully decoded yet.
- 🦀 **Rust developers** — protocol modules, error handling, additional decoders.
- ⚛️ **Frontend developers** — polish, accessibility, new views.
- 📝 **Docs writers** — better install instructions per platform.

Read [`CONTRIBUTING.md`](CONTRIBUTING.md) before opening a PR. Issues are open — see the [issue templates](.github/ISSUE_TEMPLATE) for the kind of structured info that makes a bug report or protocol finding actually actionable.

By contributing you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Security

Hardware control surfaces are inherently risky. Read [`SECURITY.md`](SECURITY.md) for our disclosure policy and the rescue procedures (ISP bootloader, factory reset over HID).

## Acknowledgements

- [@gohv](https://github.com/gohv) — [EPOMAKER-Ajazz-AK820-Pro](https://github.com/gohv/EPOMAKER-Ajazz-AK820-Pro) for the original Linux Rust port. Inspired this project's architecture; its lighting findings turned out to be wrong on macOS (the official online driver uses a different wire format) but the encoder skeleton was a useful starting point.
- [@TaxMachine](https://github.com/TaxMachine) — [ajazz-keyboard-software-linux](https://github.com/TaxMachine/ajazz-keyboard-software-linux) for the C++ pcap-parser approach and continued protocol RE.
- [@fpb](https://github.com/fpb) — [ajazz-ak820-pro](https://github.com/fpb/ajazz-ak820-pro) for hardware identification (MCU, wireless chip, flash, display).
- The [SonixQMK](https://github.com/SonixQMK) project — keeping a path open to eventual QMK firmware support for the SN32F299 family.

## License

[MIT](LICENSE) © wsclx

---

<sub>v0.7.0-beta · made with ❤️ for the mechanical-keyboard community · open issues / PRs at [github.com/wsclx/ak820pro-modder](https://github.com/wsclx/ak820pro-modder)</sub>
