//! Apps for a remote control ignore game controllers. While such an app is in front, buttons and
//! sticks become the matching remote buttons. Luma, games and streaming apps read the controller
//! themselves and are left alone.
use crate::{
    Result,
    gamepad::Events,
    system::{self, System},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, mpsc},
    thread,
    time::{Duration, Instant},
};

const FOREGROUND: &str = "luna://com.webos.applicationManager/getForegroundAppInfo";
/// Shows Luma while it replaces LG Home, and LG Home otherwise.
const HOME: &str = "com.webos.app.home";
const SCAN: Duration = Duration::from_secs(2);
const HOLD: Duration = Duration::from_millis(400);
const REPEAT: Duration = Duration::from_millis(110);
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const DROPPED: u16 = 3;
const BTN_SOUTH: usize = 304;

const UP: u16 = 103;
const LEFT: u16 = 105;
const RIGHT: u16 = 106;
const DOWN: u16 = 108;

/// Remote button for a controller button, in Linux key codes.
fn remote(button: u16) -> Option<u16> {
    Some(match button {
        304 => 28,  // A: OK
        305 => 412, // B: Back
        307 => 401, // X: blue
        308 => 400, // Y: yellow
        310 => 398, // left shoulder: red
        311 => 399, // right shoulder: green
        544 => UP,
        545 => DOWN,
        546 => LEFT,
        547 => RIGHT,
        _ => return None,
    })
}

/// The logo button opens Home from everywhere, the Menu button only where it has no other use.
const LOGO: u16 = 316;
const MENU: u16 = 315;

/// Streaming services show their own menu with the logo button.
const STREAMING: [&str; 10] = [
    "xcloud",
    "xbox",
    "geforce",
    "nvidia",
    "moonlight",
    "limelight",
    "boosteroid",
    "blacknut",
    "utomik",
    "amazonluna",
];

/// Apps with their own controller support would get every press twice.
fn reads_controllers(app: &str) -> bool {
    const APPS: [&str; 4] = [
        crate::APP,
        HOME,
        "io.github.page437.astrocubrix",
        "org.xbmc.kodi",
    ];
    let id = app.to_ascii_lowercase();
    APPS.contains(&id.as_str())
        || id.contains("retroarch")
        || STREAMING.iter().any(|part| id.contains(part))
}

/// What the controller does for the apps in front.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// Luma itself, a streaming service, or nothing known.
    #[default]
    Off,
    /// The app reads the controller. Only the logo button is free.
    Logo,
    Remote,
}

/// The reply lists every window in front, such as an app and LG Settings over it.
fn mode(reply: &Value) -> Mode {
    let apps: Vec<_> = reply["foregroundAppInfo"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|app| app["appId"].as_str())
        .filter(|id| !id.is_empty())
        .collect();
    let any = |test: fn(&str) -> bool| apps.iter().any(|id| test(id));
    if apps.is_empty()
        || any(|id| id == crate::APP || id == HOME)
        || any(|id| {
            let id = id.to_ascii_lowercase();
            STREAMING.iter().any(|part| id.contains(part))
        })
    {
        Mode::Off
    } else if any(reads_controllers) {
        Mode::Logo
    } else {
        Mode::Remote
    }
}

/// The lowest and highest value of an axis.
type Span = (i32, i32);

#[derive(Default)]
struct Pad {
    spans: BTreeMap<u16, Span>,
    buttons: BTreeSet<u16>,
    /// -1, 0 or 1 for the left stick and the directional pad.
    axes: BTreeMap<u16, i8>,
}

impl Pad {
    fn event(&mut self, kind: u16, code: u16, value: i32) {
        match kind {
            EV_SYN if code == DROPPED => {
                self.buttons.clear();
                self.axes.clear();
            }
            EV_KEY if value == 0 => {
                self.buttons.remove(&code);
            }
            EV_KEY => {
                self.buttons.insert(code);
            }
            EV_ABS if matches!(code, 0 | 1) => {
                let Some(&(low, high)) = self.spans.get(&code) else {
                    return;
                };
                let half = (f64::from(high) - f64::from(low)) / 2.;
                let at = (f64::from(value) - f64::from(low)) / half - 1.;
                let before = self.axes.get(&code).copied().unwrap_or(0);
                // A direction ends later than it starts, so a stick at the edge does not flicker.
                let edge = |side: i8| if before == side { 0.4 } else { 0.6 };
                let now = i8::from(at > edge(1)) - i8::from(at < -edge(-1));
                self.axes.insert(code, now);
            }
            EV_ABS if matches!(code, 16 | 17) => {
                self.axes.insert(code, value.signum() as i8);
            }
            _ => {}
        }
    }

    fn keys(&self) -> impl Iterator<Item = u16> {
        let axes = self.axes.iter().filter_map(|(axis, side)| {
            let vertical = axis % 2 == 1;
            match (side, vertical) {
                (-1, false) => Some(LEFT),
                (1, false) => Some(RIGHT),
                (-1, true) => Some(UP),
                (1, true) => Some(DOWN),
                _ => None,
            }
        });
        self.buttons.iter().filter_map(|b| remote(*b)).chain(axes)
    }
}

#[derive(Default)]
struct Relay {
    pads: BTreeMap<u32, Pad>,
    mode: Mode,
    /// A press of a Home button that is not over yet.
    home: bool,
    pressed: BTreeSet<u16>,
    /// Held while another app came to the front. That press belongs to the app before.
    stale: BTreeSet<u16>,
    repeat: Option<Instant>,
}

impl Relay {
    fn held(&self) -> BTreeSet<u16> {
        self.pads.values().flat_map(Pad::keys).collect()
    }

    fn front(&mut self, mode: Mode, now: Instant) -> Vec<(u16, i32)> {
        self.mode = mode;
        // A button held across the change must not open Home.
        self.home = self.home_held();
        self.stale = self.held();
        self.update(now)
    }

    fn home_held(&self) -> bool {
        self.pads.values().any(|pad| {
            let menu = self.mode == Mode::Remote && pad.buttons.contains(&MENU);
            self.mode != Mode::Off && (menu || pad.buttons.contains(&LOGO))
        })
    }

    /// True once for each press of a Home button.
    fn opens_home(&mut self) -> bool {
        let held = self.home_held();
        let before = std::mem::replace(&mut self.home, held);
        held && !before
    }

    /// The remote buttons that change, with 1 for down and 0 for up.
    fn update(&mut self, now: Instant) -> Vec<(u16, i32)> {
        let held = self.held();
        self.stale.retain(|key| held.contains(key));
        let next: BTreeSet<_> = if self.mode == Mode::Remote {
            held.difference(&self.stale).copied().collect()
        } else {
            BTreeSet::new()
        };
        let mut changes: Vec<_> = self.pressed.difference(&next).map(|k| (*k, 0)).collect();
        changes.extend(next.difference(&self.pressed).map(|k| (*k, 1)));
        if !changes.is_empty() {
            let arrows = next.iter().any(|k| [UP, LEFT, RIGHT, DOWN].contains(k));
            self.repeat = arrows.then(|| now + HOLD);
        }
        self.pressed = next;
        changes
    }

    fn repeats(&mut self, now: Instant) -> Vec<(u16, i32)> {
        if self.repeat.is_none_or(|at| now < at) {
            return Vec::new();
        }
        self.repeat = Some(now + REPEAT);
        let arrows = [UP, LEFT, RIGHT, DOWN].into_iter();
        arrows
            .filter(|key| self.pressed.contains(key))
            .map(|key| (key, 2))
            .collect()
    }
}

/// Whether a bit is set in a sysfs capability list: hexadecimal words, the highest first.
fn capable(list: &str, bit: usize, word: usize) -> bool {
    list.split_whitespace()
        .rev()
        .nth(bit / word)
        .and_then(|value| u64::from_str_radix(value, 16).ok())
        .is_some_and(|value| value >> (bit % word) & 1 == 1)
}

fn controllers(sys: &impl System) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(sys.path(Path::new("/sys/class/input"))) else {
        return Vec::new();
    };
    let found = entries.flatten().filter_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let number = name.strip_prefix("event")?;
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let read = |file: &str| fs::read_to_string(entry.path().join("device").join(file));
        // LG's virtual remote claims to have every button there is.
        let controller = !read("name").ok()?.starts_with("LGE ")
            && capable(
                &read("capabilities/key").ok()?,
                BTN_SOUTH,
                usize::BITS as usize,
            )
            && capable(&read("capabilities/abs").ok()?, 0, usize::BITS as usize);
        controller.then(|| sys.path(&Path::new("/dev/input").join(name)))
    });
    found.collect()
}

fn span(file: &File, axis: u16) -> Option<Span> {
    let mut info = [0_i32; 6];
    // EVIOCGABS: value, minimum, maximum, fuzz, flat and resolution.
    let request = 0x8018_4540_u32 + u32::from(axis);
    // SAFETY: the kernel fills the six integers of `info`, which outlives the call.
    let done = unsafe { libc::ioctl(file.as_raw_fd(), request as _, info.as_mut_ptr()) };
    (done >= 0 && info[2] > info[1]).then_some((info[1], info[2]))
}

enum Message {
    Input(u32, u16, u16, i32),
    Gone(u32),
}

const EVENT: usize = std::mem::size_of::<libc::input_event>();

fn read(mut file: File, id: u32, to: &mpsc::Sender<Message>) {
    let mut bytes = [0; EVENT];
    while file.read_exact(&mut bytes).is_ok() {
        let [.., k0, k1, c0, c1, v0, v1, v2, v3] = bytes;
        let event = Message::Input(
            id,
            u16::from_ne_bytes([k0, k1]),
            u16::from_ne_bytes([c0, c1]),
            i32::from_ne_bytes([v0, v1, v2, v3]),
        );
        if to.send(event).is_err() {
            return;
        }
    }
    let _ = to.send(Message::Gone(id));
}

fn send(output: &mut File, changes: &[(u16, i32)]) -> Result<()> {
    for (key, value) in changes {
        let event = magic_mapper_webos::input::key_event(*key, *value);
        output
            .write_all(&[event, [0; 16]].concat())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn run(sys: &impl System) -> Result<()> {
    use magic_mapper_webos::Services;
    let tv =
        magic_mapper_webos::Tv::detect(AtomicBool::new(false).into()).map_err(|e| e.to_string())?;
    let mut output = magic_mapper_webos::input::keys(tv.major()).map_err(|e| e.to_string())?;
    let payload = json!({"subscribe":true, "extraInfo":true});
    let (_events, apps) = Events::open(FOREGROUND, &payload)?;
    let (tx, inputs) = mpsc::channel();
    let mut relay = Relay::default();
    let mut open: BTreeMap<PathBuf, u32> = BTreeMap::new();
    let mut count = 0;
    let mut scan = Instant::now();
    loop {
        let now = Instant::now();
        if now >= scan {
            scan = now + SCAN;
            for path in controllers(sys) {
                if open.contains_key(&path) {
                    continue;
                }
                let Ok(file) = File::open(&path) else {
                    continue;
                };
                let spans = [0, 1]
                    .into_iter()
                    .filter_map(|a| Some((a, span(&file, a)?)));
                let pad = Pad {
                    spans: spans.collect(),
                    ..Pad::default()
                };
                count += 1;
                relay.pads.insert(count, pad);
                open.insert(path, count);
                let (tx, id) = (tx.clone(), count);
                thread::spawn(move || read(file, id, &tx));
            }
        }
        // Without a controller, only the search for one is left to do.
        let wait = if relay.pads.is_empty() {
            SCAN
        } else {
            relay
                .repeat
                .map_or(Duration::from_millis(250), |at| {
                    at.saturating_duration_since(now)
                })
                .min(Duration::from_millis(250))
        };
        let first = inputs.recv_timeout(wait).ok();
        // The app in front counts before the press that arrives with it.
        loop {
            match apps.try_recv() {
                Ok(reply) => {
                    let changes = relay.front(mode(&reply), Instant::now());
                    send(&mut output, &changes)?;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let changes = relay.front(Mode::Off, Instant::now());
                    send(&mut output, &changes)?;
                    return Err("No foreground app status".into());
                }
            }
        }
        for message in first.into_iter().chain(inputs.try_iter()) {
            match message {
                Message::Input(id, kind, code, value) => {
                    if let Some(pad) = relay.pads.get_mut(&id) {
                        pad.event(kind, code, value);
                    }
                }
                Message::Gone(id) => {
                    relay.pads.remove(&id);
                    open.retain(|_, other| *other != id);
                }
            }
            let changes = relay.update(Instant::now());
            send(&mut output, &changes)?;
            if relay.opens_home() {
                let _ = system::luna(
                    sys,
                    "com.webos.applicationManager",
                    "launch",
                    &json!({"id":HOME}),
                );
            }
        }
        let repeats = relay.repeats(Instant::now());
        send(&mut output, &repeats)?;
    }
}

/// Runs as long as the process.
pub fn relay(sys: &impl System) -> ! {
    loop {
        if let Err(error) = run(sys) {
            eprintln!("Luma controller relay: {error}");
        }
        thread::sleep(Duration::from_secs(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relay() -> Relay {
        let pad = Pad {
            spans: [(0, (0, 65535)), (1, (0, 65535))].into(),
            ..Pad::default()
        };
        Relay {
            pads: [(1, pad)].into(),
            mode: Mode::Remote,
            ..Relay::default()
        }
    }

    fn input(relay: &mut Relay, kind: u16, code: u16, value: i32, now: Instant) -> Vec<(u16, i32)> {
        relay.pads.get_mut(&1).unwrap().event(kind, code, value);
        relay.update(now)
    }

    #[test]
    fn buttons_and_the_directional_pad_become_remote_buttons() {
        let now = Instant::now();
        let mut r = relay();
        assert_eq!(input(&mut r, EV_KEY, 304, 1, now), [(28, 1)]);
        assert_eq!(input(&mut r, EV_KEY, 304, 0, now), [(28, 0)]);
        assert_eq!(input(&mut r, EV_KEY, 305, 1, now), [(412, 1)]);
        assert_eq!(input(&mut r, EV_KEY, 305, 0, now), [(412, 0)]);
        assert!(input(&mut r, EV_KEY, 317, 1, now).is_empty());
        assert_eq!(input(&mut r, EV_ABS, 17, -1, now), [(UP, 1)]);
        assert_eq!(input(&mut r, EV_ABS, 17, 1, now), [(UP, 0), (DOWN, 1)]);
        assert_eq!(input(&mut r, EV_ABS, 17, 0, now), [(DOWN, 0)]);
    }

    #[test]
    fn a_stick_needs_a_clear_push_and_does_not_flicker() {
        let now = Instant::now();
        let mut r = relay();
        assert!(input(&mut r, EV_ABS, 0, 32768, now).is_empty());
        assert!(input(&mut r, EV_ABS, 0, 49000, now).is_empty());
        assert_eq!(input(&mut r, EV_ABS, 0, 60000, now), [(RIGHT, 1)]);
        assert!(input(&mut r, EV_ABS, 0, 49000, now).is_empty());
        assert_eq!(input(&mut r, EV_ABS, 0, 32768, now), [(RIGHT, 0)]);
        assert_eq!(input(&mut r, EV_ABS, 1, 0, now), [(UP, 1)]);
    }

    #[test]
    fn only_held_directions_repeat() {
        let now = Instant::now();
        let mut r = relay();
        input(&mut r, EV_KEY, 304, 1, now);
        assert!(r.repeats(now + HOLD).is_empty());
        input(&mut r, EV_ABS, 16, 1, now);
        assert!(r.repeats(now).is_empty());
        assert_eq!(r.repeats(now + HOLD), [(RIGHT, 2)]);
        assert!(r.repeats(now + HOLD).is_empty());
        assert_eq!(r.repeats(now + HOLD + REPEAT), [(RIGHT, 2)]);
        input(&mut r, EV_ABS, 16, 0, now);
        assert!(r.repeats(now + HOLD * 9).is_empty());
    }

    #[test]
    fn a_press_never_reaches_the_app_it_opened() {
        let now = Instant::now();
        let mut r = relay();
        assert!(r.front(Mode::Off, now).is_empty());
        assert!(input(&mut r, EV_KEY, 304, 1, now).is_empty());
        assert!(r.front(Mode::Remote, now).is_empty());
        assert!(input(&mut r, EV_KEY, 304, 0, now).is_empty());
        assert_eq!(input(&mut r, EV_KEY, 304, 1, now), [(28, 1)]);
        // Leaving the app, or losing the controller, lets go of everything.
        assert_eq!(r.front(Mode::Off, now), [(28, 0)]);
        let mut r = relay();
        input(&mut r, EV_KEY, 304, 1, now);
        r.pads.clear();
        assert_eq!(r.update(now), [(28, 0)]);
    }

    #[test]
    fn apps_with_controller_support_are_left_alone() {
        let front = |ids: &[&str]| {
            let apps: Vec<_> = ids.iter().map(|id| json!({"appId":id})).collect();
            mode(&json!({"foregroundAppInfo":apps}))
        };
        assert_eq!(front(&["io.github.page437.webradio"]), Mode::Remote);
        assert_eq!(front(&["netflix", "com.palm.app.settings"]), Mode::Remote);
        for (id, expected) in [
            (crate::APP, Mode::Off),
            (HOME, Mode::Off),
            ("com.homebrew.xcloudtv", Mode::Off),
            ("com.retroarch.webos", Mode::Logo),
            ("io.github.page437.astrocubrix", Mode::Logo),
        ] {
            assert_eq!(front(&[id]), expected, "{id}");
            assert_eq!(front(&["io.github.page437.webradio", id]), expected, "{id}");
        }
        assert_eq!(front(&[]), Mode::Off);
        assert_eq!(mode(&json!({"returnValue":false})), Mode::Off);
    }

    #[test]
    fn home_opens_once_per_press_and_only_where_the_button_is_free() {
        let now = Instant::now();
        let press = |r: &mut Relay, button, value| {
            assert!(input(r, EV_KEY, button, value, now).is_empty());
            r.opens_home()
        };
        for (state, logo, menu) in [
            (Mode::Remote, true, true),
            (Mode::Logo, true, false),
            (Mode::Off, false, false),
        ] {
            let mut r = relay();
            r.front(state, now);
            for (button, expected) in [(LOGO, logo), (MENU, menu)] {
                assert_eq!(press(&mut r, button, 1), expected, "{state:?} {button}");
                assert!(!press(&mut r, button, 1));
                assert!(!press(&mut r, button, 0));
            }
            // Still held when an app comes to the front.
            r.front(Mode::Off, now);
            press(&mut r, LOGO, 1);
            r.front(state, now);
            assert!(!r.opens_home());
        }
    }

    #[test]
    fn capabilities_are_read_from_the_last_word() {
        // The Xbox controller on a 32-bit TV.
        let keys = "7fff0000 0 0 0 80 0 0 0 0 0";
        assert!(capable(keys, 304, 32) && capable(keys, 318, 32));
        assert!(!capable(keys, 303, 32) && !capable(keys, 900, 32));
        assert!(capable("30627", 0, 32));
    }
}
