//! What the webOS skin takes from the TV: its menu settings and its own typeface
//! and icons. LG's font is read from the TV and never bundled:
//! without it (desktop, other firmware) the skin keeps the bundled Inter.
use crate::{font::Font, renderer::TextStyle};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// Font weights from here on name an LG face: 5400 Regular, 5600 SemiBold.
pub const FIRST: u16 = 5000;
const REGULAR: u16 = FIRST + 400;
const SEMI_BOLD: u16 = FIRST + 600;
const ICONS: u16 = FIRST + 1;

/// The TV's "Menu Transparency" is on and "High Contrast" is off until the TV says otherwise.
static SOLID_MENUS: AtomicBool = AtomicBool::new(false);
static HIGH_CONTRAST: AtomicBool = AtomicBool::new(false);

/// Takes both settings from a settingsservice reply; an update names only what changed.
/// Returns whether either is different now.
#[cfg_attr(not(feature = "webos"), allow(dead_code))]
pub fn read_menu_settings(reply: &Value) -> bool {
    let read = |key: &str, on: &str, setting: &AtomicBool| {
        reply["settings"][key].as_str().is_some_and(|value| {
            let value = value == on;
            setting.swap(value, Ordering::Relaxed) != value
        })
    };
    let solid = read("menuTransparency", "off", &SOLID_MENUS);
    let contrast = read("highContrast", "on", &HIGH_CONTRAST);
    solid || contrast
}

pub fn high_contrast() -> bool {
    HIGH_CONTRAST.load(Ordering::Relaxed)
}

/// As in LG's menus, high contrast makes them solid too.
pub fn solid_menus() -> bool {
    SOLID_MENUS.load(Ordering::Relaxed) || high_contrast()
}

/// Marks the vector path of an icon that comes from LG's font instead of Luma's files.
pub const ICON_PREFIX: &str = "lg:ui-icons/";

#[derive(Default)]
struct Context {
    active: bool,
    fonts: HashMap<u16, Option<Font>>,
    advances: HashMap<(u16, char), Option<f32>>,
}

thread_local! {
    static CONTEXT: RefCell<Context> = RefCell::default();
}

/// Text styles created and measured from now on belong to the webOS skin (or not).
pub fn activate(active: bool) {
    CONTEXT.with_borrow_mut(|context| context.active = active);
}

pub fn active() -> bool {
    CONTEXT.with_borrow(|context| context.active)
}

/// The skin's counterpart of one of Luma's text styles: LG writes list items in 30 px,
/// their values and hints in 24 px, all without extra letter-spacing.
pub fn style(style: TextStyle) -> TextStyle {
    if !active() {
        return style;
    }
    let size = if style.size == 20.8 {
        if style.weight >= 500 { 30. } else { 24. }
    } else if style.size == 18.4 {
        24.
    } else if style.size == 15.2 {
        21.
    } else {
        style.size
    };
    let weight = if style.weight >= 450 {
        SEMI_BOLD
    } else {
        REGULAR
    };
    TextStyle {
        size,
        ..if bytes(weight).is_some() {
            style.weight(weight).tracking(0.)
        } else {
            style
        }
    }
}

/// Width of a character at 1 px, or None when the LG face has no such glyph.
pub fn advance(weight: u16, character: char) -> Option<f32> {
    CONTEXT.with_borrow_mut(|context| {
        if let Some(&width) = context.advances.get(&(weight, character)) {
            return width;
        }
        let font = context
            .fonts
            .entry(weight)
            .or_insert_with(|| load(weight).ok());
        let width = font
            .as_ref()
            .filter(|font| font.lookup_glyph_index(character) != 0)
            .map(|font| font.metrics(character, 1.).advance_width);
        context.advances.insert((weight, character), width);
        width
    })
}

/// The character of LG's icon font that shows one of Luma's menu icons. Icons without a
/// counterpart (brands, weather, eye) keep Luma's drawing.
fn icon_character(name: &str) -> Option<char> {
    char::from_u32(match name {
        "arrow" => 0xEFFF0,
        "arrow-up-down" => 0xEFFEB,
        "back" => 0xEFFF3,
        "bell" => 0xF0105,
        "check" => 0x2713,
        "heart" => 0x2661,
        "heart-filled" => 0x2665,
        "chevron-down" => 0xEFFF2,
        "chevron-up" => 0xEFFF1,
        "chevron-left" => 0xEFFF3,
        "circle-minus" => 0xF0025,
        "clock" => 0xF0147,
        "close" => 0xEFFF5,
        "contrast" => 0xF0151,
        "copyright" => 0xF00AB,
        "gaming" => 0xF0132,
        "globe" => 0xF013C,
        "grid" => 0xF0160,
        "guest-wifi" => 0xF013A,
        "info" => 0xF00AB,
        "input-usb" => 0xF0177,
        "language" => 0xF0124,
        "left" => 0xEFFEF,
        "light" => 0xF014C,
        "link" => 0xF012F,
        "motion" => 0xF012A,
        "panels-top-left" => 0xF016C,
        "picture" => 0xF00BA,
        "power" => 0xF0146,
        "refresh" => 0xF015D,
        "refresh-off" => 0xF00E1,
        "remote-control" => 0xF014B,
        "right" => 0xEFFF4,
        "screen-power" => 0xF0127,
        "search" => 0xEFFF6,
        "settings" => 0xF002B,
        "slide-card" => 0xF0128,
        "sparkles" => 0xF002A,
        "text-cursor-input" => 0xF0149,
        "tone" => 0xF013D,
        "tv" => 0xF013B,
        "tv-input" => 0xF002C,
        "tv-settings" => 0xF0152,
        "type" => 0xF0149,
        "upload" => 0xF012C,
        "volume" => 0xF013D,
        "wifi" => 0xF0119,
        _ => return None,
    })
}

/// LG's HDMI symbol is a picture, not a character of the icon font.
pub fn hdmi_picture() -> Option<&'static str> {
    static PICTURE: OnceLock<Option<String>> = OnceLock::new();
    PICTURE
        .get_or_init(|| {
            let path = std::env::var_os("LUMA_LG_FONTS").map_or_else(
                || {
                    PathBuf::from(
                        "/usr/palm/applications/com.webos.app.homeconnect/assets/2k/small/light",
                    )
                },
                PathBuf::from,
            );
            let path = path.join("hdmigeneric.png");
            path.is_file().then(|| path.to_string_lossy().into_owned())
        })
        .as_deref()
}

/// Whether the TV has LG's own drawing of this icon.
pub fn has_icon(name: &str) -> bool {
    icon_character(name).is_some() && bytes(ICONS).is_some()
}

/// An LG icon as triangles inside a 1 × 1 square, laid out like Luma's vector artwork.
pub fn icon(name: &str) -> Result<Vec<f32>, String> {
    let character = icon_character(name).ok_or("No such LG icon")?;
    let font = load(ICONS)?;
    if font.lookup_glyph_index(character) == 0 {
        return Err(format!("LG's icon font lacks {name}"));
    }
    let middle = font
        .horizontal_line_metrics(1.)
        .map_or(0.5, |metrics| (metrics.ascent + metrics.descent) / 2.);
    let left = (1. - font.metrics(character, 1.).advance_width) / 2.;
    Ok(font
        .geometry(character)?
        .iter()
        .flat_map(|vertex| {
            [
                vertex.position.x + left,
                vertex.position.y + middle + 0.5,
                vertex.offset[0],
                vertex.offset[1],
                1.,
                1.,
                1.,
                1.,
                vertex.coverage,
            ]
        })
        .collect())
}

pub fn load(weight: u16) -> Result<Font, String> {
    Font::from_static(bytes(weight).ok_or("The TV's own font is unavailable")?)
}

fn bytes(weight: u16) -> Option<&'static [u8]> {
    static REGULAR_FACE: OnceLock<Option<&'static [u8]>> = OnceLock::new();
    static SEMI_BOLD_FACE: OnceLock<Option<&'static [u8]>> = OnceLock::new();
    static ICON_FACE: OnceLock<Option<&'static [u8]>> = OnceLock::new();
    let (face, name) = match weight {
        ICONS => (&ICON_FACE, "Sandstone_Icons.ttf"),
        SEMI_BOLD => (&SEMI_BOLD_FACE, "LG_Smart_UI-SemiBold.ttf"),
        _ => (&REGULAR_FACE, "LG_Smart_UI-Regular.ttf"),
    };
    *face.get_or_init(|| {
        let directory = std::env::var_os("LUMA_LG_FONTS")
            .map_or_else(|| PathBuf::from("/usr/share/fonts"), PathBuf::from);
        let bytes = map(&directory.join(name))?;
        Font::from_static(bytes).is_ok().then_some(bytes)
    })
}

/// The faces are almost 3 MB each, of which a screen needs a few pages: map, do not read.
#[cfg(all(feature = "webos", unix))]
fn map(path: &std::path::Path) -> Option<&'static [u8]> {
    use std::os::fd::AsRawFd;
    let file = std::fs::File::open(path).ok()?;
    let length = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if length == 0 {
        return None;
    }
    // SAFETY: a private read-only mapping of a file on the TV's read-only system partition,
    // checked for MAP_FAILED and never unmapped.
    unsafe {
        let start = libc::mmap(
            std::ptr::null_mut(),
            length,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        );
        (start != libc::MAP_FAILED)
            .then(|| std::slice::from_raw_parts(start.cast::<u8>().cast_const(), length))
    }
}

#[cfg(not(all(feature = "webos", unix)))]
fn map(path: &std::path::Path) -> Option<&'static [u8]> {
    std::fs::read(path)
        .ok()
        .map(|bytes| &*Box::leak(bytes.into_boxed_slice()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_webos_skin_uses_lg_sizes() {
        let title = TextStyle::new(20.8).weight(550).tracking(-0.02);
        activate(false);
        assert_eq!(style(title).size, 20.8);
        assert_eq!(style(title).weight, 550);
        activate(true);
        let lg = style(title);
        assert_eq!(lg.size, 30.);
        assert_eq!(style(TextStyle::new(18.4).weight(450)).size, 24.);
        // Without LG's font on this machine the bundled face stays selected.
        assert_eq!(lg.weight >= FIRST, bytes(SEMI_BOLD).is_some());
        activate(false);
    }

    #[test]
    fn menu_settings_follow_partial_replies() {
        let reply = |settings| serde_json::json!({"returnValue": true, "settings": settings});
        assert!(!read_menu_settings(&reply(serde_json::json!({
            "highContrast": "off", "menuTransparency": "on"
        }))));
        assert!(!solid_menus() && !high_contrast());
        assert!(read_menu_settings(&reply(
            serde_json::json!({"menuTransparency": "off"})
        )));
        assert!(solid_menus() && !high_contrast());
        assert!(read_menu_settings(&reply(serde_json::json!({
            "highContrast": "on", "menuTransparency": "on"
        }))));
        assert!(solid_menus() && high_contrast());
        assert!(!read_menu_settings(
            &serde_json::json!({"returnValue": false})
        ));
        assert!(read_menu_settings(&reply(
            serde_json::json!({"highContrast": "off"})
        )));
        assert!(!solid_menus());
    }

    #[test]
    fn icons_fall_back_to_lumas_drawings() {
        for name in ["settings", "right", "chevron-left", "left", "arrow"] {
            assert!(icon_character(name).is_some());
            assert_eq!(has_icon(name), bytes(ICONS).is_some());
        }
        assert!(!has_icon("input-playstation"));
        assert!(icon("input-playstation").is_err());
    }
}
