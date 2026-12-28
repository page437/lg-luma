//! Bluetooth in Quick Settings: search, pair, connect and remove. Each step is one short
//! worker job, so leaving the page never waits for a device.
use super::{
    Instant, TV,
    advanced::{Item, Section},
    quick::Menu,
};
use crate::platform::{
    bluetooth::{Address, Command},
    quick::Snapshot,
    status::{Device, Status},
};
use std::{thread, time::Duration};

/// Connect or Disconnect, Remove, Cancel.
pub(super) const CHOICES: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Goal {
    Search,
    Paired(Address),
    Connected(Address),
    /// Read once more: LG reports a change a moment after it confirms the call.
    Settled,
}

pub(super) struct Watch {
    pub goal: Goal,
    /// The TV's Bluetooth was already restarted for this pairing.
    retried: bool,
    until: Instant,
}

impl Watch {
    fn new(command: &Command) -> Self {
        let (goal, seconds) = match command {
            Command::Search => (Goal::Search, 12),
            Command::Pair(a, _) => (Goal::Paired(a.clone()), 34),
            Command::Retry(a, _) => (Goal::Paired(a.clone()), 65),
            Command::Connect(a, _) => (Goal::Connected(a.clone()), 15),
            Command::Disconnect(..) | Command::Remove(_) => (Goal::Settled, 2),
        };
        Self {
            goal,
            retried: matches!(command, Command::Retry(..)),
            until: Instant::now() + Duration::from_secs(seconds),
        }
    }
}

pub(super) fn choice_key(device: &Device, index: usize) -> &'static str {
    match index {
        0 if device.connected => "btDisconnect",
        0 => "btConnect",
        1 => "webRemove",
        _ => "cancel",
    }
}

impl Menu {
    fn device(&self, item: Item) -> Option<&Device> {
        let Item::Device(i) = item else { return None };
        self.panel.as_ref()?.status.devices.get(i)
    }

    /// What a row is busy with, as a message key.
    pub fn bluetooth_progress(&self, item: Item) -> Option<&'static str> {
        let goal = &self.watch.as_ref()?.goal;
        match (item, goal) {
            (Item::Search, Goal::Search) => Some("searching"),
            (_, Goal::Paired(a)) if self.device(item)?.address == *a => Some("webPairing"),
            (_, Goal::Connected(a)) if self.device(item)?.address == *a => Some("btConnecting"),
            _ => None,
        }
    }

    pub fn bluetooth_activate(&mut self, item: Item) {
        if matches!(
            self.watch,
            Some(Watch {
                goal: Goal::Paired(_),
                ..
            })
        ) {
            return;
        }
        if item == Item::Search {
            return self.bluetooth(Command::Search);
        }
        let Some(device) = self.device(item).cloned() else {
            return;
        };
        if !device.paired {
            return self.bluetooth(Command::Pair(device.address, device.audio));
        }
        let panel = self.panel.as_mut().unwrap();
        let Some(choice) = panel.draft.take() else {
            panel.first = 0;
            return self.draft(0);
        };
        match choice {
            0 if device.connected => {
                self.bluetooth(Command::Disconnect(device.address, device.audio));
            }
            0 => self.bluetooth(Command::Connect(device.address, device.audio)),
            1 => self.bluetooth(Command::Remove(device.address)),
            _ => {}
        }
    }

    pub(super) fn bluetooth(&mut self, command: Command) {
        self.failed = false;
        self.watch = Some(Watch::new(&command));
        if !TV {
            return self.bluetooth_demo(&command);
        }
        if self.busy() {
            // Only the last choice counts; it starts when the current read is done.
            self.queued = Some(command);
            return;
        }
        let pairing = matches!(command, Command::Pair(..) | Command::Retry(..));
        self.start(move || {
            command.execute()?;
            Ok((Snapshot::default(), Some(Status::bluetooth(pairing))))
        });
    }

    /// Continue after a status read: the next job, or nothing once the goal is reached.
    pub(super) fn follow(&mut self) {
        if self.section() != Some(Section::Bluetooth) {
            self.watch = None;
            self.queued = None;
            return;
        }
        if let Some(command) = self.queued.take() {
            return self.bluetooth(command);
        }
        let Some(watch) = &self.watch else { return };
        let status = &self.panel.as_ref().unwrap().status;
        let devices = &status.devices;
        let find = |a: &Address| devices.iter().find(|d| d.address == *a);
        let late = Instant::now() >= watch.until;
        match &watch.goal {
            Goal::Paired(a) => {
                if let Some(device) = find(a).filter(|d| d.paired) {
                    if device.connected {
                        self.watch = None;
                    } else {
                        let command = Command::Connect(device.address.clone(), device.audio);
                        self.bluetooth(command);
                    }
                    return;
                }
                if status.pairing.refused {
                    if watch.retried {
                        self.notice = Some("btPairFailed");
                        self.failed = true;
                        self.watch = None;
                    } else {
                        let audio = find(a).is_some_and(|d| d.audio);
                        let command = Command::Retry(a.clone(), audio);
                        self.bluetooth(command);
                    }
                    return;
                }
            }
            Goal::Connected(a) if find(a).is_some_and(|d| d.connected) => {
                self.watch = None;
                return;
            }
            _ => {}
        }
        if late {
            self.notice = matches!(watch.goal, Goal::Paired(_)).then_some("btPairFailed");
            self.failed = matches!(watch.goal, Goal::Paired(_) | Goal::Connected(_));
            self.watch = None;
            return;
        }
        if TV {
            let pairing = matches!(watch.goal, Goal::Paired(_));
            self.start(move || {
                thread::sleep(Duration::from_millis(900));
                Ok((Snapshot::default(), Some(Status::bluetooth(pairing))))
            });
        }
    }

    /// Replace the device list without moving focus to another device. A device that is gone
    /// takes its open menu with it.
    pub(super) fn show_status(&mut self, status: Status) {
        let Some(panel) = &mut self.panel else { return };
        let item = panel.item();
        let address = match item {
            Some(Item::Device(i)) => panel.status.devices.get(i).map(|d| d.address.clone()),
            _ => None,
        };
        panel.status = status;
        let item = match (item, address) {
            (Some(Item::Device(_)), None) => None,
            (_, Some(a)) => panel
                .status
                .devices
                .iter()
                .position(|d| d.address == a)
                .map(Item::Device),
            (item, None) => item,
        };
        panel.row = item.and_then(|item| panel.items().iter().position(|i| *i == item));
        if panel.row.is_none() {
            panel.draft = None;
        }
    }

    /// Desktop previews and tests have no Bluetooth service.
    fn bluetooth_demo(&mut self, command: &Command) {
        let Some(panel) = &self.panel else { return };
        let mut status = panel.status.clone();
        let devices = &mut status.devices;
        match command {
            Command::Search => {
                let found = Status::demo_device("Demo Headphones", 3, false, false);
                if !devices.iter().any(|d| d.address == found.address) {
                    devices.insert(0, found);
                }
            }
            Command::Remove(a) => devices.retain(|d| d.address != *a),
            Command::Pair(a, _)
            | Command::Retry(a, _)
            | Command::Connect(a, _)
            | Command::Disconnect(a, _) => {
                if let Some(d) = devices.iter_mut().find(|d| d.address == *a) {
                    d.paired = true;
                    d.connected = !matches!(command, Command::Disconnect(..));
                }
            }
        }
        self.show_status(status);
        if std::env::var_os("PROBE_BUSY").is_none() {
            self.watch = None;
        }
    }
}
