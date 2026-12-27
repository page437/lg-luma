//! Keep a Stadia controller usable after it reconnects over Bluetooth.
//!
//! On about every second connection the controller sends a "Service Changed" indication. LG's
//! Bluetooth stack then reads its services again and forgets to pass on the button reports, so
//! the TV shows it as connected while nothing reacts. The re-read rewrites the stack's service
//! cache, before or after the input device appears. A good connection leaves the cache alone,
//! so a cache newer than the last disconnection identifies the broken case without a key press.
//! Connecting again repairs it without pairing.
use crate::{
    Result, accepted,
    system::{self, System},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, SystemTime},
};

pub(crate) const SERVICE: &str = "com.webos.service.bluetooth2";
const CACHE: &str = "/mnt/lg/cmn_data/btsvc/bluedroid-mtk/rec/bluetooth";
const LOCK: &str = "/run/luma-gamepad.lock";
/// About every second try works, but seven bad ones in a row were seen too.
const TRIES: usize = 12;

/// Addresses of Stadia controllers in one status reply: paired ones, and those in use.
fn controllers(reply: &Value) -> Option<(HashSet<String>, HashSet<String>)> {
    let mut paired = HashSet::new();
    let mut connected = HashSet::new();
    for device in reply["devices"].as_array()? {
        let (Some(name), Some(address)) = (device["name"].as_str(), device["address"].as_str())
        else {
            continue;
        };
        let plain = address.len() == 17
            && address
                .split(':')
                .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
        if !plain || !name.starts_with("Stadia") || device["paired"] != true {
            continue;
        }
        let address = address.to_ascii_lowercase();
        if device["connectedProfiles"]
            .as_array()
            .is_some_and(|profiles| profiles.iter().any(|p| p == "hid"))
        {
            connected.insert(address.clone());
        }
        paired.insert(address);
    }
    Some((paired, connected))
}

/// Only a controller that was paired before: a new one is still being set up by the TV.
fn returned(
    before: Option<&(HashSet<String>, HashSet<String>)>,
    now: &(HashSet<String>, HashSet<String>),
) -> Vec<String> {
    now.1
        .iter()
        .filter(|a| before.is_none_or(|(paired, on)| paired.contains(*a) && !on.contains(*a)))
        .cloned()
        .collect()
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// When the kernel created this controller's input device.
fn created(sys: &impl System, address: &str) -> Option<SystemTime> {
    let wanted = format!("HID_PHYS={address}");
    fs::read_dir(sys.path(Path::new("/sys/class/hidraw")))
        .ok()?
        .flatten()
        .filter(|entry| {
            fs::read_to_string(entry.path().join("device/uevent"))
                .is_ok_and(|text| text.lines().any(|line| line.eq_ignore_ascii_case(&wanted)))
        })
        .filter_map(|entry| modified(&sys.path(&Path::new("/dev").join(entry.file_name()))))
        .max()
}

fn cache(sys: &impl System, address: &str) -> PathBuf {
    let name = format!("gatt_cache_{}", address.replace(':', ""));
    sys.path(&Path::new(CACHE).join(name))
}

/// Some(true) once the stack read the services again since the controller was last away. None
/// without an input device. If nobody saw it leave, its input device is the best reference.
fn silent(sys: &impl System, address: &str, away: Option<SystemTime>) -> Option<bool> {
    let created = created(sys, address)?;
    let away = away.map_or(created, whole_second);
    if created < away {
        // Left over from the connection before.
        return None;
    }
    Some(modified(&cache(sys, address)).is_some_and(|read| read >= away))
}

/// The TV's file system stores no fractions.
fn whole_second(time: SystemTime) -> SystemTime {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(time, |d| {
            SystemTime::UNIX_EPOCH + Duration::from_secs(d.as_secs())
        })
}

fn call(sys: &impl System, method: &str, address: &str) -> Result<()> {
    system::luna(sys, SERVICE, method, &json!({"address":address}))
        .and_then(accepted)
        .map(drop)
}

/// Returns the number of reconnects that were needed.
fn repair(
    sys: &impl System,
    address: &str,
    mut away: Option<SystemTime>,
    wait: impl Fn(u64),
) -> Result<usize> {
    // The TV can report the connection some seconds before the input device exists.
    for _ in 0..4 {
        if silent(sys, address, away).is_some() {
            break;
        }
        wait(2000);
    }
    for tries in 0..=TRIES {
        // The re-read starts right away and takes about two seconds.
        wait(3500);
        let mut state = silent(sys, address, away);
        if state == Some(false) {
            // A late re-read would look like a good connection until now.
            wait(3000);
            state = silent(sys, address, away);
        }
        match state {
            Some(true) if tries < TRIES => {}
            Some(true) => return Err("The controller stays silent".into()),
            Some(false) => return Ok(tries),
            // Disconnected below and not back yet: never leave it that way, ask again.
            None if tries > 0 && tries < TRIES => {
                let _ = call(sys, "hid/connect", address);
                continue;
            }
            // Switched off again, or no longer an input device.
            None => return Err("The controller is gone".into()),
        }
        away = Some(SystemTime::now());
        call(sys, "hid/disconnect", address)?;
        wait(1000);
        // A refused connection shows as a missing input device on the next round.
        let _ = call(sys, "hid/connect", address);
    }
    unreachable!("the last try returns")
}

/// One subscription. LG ends it with the process.
pub(crate) struct Events(Child);

impl Events {
    pub(crate) fn open(
        method: &str,
        payload: &Value,
    ) -> Result<(Self, mpsc::Receiver<(SystemTime, Value)>)> {
        let mut child = Command::new("/usr/bin/luna-send")
            .arg("-i")
            .arg(format!("luna://{SERVICE}/{method}"))
            .arg(payload.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let output = child.stdout.take().ok_or("No Bluetooth status")?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(|line| line.ok()) {
                if let Ok(value) = serde_json::from_str(&line)
                    && tx.send((SystemTime::now(), value)).is_err()
                {
                    break;
                }
            }
        });
        Ok((Self(child), rx))
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// An update or removal of Luma replaces this file; the next start brings the new version.
fn replaced() -> bool {
    fs::read_link("/proc/self/exe")
        .is_ok_and(|path| path.to_string_lossy().ends_with(" (deleted)") || !path.exists())
}

fn report(result: Result<usize>) -> String {
    let time = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    match result {
        Ok(tries) => format!("{time} connected, {tries} repairs"),
        Err(error) => format!("{time} {error}"),
    }
}

/// Runs until Luma is updated or removed. A second instance ends at once.
pub fn watch(sys: &impl System) -> Result<Value> {
    system::root(sys)?;
    let done = Ok(json!({"returnValue":true}));
    // Appending keeps the notes of the running instance when a second one starts.
    let lock = File::options()
        .create(true)
        .append(true)
        .open(sys.path(Path::new(LOCK)))
        .map_err(|e| e.to_string())?;
    if lock.try_lock().is_err() || !sys.path(Path::new(CACHE)).is_dir() {
        return done;
    }
    let mut before = None;
    let mut away = HashMap::new();
    let mut list = crate::devices::List::default();
    let _ = list.publish(sys);
    loop {
        if let Ok((_events, changes)) = Events::open("device/getStatus", &json!({"subscribe":true}))
        {
            loop {
                match changes.recv_timeout(Duration::from_secs(5)) {
                    Ok(first) => {
                        // Every state counts: a short absence may already be over again.
                        let mut back = Vec::new();
                        for (at, reply) in std::iter::once(first).chain(changes.try_iter()) {
                            list.update(&reply);
                            let Some(now) = controllers(&reply) else {
                                continue;
                            };
                            for address in now.0.difference(&now.1) {
                                away.insert(address.clone(), at);
                            }
                            back.extend(returned(before.as_ref(), &now));
                            before = Some(now);
                        }
                        let _ = list.publish(sys);
                        back.sort();
                        back.dedup();
                        for address in back {
                            list.release(&address);
                            let since = away.get(&address).copied();
                            let result = repair(sys, &address, since, |ms| {
                                thread::sleep(Duration::from_millis(ms));
                            });
                            // Kept with the lock, to see on the TV what happened.
                            let _ = writeln!(&lock, "{}", report(result));
                            // Changes during a repair are its own, up to the state it left.
                            for (_, reply) in changes.try_iter() {
                                list.update(&reply);
                                before = controllers(&reply).or(before);
                            }
                        }
                    }
                    // Quiet for a moment: nothing is connecting that a read could disturb.
                    Err(RecvTimeoutError::Timeout) => {
                        list.read_batteries(sys);
                        let _ = list.publish(sys);
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if replaced() {
                    let _ = system::remove(sys, crate::devices::FILE);
                    return done;
                }
            }
        }
        if replaced() {
            let _ = system::remove(sys, crate::devices::FILE);
            return done;
        }
        thread::sleep(Duration::from_secs(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const PAD: &str = "f4:34:c7:00:00:01";

    struct Host {
        root: PathBuf,
        /// Whether each following connection makes the TV read the services again. None: it fails.
        rereads: RefCell<Vec<Option<bool>>>,
        calls: RefCell<Vec<String>>,
    }

    impl Host {
        fn connect(&self, reread: bool) {
            let at = SystemTime::now();
            let touch = |path: PathBuf, time| {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                let file = File::create(path).unwrap();
                file.set_modified(time).unwrap();
            };
            let uevent = self.root.join("sys/class/hidraw/hidraw0/device/uevent");
            touch(uevent.clone(), at);
            fs::write(
                uevent,
                format!("HID_NAME=x\nHID_PHYS={}\n", PAD.to_uppercase()),
            )
            .unwrap();
            touch(self.root.join("dev/hidraw0"), at);
            let second = Duration::from_secs(1);
            touch(
                cache(self, PAD),
                if reread { at + second } else { at - second },
            );
        }
    }

    impl System for Host {
        fn path(&self, path: &Path) -> PathBuf {
            self.root.join(path.strip_prefix("/").unwrap())
        }
        fn run(&self, _: &str, args: &[String], _: Duration, _: usize) -> Result<system::Output> {
            let call = args.join(" ");
            let mut accepted = true;
            if call.contains("hid/disconnect") {
                fs::remove_dir_all(self.root.join("sys/class/hidraw/hidraw0")).unwrap();
            } else if call.contains("hid/connect") {
                match self.rereads.borrow_mut().remove(0) {
                    Some(reread) => self.connect(reread),
                    None => accepted = false,
                }
            }
            self.calls.borrow_mut().push(call);
            Ok(system::Output {
                stdout: json!({"returnValue":accepted}).to_string().into_bytes(),
                stderr: Vec::new(),
                success: true,
            })
        }
        fn terminate(&self, _: u32) -> Result<()> {
            unreachable!()
        }
        fn uid(&self) -> u32 {
            0
        }
    }

    fn host(name: &str, first: bool, rereads: &[bool]) -> Host {
        let root = std::env::temp_dir().join(format!("luma-pad-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let host = Host {
            root,
            rereads: RefCell::new(rereads.iter().copied().map(Some).collect()),
            calls: RefCell::default(),
        };
        host.connect(first);
        host
    }

    #[test]
    fn a_silent_controller_reconnects_until_its_reports_arrive() {
        for (name, first, rereads, expected) in [
            ("fine", false, vec![], Some(0)),
            ("once", true, vec![false], Some(1)),
            ("thrice", true, vec![true, true, false], Some(3)),
            ("never", true, vec![true; TRIES], None),
        ] {
            let host = host(name, first, &rereads);
            assert_eq!(repair(&host, PAD, None, |_| {}).ok(), expected, "{name}");
            assert_eq!(host.calls.borrow().len(), rereads.len() * 2);
            fs::remove_dir_all(&host.root).unwrap();
        }
        // A connection that fails is asked for again instead of leaving it disconnected.
        let host = host("refused", true, &[]);
        *host.rereads.borrow_mut() = vec![None, None, Some(false)];
        assert_eq!(repair(&host, PAD, None, |_| {}).ok(), Some(3));
        let calls = host.calls.borrow().join("\n");
        assert_eq!(calls.matches("hid/disconnect").count(), 1);
        assert_eq!(calls.matches("hid/connect").count(), 3);
        fs::remove_dir_all(&host.root).unwrap();
    }

    #[test]
    fn a_late_input_device_and_a_late_read_are_waited_for() {
        let host = host("late", false, &[false]);
        let device = host.root.join("sys/class/hidraw/hidraw0");
        fs::remove_dir_all(&device).unwrap();
        let waits = std::cell::Cell::new(0);
        let away = SystemTime::now() - Duration::from_secs(9);
        let result = repair(&host, PAD, Some(away), |_| {
            waits.set(waits.get() + 1);
            match waits.get() {
                2 => host.connect(false),
                // The first check found a good connection, then the read came.
                4 => host.connect(true),
                _ => {}
            }
        });
        assert_eq!(result.ok(), Some(1));
        fs::remove_dir_all(&host.root).unwrap();
    }

    #[test]
    fn services_read_before_the_input_device_appears_are_noticed_too() {
        let touch = |path: PathBuf, time| {
            let file = File::options().write(true).open(path).unwrap();
            file.set_modified(time).unwrap();
        };
        let created = whole_second(SystemTime::now());
        let before = |s| created - Duration::from_secs(s);
        // Switched off, services read four seconds after that, input device six seconds later.
        let host = host("early", false, &[false]);
        touch(System::path(&host, Path::new("/dev/hidraw0")), created);
        touch(cache(&host, PAD), before(6));
        assert_eq!(silent(&host, PAD, None), Some(false), "not visible alone");
        assert_eq!(silent(&host, PAD, Some(before(10))), Some(true));
        // The cache keeps whole seconds only.
        let same = before(6) + Duration::from_millis(700);
        assert_eq!(silent(&host, PAD, Some(same)), Some(true));
        assert_eq!(silent(&host, PAD, Some(before(5))), Some(false));
        let later = created + Duration::from_secs(1);
        assert_eq!(silent(&host, PAD, Some(later)), None, "an old device");
        fs::remove_dir_all(&host.root).unwrap();
    }

    #[test]
    fn a_controller_that_was_switched_off_is_left_alone() {
        let gone = host("gone", true, &[]);
        fs::remove_dir_all(gone.root.join("sys")).unwrap();
        assert!(repair(&gone, PAD, None, |_| {}).is_err());
        assert!(gone.calls.borrow().is_empty());
        fs::remove_dir_all(&gone.root).unwrap();
    }

    #[test]
    fn only_a_returning_stadia_controller_is_checked() {
        let status = |name: &str, paired: bool, profiles: Value| {
            let device =
                json!({"name":name, "address":PAD, "paired":paired, "connectedProfiles":profiles});
            controllers(&json!({"devices":[device]})).unwrap()
        };
        let off = status("StadiaSGGV-0001", true, json!([]));
        let on = status("StadiaSGGV-0001", true, json!(["gatt", "hid"]));
        let new = status("StadiaSGGV-0001", false, json!([]));
        assert_eq!(returned(Some(&off), &on), [PAD]);
        assert_eq!(returned(None, &on), [PAD]);
        assert!(returned(Some(&on), &on).is_empty());
        assert!(returned(Some(&on), &off).is_empty());
        assert!(returned(Some(&new), &on).is_empty(), "still being paired");
        let other = status("Xbox Wireless Controller", true, json!(["hid"]));
        assert!(other.0.is_empty() && other.1.is_empty());
        assert!(controllers(&json!({"returnValue":true})).is_none());
        let odd = json!({"devices":[{"name":"Stadia", "address":"../../x", "paired":true}]});
        assert!(controllers(&odd).unwrap().0.is_empty());
    }
}
