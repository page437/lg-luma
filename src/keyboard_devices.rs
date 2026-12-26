//! Presence only: no input-device reads or grabs. Poll procfs and the helper's list off SDL.
use serde_json::Value;
use std::{
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

/// Written by `luma-helper gamepad-watch`: Bluetooth names, battery levels, other USB devices.
const LIST: &str = "/run/luma-devices.json";
const LIMIT: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Gamepad,
    Keyboard,
    Mouse,
    Audio,
    Camera,
    Printer,
    Bluetooth,
}

impl Kind {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Gamepad => "gaming",
            Self::Keyboard => "keyboard",
            Self::Mouse => "mouse",
            Self::Audio => "headphones",
            Self::Camera => "camera",
            Self::Printer => "printer",
            Self::Bluetooth => "bluetooth",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub kind: Kind,
    pub battery: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub keyboard: bool,
    pub devices: Vec<Device>,
}

/// The kernel bitmap behind one prefix, lowest word first.
struct Bits(Vec<u64>, usize);

impl Bits {
    fn read(device: &str, prefix: &str) -> Self {
        let bits = device
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .unwrap_or_default();
        let width = if bits.split_whitespace().any(|word| word.len() > 8) {
            64
        } else {
            32
        };
        let words = bits
            .split_whitespace()
            .rev()
            .map(|word| u64::from_str_radix(word, 16).unwrap_or(0))
            .collect();
        Self(words, width)
    }

    fn has(&self, bit: usize) -> bool {
        self.0
            .get(bit / self.1)
            .is_some_and(|word| word & (1u64 << (bit % self.1)) != 0)
    }
}

/// Where a device the user connected is attached: its Bluetooth address or USB port. The TV's
/// own remote inputs have none. Several interfaces of one USB device share it.
fn attached(device: &str) -> Option<String> {
    let bus = |id: &str| device.lines().any(|line| line.starts_with(id));
    let phys = device
        .lines()
        .find_map(|line| line.strip_prefix("P: Phys="))
        .unwrap_or_default()
        .trim();
    if bus("I: Bus=0005 ") {
        Some(phys.to_ascii_lowercase())
    } else if bus("I: Bus=0003 ") && phys.starts_with("usb-") {
        Some(phys.split("/input").next().unwrap_or(phys).into())
    } else {
        None
    }
}

fn kind(device: &str) -> Option<Kind> {
    let keys = Bits::read(device, "B: KEY=");
    // Linux KEY_A/E/Z, Space and Enter distinguish full keyboards from the
    // remote, mice and consumer/media-control interfaces on composite HIDs.
    if [30, 18, 44, 57, 28].into_iter().all(|key| keys.has(key)) {
        return Some(Kind::Keyboard);
    }
    // BTN_SOUTH or BTN_TRIGGER, and BTN_LEFT with both relative axes.
    if keys.has(304) || keys.has(288) {
        return Some(Kind::Gamepad);
    }
    let axes = Bits::read(device, "B: REL=");
    (keys.has(272) && axes.has(0) && axes.has(1)).then_some(Kind::Mouse)
}

#[cfg(test)]
pub fn has_keyboard(devices: &str) -> bool {
    snapshot(devices, &Value::Null).keyboard
}

fn snapshot(inputs: &str, list: &Value) -> Snapshot {
    let mut found: Vec<(String, Kind)> = inputs
        .split("\n\n")
        .filter_map(|device| Some((attached(device)?, kind(device)?)))
        .collect();
    found.sort();
    found.dedup();
    let keyboard = found.iter().any(|(_, kind)| *kind == Kind::Keyboard);
    let bluetooth = list["bluetooth"].as_array().map_or(&[][..], Vec::as_slice);
    let battery = |entry: &Value| {
        entry["battery"]
            .as_u64()
            .and_then(|level| u8::try_from(level).ok())
            .filter(|level| *level <= 100)
    };
    let mut devices: Vec<_> = found
        .iter()
        .map(|(place, kind)| Device {
            kind: *kind,
            battery: bluetooth
                .iter()
                .find(|entry| entry["address"] == **place)
                .and_then(battery),
        })
        .collect();
    // Everything that is no input device: headphones, or a phone.
    devices.extend(
        bluetooth
            .iter()
            .filter(|entry| !found.iter().any(|(place, _)| entry["address"] == **place))
            .map(|entry| Device {
                kind: if entry["kind"] == "audio" {
                    Kind::Audio
                } else {
                    Kind::Bluetooth
                },
                battery: battery(entry),
            }),
    );
    devices.extend(
        list["usb"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|kind| {
                Some(Device {
                    kind: match kind.as_str()? {
                        "audio" => Kind::Audio,
                        "camera" => Kind::Camera,
                        "printer" => Kind::Printer,
                        _ => return None,
                    },
                    battery: None,
                })
            }),
    );
    devices.sort_by_key(|device| device.kind);
    devices.truncate(LIMIT);
    Snapshot { keyboard, devices }
}

fn read() -> Snapshot {
    let inputs = std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default();
    let list = std::fs::read(LIST)
        .ok()
        .filter(|bytes| bytes.len() <= 64 * 1024)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    snapshot(&inputs, &list)
}

pub struct Devices {
    receiver: Receiver<Snapshot>,
    stop: Sender<()>,
}

impl Devices {
    pub fn new(webos: bool) -> Self {
        let (sender, receiver) = mpsc::channel();
        let (stop, shutdown) = mpsc::channel();
        if webos {
            let _ = std::thread::Builder::new()
                .name("luma-keyboards".into())
                .spawn(move || {
                    let mut previous = None;
                    loop {
                        let now = read();
                        if previous.as_ref() != Some(&now) {
                            if sender.send(now.clone()).is_err() {
                                break;
                            }
                            previous = Some(now);
                        }
                        if !matches!(
                            shutdown.recv_timeout(Duration::from_secs(2)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            break;
                        }
                    }
                });
        } else if let Some(list) = std::env::var_os("LUMA_PREVIEW_DEVICES") {
            // Offline preview only: the two files of a TV, separated by a line "---".
            let text = std::fs::read_to_string(list).unwrap_or_default();
            let (inputs, list) = text.split_once("\n---\n").unwrap_or((&text, ""));
            let _ = sender.send(snapshot(
                inputs,
                &serde_json::from_str(list).unwrap_or_default(),
            ));
        }
        Self { receiver, stop }
    }

    pub fn latest(&self) -> Option<Snapshot> {
        self.receiver.try_iter().last()
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PAD: &str = "I: Bus=0005 Vendor=18d1 Product=9400 Version=0111\nN: Name=\"Pad\"\nP: Phys=F4:34:C7:00:00:01\nB: EV=1b\nB: KEY=7fdb0000 0 0 0 0 0 0 0 0 0\n";
    const REMOTE: &str = "I: Bus=0003 Vendor=0000\nN: Name=\"LGE M-RCU\"\nP: Phys=\nB: KEY=ffff0000 0 0 0 0 0 0 0 0\nB: REL=3\n";
    const MOUSE: &str = "I: Bus=0003 Vendor=046d\nP: Phys=usb-xhci-1/input1\nB: KEY=70000 0 0 0 0 0 0 0 0\nB: REL=103\n";
    const KEYS: &str = "I: Bus=0003 Vendor=046d\nP: Phys=usb-xhci-1/input0\nB: KEY=10000 7 ff9f207a c14057ff febeffdf ffefffff ffffffff fffffffe\n";

    #[test]
    fn shows_what_the_user_connected_with_its_battery() {
        let inputs = [REMOTE, MOUSE, PAD, KEYS, KEYS].join("\n");
        let list = json!({
            "bluetooth":[
                {"address":"f4:34:c7:00:00:01", "kind":"bluetooth", "battery":36},
                {"address":"02:00:00:00:00:02", "kind":"audio", "battery":null},
                {"address":"02:00:00:00:00:03", "kind":"bluetooth", "battery":200},
            ],
            "usb":["camera", "unknown", 7],
        });
        let shown = |snapshot: Snapshot| -> Vec<_> {
            snapshot
                .devices
                .into_iter()
                .map(|d| (d.kind, d.battery))
                .collect()
        };
        assert_eq!(
            shown(snapshot(&inputs, &list)),
            [
                (Kind::Gamepad, Some(36)),
                (Kind::Keyboard, None),
                (Kind::Mouse, None),
                (Kind::Audio, None),
                (Kind::Camera, None),
                (Kind::Bluetooth, None),
            ]
        );
        assert!(snapshot(&inputs, &list).keyboard);
        // Without the helper's list the input devices still show.
        assert_eq!(shown(snapshot(PAD, &Value::Null)), [(Kind::Gamepad, None)]);
        assert_eq!(snapshot(REMOTE, &json!([])), Snapshot::default());
    }
}
