//! Keep the list of connected devices current: Bluetooth names, battery levels, USB devices.
use crate::{
    Result,
    system::{self, System},
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

pub(crate) const SERVICE: &str = "com.webos.service.bluetooth2";
const STATUS: &str = "luna://com.webos.service.bluetooth2/device/getStatus";
/// Only TVs with this Bluetooth stack are known to answer the way the list expects.
const STACK: &str = "/mnt/lg/cmn_data/btsvc/bluedroid-mtk/rec/bluetooth";
const LOCK: &str = "/run/luma-gamepad.lock";

/// One subscription. LG ends it with the process.
pub(crate) struct Events(Child);

impl Events {
    pub(crate) fn open(uri: &str, payload: &Value) -> Result<(Self, mpsc::Receiver<Value>)> {
        let mut child = Command::new("/usr/bin/luna-send")
            .arg("-i")
            .arg(uri)
            .arg(payload.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let output = child.stdout.take().ok_or("No status")?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(|line| line.ok()) {
                if let Ok(value) = serde_json::from_str(&line)
                    && tx.send(value).is_err()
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

/// Runs until Luma is updated or removed. A second instance ends at once.
pub fn watch(sys: &impl System) -> Result<Value> {
    system::root(sys)?;
    let done = Ok(json!({"returnValue":true}));
    let lock = File::options()
        .create(true)
        .append(true)
        .open(sys.path(Path::new(LOCK)))
        .map_err(|e| e.to_string())?;
    if lock.try_lock().is_err() || !sys.path(Path::new(STACK)).is_dir() {
        return done;
    }
    #[cfg(all(unix, feature = "webos"))]
    thread::spawn(|| crate::pad::relay(&system::Tv));
    let mut list = crate::devices::List::default();
    let _ = list.publish(sys);
    loop {
        if let Ok((_events, changes)) = Events::open(STATUS, &json!({"subscribe":true})) {
            loop {
                match changes.recv_timeout(Duration::from_secs(5)) {
                    Ok(first) => {
                        // Every state counts: a short absence may already be over again.
                        for reply in std::iter::once(first).chain(changes.try_iter()) {
                            list.update(&reply);
                        }
                        let _ = list.publish(sys);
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
