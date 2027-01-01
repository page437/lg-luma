//! Read-only advanced Information and Network details. Call `info` and `network` on the worker only.
use super::{
    bluetooth::{self, Address, Pairing},
    quick,
};
use serde_json::{Value, json};
use std::{
    net::IpAddr,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub model: Option<String>,
    pub software: Option<String>,
    pub source: Option<String>,
    pub signal: Vec<String>,
    pub network: Option<Network>,
    pub devices: Vec<Device>,
    pub pairing: Pairing,
}

/// The rows above "Search" and "Open LG Settings" that fit on the Bluetooth page.
pub const MAX_DEVICES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub address: Address,
    pub paired: bool,
    pub connected: bool,
    pub audio: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Network {
    pub wireless: bool,
    pub name: Option<String>,
    pub internet: Option<bool>,
    pub address: Option<String>,
    pub dns: Option<String>,
}

/// Whether the TV passes its Wi-Fi on through the LAN port. `tv/lan-share.sh` does the work and
/// keeps the choice as a boot hook, so it also applies before Luma is open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanShare {
    pub on: bool,
    /// The address of the wired device, once it answers.
    pub device: Option<String>,
}

impl LanShare {
    pub fn read() -> Result<Self, String> {
        super::lan_share("status").and_then(|reply| Self::parse(&reply))
    }

    pub fn set(on: bool) -> Result<Self, String> {
        let share = super::lan_share(if on { "on" } else { "off" })
            .and_then(|reply| Self::parse(&reply))?;
        (share.on == on)
            .then_some(share)
            .ok_or_else(|| "The LAN sharing choice was not saved".into())
    }

    fn parse(reply: &Value) -> Result<Self, String> {
        Ok(Self {
            on: reply["on"].as_bool().ok_or("Invalid LAN sharing reply")?,
            device: reply["device"]
                .as_str()
                .and_then(|text| text.parse::<IpAddr>().ok())
                .map(|address| address.to_string()),
        })
    }
}

impl Status {
    pub fn info() -> Self {
        let start = Instant::now();
        Self::read_info(|uri, payload| {
            // Don't stack another service timeout on top of the first one.
            if start.elapsed() >= Duration::from_secs(4) {
                return None;
            }
            quick::invoke(uri, &payload).ok()
        })
    }

    fn read_info(mut get: impl FnMut(&'static str, Value) -> Option<Value>) -> Self {
        let system = get(
            "luna://com.webos.service.tv.systemproperty/getSystemInfo",
            json!({"keys":["modelName", "firmwareVersion"]}),
        )
        .unwrap_or_default();
        let foreground = get(
            "luna://com.webos.applicationManager/getForegroundAppInfo",
            json!({}),
        )
        .unwrap_or_default();
        let source = foreground["appId"]
            .as_str()
            .and_then(super::physical_port)
            .map(|(kind, port)| format!("{kind} {port}"));
        let signal = get("luna://com.webos.service.videooutput/getStatus", json!({}))
            .map(|reply| badges(&reply))
            .unwrap_or_default();
        Self {
            model: label(&system["modelName"], 64),
            software: label(&system["firmwareVersion"], 64),
            source,
            signal,
            network: None,
            devices: Vec::new(),
            pairing: Pairing::default(),
        }
    }

    pub fn network() -> Self {
        // Command errors can include private output. Never log or forward them.
        let network = quick::invoke(
            "luna://com.webos.service.connectionmanager/getStatus",
            &json!({}),
        )
        .ok()
        .and_then(|reply| Network::parse(&reply));
        Self {
            network,
            ..Self::default()
        }
    }

    pub fn bluetooth(pairing: bool) -> Self {
        let devices = quick::invoke(
            "luna://com.webos.service.bluetooth2/device/getStatus",
            &json!({}),
        )
        .map(|reply| devices(&reply))
        .unwrap_or_default();
        Self {
            devices,
            pairing: if pairing {
                bluetooth::progress()
            } else {
                Pairing::default()
            },
            ..Self::default()
        }
    }

    /// Offline preview only; never used to fill gaps in a TV reply.
    pub fn demo() -> Self {
        // Exercise the real video status parser in desktop captures. Never
        // substitute this fixture for an unavailable or missing TV signal.
        let hdr = std::env::var("PROBE_HDR").unwrap_or_else(|_| "hdr10".into());
        let signal = badges(&json!({"video":[{
            "sink":"MAIN", "connected":true, "width":3840, "height":2160,
            "frameRate":60, "videoInfo":{"hdrType":hdr}
        }]}));
        Self {
            model: Some("Demo OLED TV".into()),
            software: Some("01.02.03".into()),
            source: Some("HDMI 1".into()),
            signal,
            network: Some(Network {
                wireless: true,
                name: Some("Demo Wi-Fi".into()),
                internet: Some(true),
                address: Some("192.0.2.24".into()),
                dns: Some("192.0.2.1".into()),
            }),
            devices: vec![
                Self::demo_device("Demo Keyboard", 1, true, false),
                Self::demo_device("Demo Controller", 2, true, true),
            ],
            pairing: Pairing::default(),
        }
    }

    /// Offline preview only.
    pub fn demo_device(name: &str, id: u8, paired: bool, connected: bool) -> Device {
        Device {
            name: name.into(),
            address: Address::new(&format!("02:00:00:00:00:{id:02x}")).unwrap(),
            paired,
            connected,
            audio: false,
        }
    }
}

/// The page lists devices from last to first: connected, paired, then newly found ones, with
/// keyboards, controllers and audio before phones and TVs nearby.
fn devices(reply: &Value) -> Vec<Device> {
    let mut devices: Vec<_> = reply["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|device| device["blocked"] != true)
        .filter_map(|device| {
            let name = label(&device["name"], 64)?;
            // LG names a device it knows nothing about after its address.
            if Address::new(&name.replace('-', ":")).is_some() {
                return None;
            }
            let major = device["classOfDevice"].as_u64().unwrap_or(0) >> 8 & 0x1f;
            let found = Device {
                name,
                address: Address::new(device["address"].as_str()?)?,
                paired: device["paired"] == true,
                connected: device["connectedProfiles"]
                    .as_array()
                    .is_some_and(|profiles| !profiles.is_empty()),
                audio: major == 4,
            };
            Some((matches!(major, 4 | 5), found))
        })
        .collect();
    devices.sort_by_key(|(useful, device)| (device.paired, device.connected, *useful));
    devices.drain(..devices.len().saturating_sub(MAX_DEVICES));
    devices.into_iter().map(|(_, device)| device).collect()
}

fn badges(reply: &Value) -> Vec<String> {
    let mut result = Vec::new();
    let Some(video) = reply["video"].as_array().and_then(|videos| {
        videos
            .iter()
            .take(16)
            .find(|v| v["sink"] == "MAIN" && v["connected"] == true)
    }) else {
        return result;
    };
    if let (Some(width @ 1..=8192), Some(height @ 1..=4320)) =
        (video["width"].as_u64(), video["height"].as_u64())
    {
        result.push(match height {
            2160 if matches!(width, 3840 | 4096) => "4K".into(),
            4320 => "8K".into(),
            _ => {
                let interlaced = video["scanType"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("interlaced"));
                format!("{height}{}", if interlaced { 'i' } else { 'p' })
            }
        });
    }
    if let Some(rate) = video["frameRate"]
        .as_f64()
        .filter(|r| (1.0..=500.0).contains(r))
    {
        result.push(format!("{} Hz", rate.round()));
    }
    let info = &video["videoInfo"];
    if let Some(hdr) = info["hdrType"].as_str().filter(|s| s.len() <= 32) {
        let label = match hdr.to_ascii_lowercase().as_str() {
            "none" | "sdr" => "SDR",
            "hdr" | "technicolorhdr" => "HDR",
            "hdr10" => "HDR10",
            "hdr10+" | "hdr10p" | "hdr10plus" | "hdr10_plus" => "HDR10+",
            "hlg" => "HLG",
            "dolby" | "dolbyhdr" | "dolbyvision" | "dolby_vision" => "Dolby Vision",
            _ => "",
        };
        if !label.is_empty() {
            result.push(label.into());
        }
    }
    if info["allmEnabled"] == true || info["allmEnabled"] == 1 {
        result.push("ALLM".into());
    }
    result
}

fn label(value: &Value, max_bytes: usize) -> Option<String> {
    let text = value.as_str()?;
    // Keep untrusted names on one line and reject hidden direction overrides.
    let unsafe_char = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            )
    };
    if text.len() > max_bytes || text.chars().any(unsafe_char) {
        return None;
    }
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn ip(value: &Value) -> Option<String> {
    let ip = value.as_str()?.parse::<IpAddr>().ok()?;
    (!ip.is_unspecified()).then(|| ip.to_string())
}

impl Network {
    fn parse(reply: &Value) -> Option<Self> {
        // Prefer wired if both are connected. Never mix fields from different links.
        let (wireless, link) = [(false, &reply["wired"]), (true, &reply["wifi"])]
            .into_iter()
            .find(|(_, link)| link["state"] == "connected")?;
        Some(Self {
            wireless,
            name: if wireless {
                label(&link["ssid"], 32)
            } else {
                None
            },
            internet: match link["onInternet"].as_str() {
                Some("yes") => Some(true),
                Some("no") => Some(false),
                _ => link["onInternet"].as_bool(),
            },
            address: ip(&link["ipAddress"]),
            dns: ip(&link["dns1"]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_sharing_needs_a_clear_answer() {
        let share = |reply| LanShare::parse(&reply);
        let wired = share(json!({"on":true,"device":"192.0.2.240"})).unwrap();
        assert_eq!(
            (wired.on, wired.device.as_deref()),
            (true, Some("192.0.2.240"))
        );
        assert_eq!(
            share(json!({"on":false,"device":""})).unwrap(),
            LanShare::default()
        );
        assert!(share(json!({"device":""})).is_err());
    }

    #[test]
    fn info_reads_only_requested_keys_and_exact_physical_sources() {
        for (app, expected) in [
            ("com.webos.app.hdmi2", Some("HDMI 2")),
            ("other.hdmi2", None),
        ] {
            let info = Status::read_info(|uri, payload| match uri {
                "luna://com.webos.service.tv.systemproperty/getSystemInfo" => {
                    assert_eq!(payload, json!({"keys":["modelName", "firmwareVersion"]}));
                    Some(json!({"modelName":" OLED ", "firmwareVersion":"02.03.04"}))
                }
                "luna://com.webos.applicationManager/getForegroundAppInfo" => {
                    assert_eq!(payload, json!({}));
                    Some(json!({"appId":app}))
                }
                "luna://com.webos.service.videooutput/getStatus" => {
                    assert_eq!(payload, json!({}));
                    Some(json!({"video":[{"sink":"MAIN", "connected":true, "frameRate":60}]}))
                }
                _ => panic!("unexpected request: {uri}"),
            });
            assert_eq!(info.source.as_deref(), expected);
            assert_eq!(info.signal, ["60 Hz"]);
            assert_eq!(info.model.as_deref(), Some("OLED"));
            assert_eq!(info.software.as_deref(), Some("02.03.04"));
            assert!(info.network.is_none());
        }
        let missing = Status::read_info(|_, _| None);
        assert!(missing.model.is_none() && missing.software.is_none());
        assert!(missing.source.is_none() && missing.signal.is_empty());
    }

    #[test]
    fn network_reports_one_connected_link_only() {
        let mut reply = json!({"wired":{"state":"disconnected"}, "wifi":{
            "state":"connected", "ssid":"寝室", "onInternet":"yes",
            "ipAddress":"192.0.2.8", "dns1":"192.0.2.1"
        }});
        let wifi = Network::parse(&reply).unwrap();
        assert!(wifi.wireless);
        assert_eq!(wifi.name.as_deref(), Some("寝室"));
        assert_eq!(wifi.internet, Some(true));
        assert_eq!(wifi.address.as_deref(), Some("192.0.2.8"));
        assert_eq!(wifi.dns.as_deref(), Some("192.0.2.1"));
        reply["wired"] = json!({"state":"connected", "ssid":"ignored", "onInternet":"no"});
        let wired = Network::parse(&reply).unwrap();
        assert!(!wired.wireless);
        assert_eq!(wired.internet, Some(false));
        assert!(wired.name.is_none() && wired.address.is_none() && wired.dns.is_none());
        reply["wired"] = Value::Null;
        reply["wifi"]["state"] = json!("disconnected");
        assert!(Network::parse(&reply).is_none());
    }

    #[test]
    fn bluetooth_lists_connected_paired_and_found_devices_from_last_to_first() {
        let device = |name: &str, id: u8, paired: bool, profiles: Value, class: u32| json!({"name":name, "address":format!("02:00:00:00:00:{id:02x}"), "paired":paired, "connectedProfiles":profiles, "classOfDevice":class});
        let mut found = vec![
            device("Controller", 1, true, json!(["gatt", "hid"]), 1288),
            device("Speaker", 2, false, json!([]), 0x24_0414),
            device("Keyboard", 3, true, json!([]), 9536),
            device("Neighbour's TV", 4, false, json!([]), 0),
            device("bad\nname", 5, true, json!([]), 0),
            device("02-00-00-00-00-06", 6, false, json!([]), 0),
            json!({"name":"no address", "paired":true}),
        ];
        let listed = devices(&json!({"devices":found}));
        assert_eq!(
            listed
                .iter()
                .map(|d| (d.name.as_str(), d.paired, d.connected, d.audio))
                .collect::<Vec<_>>(),
            [
                ("Neighbour's TV", false, false, false),
                ("Speaker", false, false, true),
                ("Keyboard", true, false, false),
                ("Controller", true, true, false)
            ]
        );
        for id in 10..30 {
            found.push(device("Other", id, false, json!([]), 1288));
        }
        let listed = devices(&json!({"devices":found}));
        assert_eq!(listed.len(), MAX_DEVICES);
        assert_eq!(listed.last().unwrap().name, "Controller");
        assert_eq!(listed[MAX_DEVICES - 2].name, "Keyboard");
        assert!(devices(&json!({})).is_empty());
    }

    #[test]
    fn malformed_metadata_is_absent() {
        for ssid in [
            "line\nbreak",
            "bidi\u{202e}",
            "\u{200b}",
            " ",
            &"x".repeat(33),
        ] {
            let link = Network::parse(&json!({"wifi":{
                "state":"connected", "ssid":ssid, "onInternet":"unknown",
                "ipAddress":"0.0.0.0", "dns1":"not an IP"
            }}))
            .unwrap();
            assert!(link.name.is_none() && link.internet.is_none());
            assert!(link.address.is_none() && link.dns.is_none());
        }
    }

    #[test]
    fn video_formats_do_not_upgrade_generic_hdr_or_partial_resolution() {
        for (raw, normalized) in [
            ("hdr", "HDR"),
            ("hdr10", "HDR10"),
            ("hdr10plus", "HDR10+"),
            ("dolbyHDR", "Dolby Vision"),
            ("hlg", "HLG"),
            ("none", "SDR"),
        ] {
            let reply = json!({"video":[{"sink":"MAIN","connected":true,"width":1920,"height":2160,"videoInfo":{"hdrType":raw}}]});
            assert_eq!(badges(&reply), ["2160p", normalized]);
        }
    }

    #[test]
    fn badges_are_bounded_and_only_describe_the_connected_main_video() {
        let reply = json!({"video":[
            {"sink":"SUB","connected":true,"frameRate":24},
            {"sink":"MAIN","connected":false,"frameRate":30},
            {"sink":"MAIN","connected":true,"width":3840,"height":2160,"frameRate":119.88,
             "videoInfo":{"hdrType":"HDR10+","allmEnabled":1}}
        ]});
        assert_eq!(badges(&reply), ["4K", "120 Hz", "HDR10+", "ALLM"]);
        assert!(
            badges(
                &json!({"video":[{"sink":"MAIN","connected":true,"frameRate":999999,
            "videoInfo":{"hdrType":"unknown", "allmEnabled":"false"}}]})
            )
            .is_empty()
        );
    }
}
