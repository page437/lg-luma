//! Search, pair and connect from Quick Settings. Every call here is blocking, worker-only.
use super::quick;
use serde_json::{Value, json};

/// Root-only: carries LG's pairing replies, such as the code to type on a keyboard.
const REPLIES: &str = "/run/luma-bt-pair";
const PAIR_SECONDS: u32 = 35;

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
    Pair(Address),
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
            Self::Pair(a) => (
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
        if matches!(self, Self::Pair(_)) {
            // LG cancels pairing as soon as its caller leaves, so one process stays behind.
            let command = pairing(uri, &payload);
            return super::command_reply(&super::hbchannel_exec(&command)?).map(drop);
        }
        let result = quick::invoke(uri, &payload).map(drop);
        match self {
            // A sleeping device answers only once it wakes up, and a running search is
            // already what was asked for. The next status read tells what happened.
            Self::Search | Self::Connect(..) => Ok(()),
            _ => result,
        }
    }
}

fn pairing(uri: &str, payload: &Value) -> String {
    format!(
        "umask 077; rm -f {REPLIES}; luna-send -n 1 -w 1500 \
         luna://com.webos.service.bluetooth2/adapter/cancelDiscovery '{{}}' </dev/null >/dev/null 2>&1; \
         (luna-send -i {uri} '{payload}' </dev/null >{REPLIES} 2>&1 & p=$!; \
         sleep {PAIR_SECONDS}; kill $p; rm -f {REPLIES}) </dev/null >/dev/null 2>&1 & \
         echo '{{\"returnValue\":true}}'"
    )
}

/// The code to type on the device being paired, once LG asks for it.
pub fn code() -> Option<String> {
    let command = format!(
        "c=$(grep -E 'displayPasskey|displayPinCode' {REPLIES} 2>/dev/null | tail -n 1 | \
         grep -oE '\"(passkey|pin)\":\"?[0-9]+' | tail -n 1 | tr -dc 0-9); \
         printf '{{\"returnValue\":true,\"code\":\"%s\"}}' \"$c\""
    );
    let reply = super::command_reply(&super::hbchannel_exec(&command).ok()?).ok()?;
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
        let (uri, payload) = Command::Pair(a.clone()).request();
        assert_eq!(
            payload,
            json!({"address":"f4:34:c7:00:00:01", "subscribe":true})
        );
        let command = pairing(uri, &payload);
        assert!(command.contains("adapter/pair '{\"address\":\"f4:34:c7:00:00:01\""));
        assert!(command.ends_with("echo '{\"returnValue\":true}'"));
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
