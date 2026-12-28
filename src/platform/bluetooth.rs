//! Search, pair and connect from Quick Settings. Every call here is blocking, worker-only.
use super::quick;
use serde_json::{Value, json};
use std::{thread, time::Duration};

/// Root-only: carries LG's pairing replies, such as the code to type on a keyboard.
const REPLIES: &str = "/run/luma-bt-pair";
const PAIR_SECONDS: u32 = 35;
/// Marks the reply that ends a pairing without success.
const REFUSED: &str = "\"returnValue\": *false";
/// LG keeps its own list of keyboards, mice and controllers, beside the Bluetooth pairings. A
/// device missing from the pairings can still take one of its places.
const INPUTS: &str = "luna://com.webos.service.bthidmanager/getPairedDeviceLists";
const FORGET: &str = "luna://com.webos.service.bthidmanager/requestDelete";
const INPUT_PLACES: usize = 4;
/// The error for a list without a free place.
pub const FULL: &str = "LG's list of Bluetooth input devices is full";

/// A Bluetooth address. Only this form reaches a shell command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address(String);

impl Address {
    pub fn new(value: &str) -> Option<Self> {
        let mut parts = value.split(':');
        let valid = parts.clone().count() == 6
            && parts.all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
        valid.then(|| Self(value.to_ascii_lowercase()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Search,
    /// The flag marks audio devices, which take no place in LG's list of input devices.
    Pair(Address, bool),
    /// Pairing once more, after restarting the TV's Bluetooth.
    Retry(Address, bool),
    Connect(Address, bool),
    Disconnect(Address, bool),
    Remove(Address),
}

impl Command {
    fn request(&self) -> (&'static str, Value) {
        let profile = |audio, a2dp, hid| if audio { a2dp } else { hid };
        match self {
            Self::Search => (
                "luna://com.webos.service.bluetooth2/adapter/startDiscovery",
                json!({}),
            ),
            Self::Pair(a, _) | Self::Retry(a, _) => (
                "luna://com.webos.service.bluetooth2/adapter/pair",
                json!({"address":a.0, "subscribe":true}),
            ),
            Self::Connect(a, audio) => (
                profile(
                    *audio,
                    "luna://com.webos.service.bluetooth2/a2dp/connect",
                    "luna://com.webos.service.bluetooth2/hid/connect",
                ),
                json!({"address":a.0}),
            ),
            Self::Disconnect(a, audio) => (
                profile(
                    *audio,
                    "luna://com.webos.service.bluetooth2/a2dp/disconnect",
                    "luna://com.webos.service.bluetooth2/hid/disconnect",
                ),
                json!({"address":a.0}),
            ),
            Self::Remove(a) => (
                "luna://com.webos.service.bluetooth2/adapter/unpair",
                json!({"address":a.0}),
            ),
        }
    }

    pub fn execute(self) -> Result<(), String> {
        let (uri, payload) = self.request();
        if let Self::Pair(address, audio) | Self::Retry(address, audio) = &self {
            if matches!(self, Self::Retry(..)) {
                restart()?;
                find(address);
            }
            if !audio {
                make_room(address)?;
            }
            // LG cancels pairing as soon as its caller leaves, so one process stays behind.
            let command = pairing(uri, &payload);
            return super::command_reply(&super::hbchannel_exec(&command)?).map(drop);
        }
        let result = quick::invoke(uri, &payload).map(drop);
        match self {
            // A sleeping device answers only once it wakes up, and a running search is
            // already what was asked for. The next status read tells what happened.
            Self::Search | Self::Connect(..) => Ok(()),
            // LG's list fails for devices it does not hold, such as headphones, and the
            // pairing may be gone already. Either one means that something was removed.
            Self::Remove(address) => forget(&address).or(result),
            _ => result,
        }
    }
}

/// LG's Bluetooth can get stuck and then refuses every pairing at once, until it is switched off
/// and on. Pairings survive that; connected devices come back by themselves.
fn restart() -> Result<(), String> {
    const STATE: &str = "luna://com.webos.service.bluetooth2/adapter/setState";
    quick::invoke(STATE, &json!({"powered":false}))?;
    thread::sleep(Duration::from_secs(4));
    // Never leave it off because of one lost answer.
    let mut result = Ok(());
    for _ in 0..3 {
        result = quick::invoke(STATE, &json!({"powered":true})).map(drop);
        thread::sleep(Duration::from_secs(4));
        if result.is_ok() {
            break;
        }
    }
    result
}

/// After a restart, LG pairs only what it has found again.
fn find(address: &Address) {
    let (search, payload) = Command::Search.request();
    let _ = quick::invoke(search, &payload);
    for _ in 0..12 {
        thread::sleep(Duration::from_secs(1));
        let status = "luna://com.webos.service.bluetooth2/device/getStatus";
        let found = quick::invoke(status, &json!({})).is_ok_and(|reply| {
            reply["devices"].as_array().is_some_and(|devices| {
                devices.iter().any(|device| {
                    device["address"].as_str().and_then(Address::new).as_ref() == Some(address)
                })
            })
        });
        if found {
            return;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Room {
    Free,
    /// The device itself is still listed from an earlier pairing.
    Listed,
    Full,
}

fn room(reply: &Value, address: &Address) -> Room {
    let listed: Vec<_> = reply["deviceLists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|device| Address::new(device["deviceAddr"].as_str()?))
        .collect();
    if listed.contains(address) {
        Room::Listed
    } else if listed.len() >= INPUT_PLACES {
        Room::Full
    } else {
        Room::Free
    }
}

fn forget(address: &Address) -> Result<(), String> {
    quick::invoke(FORGET, &json!({"deviceAddr":address.0})).map(drop)
}

/// Only an unpaired device gets here, so its own old entry in LG's list is worthless.
fn make_room(address: &Address) -> Result<(), String> {
    // Without an answer, let LG decide.
    let Ok(reply) = quick::invoke(INPUTS, &json!({})) else {
        return Ok(());
    };
    match room(&reply, address) {
        Room::Free => Ok(()),
        Room::Full => Err(FULL.into()),
        Room::Listed => {
            // LG confirms first and removes the entry a moment later.
            if forget(address).is_ok() {
                thread::sleep(Duration::from_secs(1));
            }
            Ok(())
        }
    }
}

fn pairing(uri: &str, payload: &Value) -> String {
    format!(
        "umask 077; rm -f {REPLIES}; luna-send -n 1 -w 1500 \
         luna://com.webos.service.bluetooth2/adapter/cancelDiscovery '{{}}' </dev/null >/dev/null 2>&1; \
         (luna-send -i {uri} '{payload}' </dev/null >{REPLIES} 2>&1 & p=$!; \
         n=0; while [ $n -lt {PAIR_SECONDS} ] && ! grep -qE '{REFUSED}' {REPLIES}; do \
         sleep 1; n=$((n+1)); done; kill $p; \
         [ $n -lt {PAIR_SECONDS} ] || rm -f {REPLIES}) </dev/null >/dev/null 2>&1 & \
         echo '{{\"returnValue\":true}}'"
    )
}

/// How a pairing that was started is going.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pairing {
    /// The code to type on the device being paired, once LG asks for it.
    pub code: Option<String>,
    pub refused: bool,
}

pub fn progress() -> Pairing {
    let command = format!(
        "c=$(grep -E 'displayPasskey|displayPinCode' {REPLIES} 2>/dev/null | tail -n 1 | \
         grep -oE '\"(passkey|pin)\":\"?[0-9]+' | tail -n 1 | tr -dc 0-9); \
         r=$(grep -cE '{REFUSED}' {REPLIES} 2>/dev/null); \
         printf '{{\"returnValue\":true,\"code\":\"%s\",\"refused\":\"%s\"}}' \"$c\" \"$r\""
    );
    super::hbchannel_exec(&command)
        .and_then(|envelope| super::command_reply(&envelope))
        .map(|reply| Pairing {
            code: code(&reply),
            refused: !matches!(reply["refused"].as_str(), None | Some("" | "0")),
        })
        .unwrap_or_default()
}

fn code(reply: &Value) -> Option<String> {
    let code = reply["code"].as_str()?;
    // LG reports a passkey as a number, without its leading zeros.
    (1..=16)
        .contains(&code.len())
        .then(|| format!("{code:0>6}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_list_stops_only_devices_that_are_not_in_it() {
        let list = |count: u8| {
            let devices: Vec<_> = (1..=count)
                .map(|id| json!({"deviceAddr":format!("02:00:00:00:00:{id:02X}")}))
                .collect();
            json!({"deviceLists":devices})
        };
        let address = |id| Address::new(&format!("02:00:00:00:00:{id:02x}")).unwrap();
        assert_eq!(room(&list(3), &address(9)), Room::Free);
        assert_eq!(room(&list(4), &address(9)), Room::Full);
        assert_eq!(room(&list(4), &address(4)), Room::Listed);
        assert_eq!(room(&json!({}), &address(9)), Room::Free);
    }

    #[test]
    fn a_code_keeps_its_leading_zeros() {
        assert_eq!(code(&json!({"code":"1234"})).as_deref(), Some("001234"));
        assert_eq!(code(&json!({"code":""})), None);
    }

    #[test]
    fn only_plain_addresses_reach_a_command() {
        for bad in [
            "",
            "f4:34:c7:00:00",
            "f4:34:c7:00:00:01:00",
            "f4:34:c7:00:00:7'",
            "f4:34:c7:00:00:$(",
            "f434c7000001",
        ] {
            assert!(Address::new(bad).is_none(), "{bad}");
        }
        let a = Address::new("f4:34:c7:00:00:01").unwrap();
        let (uri, payload) = Command::Pair(a.clone(), false).request();
        assert_eq!(
            payload,
            json!({"address":"f4:34:c7:00:00:01", "subscribe":true})
        );
        let command = pairing(uri, &payload);
        assert!(command.contains("adapter/pair '{\"address\":\"f4:34:c7:00:00:01\""));
        assert!(command.ends_with("echo '{\"returnValue\":true}'"));
        assert_eq!(Command::Retry(a.clone(), false).request().0, uri);
        for (audio, profile) in [(false, "/hid/"), (true, "/a2dp/")] {
            assert!(
                Command::Connect(a.clone(), audio)
                    .request()
                    .0
                    .contains(profile)
            );
            assert!(
                Command::Disconnect(a.clone(), audio)
                    .request()
                    .0
                    .contains(profile)
            );
        }
    }
}
