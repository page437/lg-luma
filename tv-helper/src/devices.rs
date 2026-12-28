//! What Home cannot see by itself about connected devices: Bluetooth names and battery levels,
//! and USB devices other than storage and input. Home reads one small file.
use crate::{
    Result,
    gamepad::{Events, SERVICE},
    system::{self, System},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::Path,
    time::{Duration, Instant},
};

const CONNECT: &str = "luna://com.webos.service.bluetooth2/gatt/connect";
pub const FILE: &str = "/run/luma-devices.json";
const AGAIN: Duration = Duration::from_secs(600);
const RETRY: Duration = Duration::from_secs(60);
/// LG's Bluetooth service keeps a socket open for every failed read, up to 1024. Then it
/// answers nobody any more, until the TV restarts. So a device that does not tell its level is asked
/// only a few times per connection.
const FAILURES: u32 = 3;
const ANSWER: Duration = Duration::from_secs(8);
const LIMIT: usize = 16;

struct Bluetooth {
    address: String,
    name: String,
    kind: &'static str,
    gatt: bool,
}

/// An own GATT connection with its client number. The service allows a device only one such
/// connection while it is there: once closed, the next is refused as "Already connected" until
/// the device itself comes back. So it stays open as long as the device does.
struct Link {
    _events: Events,
    client: String,
}

impl Link {
    fn open(address: &str) -> Option<Self> {
        let payload = json!({"address":address, "subscribe":true});
        let (events, replies) = Events::open(CONNECT, &payload).ok()?;
        let reply = replies.recv_timeout(ANSWER).ok()?;
        Some(Self {
            _events: events,
            client: client(&reply)?,
        })
    }
}

fn client(reply: &Value) -> Option<String> {
    // The service crashes on a client number that is none.
    let client = reply["clientId"].as_str()?;
    let number = !client.is_empty() && client.bytes().all(|b| b.is_ascii_digit());
    (reply["returnValue"] == true && number).then(|| client.to_owned())
}

#[derive(Default)]
pub struct List {
    bluetooth: Vec<Bluetooth>,
    /// The last known level and when to ask again.
    batteries: HashMap<String, (Option<u8>, Instant)>,
    /// Failed reads in a row.
    failures: HashMap<String, u32>,
    links: HashMap<String, Link>,
    published: Option<Value>,
}

fn connected(reply: &Value) -> Option<Vec<Bluetooth>> {
    let devices = reply["devices"].as_array()?.iter().filter_map(|device| {
        let profiles: Vec<_> = device["connectedProfiles"]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let address = device["address"].as_str()?.to_ascii_lowercase();
        let plain = address.len() == 17
            && address.bytes().enumerate().all(|(i, b)| {
                if i % 3 == 2 {
                    b == b':'
                } else {
                    b.is_ascii_hexdigit()
                }
            });
        if device["paired"] != true || profiles.is_empty() || !plain {
            return None;
        }
        let major = device["classOfDevice"].as_u64().unwrap_or(0) >> 8 & 0x1f;
        let audio = major == 4 || profiles.iter().any(|p| matches!(*p, "a2dp" | "hfp"));
        Some(Bluetooth {
            address,
            name: device["name"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect(),
            kind: if audio { "audio" } else { "bluetooth" },
            gatt: profiles.contains(&"gatt"),
        })
    });
    Some(devices.take(LIMIT).collect())
}

/// Storage already stands among the inputs, and keyboards, mice and controllers report as
/// input devices. LG's own built-in radio and the hubs are nothing the user connected.
fn usb(sys: &impl System) -> Vec<&'static str> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(sys.path(Path::new("/sys/bus/usb/devices"))) else {
        return found;
    };
    let text = |path: &Path| fs::read_to_string(path).unwrap_or_default();
    let mut devices: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    devices.sort();
    for device in &devices {
        let vendor = text(&device.join("idVendor"));
        if vendor.is_empty() || vendor.trim() == "043e" {
            continue;
        }
        let name = device.file_name().unwrap_or_default().to_string_lossy();
        let interfaces: Vec<_> = devices
            .iter()
            .filter(|path| {
                path.file_name()
                    .and_then(|other| other.to_str())
                    .and_then(|other| other.strip_prefix(&*name))
                    .is_some_and(|rest| rest.starts_with(':'))
            })
            .map(|path| text(&path.join("bInterfaceClass")).trim().to_owned())
            .collect();
        let has = |class: &str| interfaces.iter().any(|c| c == class);
        // A webcam also has a microphone, and a controller may have a headset socket.
        if has("0e") || has("06") {
            found.push("camera");
        } else if has("07") {
            found.push("printer");
        } else if has("01") && !has("03") {
            found.push("audio");
        }
    }
    found.truncate(LIMIT);
    found
}

/// After a cold boot the service may know a connected device without its GATT services, and
/// refuses every read until someone asks it to load them. Left alone once they are there.
fn load_services(address: &str, call: impl Fn(&str, &Value) -> Result<Value>, wait: impl Fn()) {
    let device = json!({"address":address});
    let missing = call("gatt/getServices", &device)
        .is_ok_and(|reply| reply["services"].as_array().is_some_and(Vec::is_empty));
    if missing && call("gatt/discoverServices", &device).is_ok() {
        wait();
    }
}

fn battery(address: &str, client: &str, call: impl Fn(&Value) -> Result<Value>) -> Option<u8> {
    let uuid = |short: &str| format!("0000{short}-0000-1000-8000-00805f9b34fb");
    let reply = call(&json!({
        "clientId": client,
        "service": uuid("180f"),
        "characteristics": [uuid("2a19")],
    }))
    .ok()?;
    let own = reply["address"]
        .as_str()
        .is_some_and(|a| a.eq_ignore_ascii_case(address));
    level(&reply).filter(|_| own)
}

fn level(reply: &Value) -> Option<u8> {
    if reply["returnValue"] != true {
        return None;
    }
    let level = reply["values"][0]["value"]["bytes"][0].as_u64()?;
    u8::try_from(level).ok().filter(|level| *level <= 100)
}

impl List {
    pub fn update(&mut self, reply: &Value) {
        let Some(devices) = connected(reply) else {
            return;
        };
        self.bluetooth = devices;
        self.batteries
            .retain(|address, _| self.bluetooth.iter().any(|d| d.address == *address));
        self.failures
            .retain(|address, _| self.bluetooth.iter().any(|d| d.address == *address));
        self.links
            .retain(|address, _| self.bluetooth.iter().any(|d| d.address == *address));
    }

    pub fn read_batteries(&mut self, sys: &impl System) {
        let mut links = std::mem::take(&mut self.links);
        self.read_with(Instant::now(), |address| {
            if !links.contains_key(address) {
                links.insert(address.to_owned(), Link::open(address)?);
            }
            load_services(
                address,
                |method, payload| system::luna(sys, SERVICE, method, payload),
                || std::thread::sleep(Duration::from_secs(2)),
            );
            battery(address, &links[address].client, |payload| {
                system::luna(sys, SERVICE, "gatt/readCharacteristicValues", payload)
            })
        });
        self.links = links;
    }

    /// On connection, then every ten minutes. A failed read keeps the last level and is
    /// repeated sooner, but not for ever.
    fn read_with(&mut self, now: Instant, mut read: impl FnMut(&str) -> Option<u8>) {
        for device in self.bluetooth.iter().filter(|device| device.gatt) {
            let known = self.batteries.get(&device.address).copied();
            let failures = self.failures.entry(device.address.clone()).or_default();
            if *failures >= FAILURES || known.is_some_and(|(_, next)| now < next) {
                continue;
            }
            let level = read(&device.address);
            *failures = if level.is_some() { 0 } else { *failures + 1 };
            let next = now + if level.is_some() { AGAIN } else { RETRY };
            let level = level.or(known.and_then(|(level, _)| level));
            self.batteries.insert(device.address.clone(), (level, next));
        }
    }

    pub fn publish(&mut self, sys: &impl System) -> Result<()> {
        let bluetooth: Vec<_> = self
            .bluetooth
            .iter()
            .map(|device| {
                json!({
                    "address": device.address,
                    "name": device.name,
                    "kind": device.kind,
                    "battery": self.batteries.get(&device.address).and_then(|(level, _)| *level),
                })
            })
            .collect();
        let list = json!({"bluetooth":bluetooth, "usb":usb(sys)});
        if self.published.as_ref() != Some(&list) {
            // Home may run as another user, whatever umask this process inherited.
            system::write_home_asset(sys, FILE, list.to_string().as_bytes())?;
            self.published = Some(list);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, path::PathBuf};

    struct Host(PathBuf);

    impl System for Host {
        fn path(&self, path: &Path) -> PathBuf {
            self.0.join(path.strip_prefix("/").unwrap())
        }
        fn run(&self, _: &str, _: &[String], _: Duration, _: usize) -> Result<system::Output> {
            unreachable!()
        }
        fn terminate(&self, _: u32) -> Result<()> {
            unreachable!()
        }
        fn uid(&self) -> u32 {
            0
        }
    }

    fn status(profiles: Value) -> Value {
        json!({"devices":[
            {"name":"Pad", "address":"F4:34:C7:00:00:01", "paired":true,
             "connectedProfiles":profiles, "classOfDevice":1288},
            {"name":"Kopfhörer", "address":"02:00:00:00:00:02", "paired":true,
             "connectedProfiles":["a2dp"], "classOfDevice":0},
            {"name":"Aus", "address":"02:00:00:00:00:03", "paired":true, "connectedProfiles":[]},
            {"name":"Fremd", "address":"02:00:00:00:00:04", "paired":false,
             "connectedProfiles":["gatt"]},
            {"name":"Kaputt", "address":"../../../../etc/x", "paired":true,
             "connectedProfiles":["gatt"]},
        ]})
    }

    #[test]
    fn batteries_are_read_on_connection_and_then_rarely() {
        let mut list = List::default();
        let reads = Cell::new(0);
        let read = |level: Option<u8>| {
            let reads = &reads;
            move |address: &str| {
                assert_eq!(address, "f4:34:c7:00:00:01", "only a GATT device");
                reads.set(reads.get() + 1);
                level
            }
        };
        let start = Instant::now();
        list.update(&status(json!(["gatt", "hid"])));
        list.read_with(start, read(Some(36)));
        list.read_with(start + AGAIN / 2, read(Some(1)));
        assert_eq!(reads.get(), 1);
        list.read_with(start + AGAIN, read(None));
        assert_eq!(reads.get(), 2);
        let level = |list: &List| list.batteries.get("f4:34:c7:00:00:01").map(|b| b.0);
        assert_eq!(
            level(&list),
            Some(Some(36)),
            "a failed read keeps the level"
        );
        list.read_with(start + AGAIN + RETRY, read(Some(35)));
        assert_eq!(level(&list), Some(Some(35)), "and is repeated soon");
        list.update(&json!({"returnValue":false}));
        assert_eq!(level(&list), Some(Some(35)));
        list.update(&status(json!([])));
        assert_eq!(level(&list), None, "forgotten once it is gone");
    }

    #[test]
    fn a_device_without_a_level_is_not_asked_for_ever() {
        let mut list = List::default();
        let reads = Cell::new(0);
        let start = Instant::now();
        let ask = |list: &mut List, minutes: std::ops::Range<u32>| {
            for minute in minutes {
                list.read_with(start + RETRY * minute, |_| {
                    reads.set(reads.get() + 1);
                    None
                });
            }
            reads.replace(0)
        };
        list.update(&status(json!(["gatt", "hid"])));
        assert_eq!(ask(&mut list, 0..600), FAILURES);
        // Switched off and on again: worth another try.
        list.update(&status(json!([])));
        list.update(&status(json!(["gatt", "hid"])));
        assert_eq!(ask(&mut list, 600..1200), FAILURES);
    }

    #[test]
    fn only_a_plausible_level_counts() {
        let reply =
            |bytes: Value| json!({"returnValue":true, "values":[{"value":{"bytes":bytes}}]});
        assert_eq!(level(&reply(json!([36]))), Some(36));
        assert_eq!(level(&reply(json!([255]))), None);
        assert_eq!(level(&reply(json!([]))), None);
        assert_eq!(level(&json!({})), None);
    }

    #[test]
    fn a_battery_belongs_to_the_device_that_answers() {
        let service = |payload: &Value| {
            assert_eq!(payload["clientId"], "004");
            Ok(json!({"returnValue":true, "address":"F4:34:C7:00:00:01",
                "values":[{"value":{"bytes":[31]}}]}))
        };
        assert_eq!(battery("f4:34:c7:00:00:01", "004", service), Some(31));
        assert_eq!(battery("02:00:00:00:00:09", "004", service), None);
        let refused = |_: &Value| Ok(json!({"returnValue":false, "errorCode":173}));
        assert_eq!(battery("f4:34:c7:00:00:01", "004", refused), None);
    }

    #[test]
    fn missing_services_are_loaded_once_before_a_read() {
        for (services, expected) in [
            (
                json!([]),
                vec!["gatt/getServices", "gatt/discoverServices", "wait"],
            ),
            (json!([{"service":"180f"}]), vec!["gatt/getServices"]),
            (Value::Null, vec!["gatt/getServices"]),
        ] {
            let calls = std::cell::RefCell::new(Vec::new());
            load_services(
                "f4:34:c7:00:00:01",
                |method, payload| {
                    assert_eq!(payload["address"], "f4:34:c7:00:00:01");
                    calls.borrow_mut().push(method.to_owned());
                    Ok(json!({"returnValue":true, "services":services}))
                },
                || calls.borrow_mut().push("wait".into()),
            );
            assert_eq!(*calls.borrow(), expected);
        }
    }

    #[test]
    fn only_a_number_is_used_as_client() {
        let reply = |id: &str| json!({"returnValue":true, "clientId":id});
        assert_eq!(client(&reply("004")).as_deref(), Some("004"));
        assert_eq!(client(&reply("")), None);
        assert_eq!(client(&reply("x4")), None);
        let refused = json!({"errorCode":131, "returnValue":false});
        assert_eq!(client(&refused), None);
    }

    #[test]
    fn publishes_connected_devices_without_builtin_hardware() {
        let root = std::env::temp_dir().join(format!("luma-devices-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let host = Host(root.clone());
        fs::create_dir_all(root.join("run")).unwrap();
        let device = |name: &str, vendor: &str, classes: &[&str]| {
            let base = root.join("sys/bus/usb/devices");
            fs::create_dir_all(base.join(name)).unwrap();
            fs::write(base.join(name).join("idVendor"), format!("{vendor}\n")).unwrap();
            for (i, class) in classes.iter().enumerate() {
                let interface = base.join(format!("{name}:1.{i}"));
                fs::create_dir_all(&interface).unwrap();
                fs::write(interface.join("bInterfaceClass"), format!("{class}\n")).unwrap();
            }
        };
        device("usb1", "1d6b", &["09"]);
        device("3-1", "043e", &["e0", "ff"]);
        device("1-1", "046d", &["0e", "0e", "01"]);
        device("1-1.4", "046d", &["01", "01"]);
        device("1-2", "0781", &["08"]);
        device("1-3", "18d1", &["03", "01"]);
        let mut list = List::default();
        list.update(&status(json!(["gatt", "hid"])));
        list.read_with(Instant::now(), |_| Some(36));
        list.publish(&host).unwrap();
        let written: Value =
            serde_json::from_slice(&fs::read(host.path(Path::new(FILE))).unwrap()).unwrap();
        assert_eq!(
            written,
            json!({
                "bluetooth":[
                    {"address":"f4:34:c7:00:00:01", "name":"Pad", "kind":"bluetooth", "battery":36},
                    {"address":"02:00:00:00:00:02", "name":"Kopfhörer", "kind":"audio", "battery":null},
                ],
                "usb":["camera", "audio"],
            })
        );
        fs::remove_file(host.path(Path::new(FILE))).unwrap();
        list.publish(&host).unwrap();
        assert!(
            !host.path(Path::new(FILE)).exists(),
            "unchanged: nothing to write"
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
