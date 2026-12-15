//! Оформлення лаунчера: налаштування вигляду, що зберігаються в config.json, і нативний
//! матеріал вікна Windows (Mica / Mica Alt / Acrylic) через DWM.
//!
//! Самі кольори, радіуси й відступи — у `ui/style.css` та `ui/js/theme.js`; тут лише перелік
//! дозволених значень, їх перевірка та все, що стосується системного вікна.

use std::sync::OnceLock;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use tauri::{Theme, WebviewWindow};

use crate::error::{fail, Result};
use crate::i18n::tr;

pub const THEME_MODES: [&str; 3] = ["dark", "light", "system"];
pub const MATERIALS: [&str; 4] = ["solid", "mica", "mica_alt", "acrylic"];
pub const GLASS_MODES: [&str; 3] = ["off", "subtle", "medium"];
pub const CORNERS: [&str; 3] = ["sharp", "default", "soft"];
pub const DENSITIES: [&str; 3] = ["compact", "comfortable", "spacious"];
pub const UI_SCALES: [u32; 3] = [90, 100, 110];
pub const HERO_DIMS: [&str; 3] = ["light", "medium", "deep"];
pub const CARD_STYLES: [&str; 3] = ["filled", "outlined", "glass"];
pub const MOTION_MODES: [&str; 3] = ["full", "reduced", "none"];
/// Вбудовані фони `ui/assets/bg/<id>.webp` (той самий перелік — `BACKDROPS` у `ui/js/assets.js`).
pub const BACKDROPS: [&str; 5] = ["def1", "def2", "def3", "def4", "def5"];
pub const BACKDROP_MODES: [&str; 2] = ["slideshow", "single"];

/// Windows 11 21H2: перша збірка з Mica.
const BUILD_MICA: u32 = 22_000;
/// Windows 11 22H2: офіційний `DWMWA_SYSTEMBACKDROP_TYPE` (Mica Alt і системний Acrylic).
const BUILD_BACKDROP: u32 = 22_621;

/// Полотно вікна (збігається з `--bg` у `ui/style.css`): ним WebView2 зафарбований, доки
/// сторінка ще не намальована, і під напівпрозорим фоном, якщо матеріал недоступний.
const CANVAS_DARK: (u8, u8, u8) = (0x0d, 0x0f, 0x12);
const CANVAS_LIGHT: (u8, u8, u8) = (0xf2, 0xf4, 0xf8);

// ───────────────────────────── налаштування ─────────────────────────────

/// Вигляд інтерфейсу. Кожне поле має стандартне значення, тож конфіг будь-якої старішої версії
/// читається без змін, а стандартні значення разом дають звичний вигляд Terrapolis.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Appearance {
    /// `dark` | `light` | `system` (стежити за Windows).
    pub theme_mode: String,
    /// Матеріал вікна: `solid` | `mica` | `mica_alt` | `acrylic`.
    pub backdrop_material: String,
    /// Матове скло ключових панелей: `off` | `subtle` | `medium`.
    pub glass_mode: String,
    /// Власний акцент `#rrggbb` для палітри `custom` (порожньо — не обрано).
    pub custom_accent: String,
    pub corner_radius: String,
    pub ui_density: String,
    /// Масштаб інтерфейсу у відсотках (див. [`UI_SCALES`]).
    pub ui_scale: u32,
    /// Затемнення банера головної картки.
    pub hero_dim: String,
    /// Легке акцентне підсвічування головної картки.
    pub hero_accent: bool,
    /// Картки списків: `filled` | `outlined` | `glass`.
    pub card_style: String,
    pub motion_mode: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme_mode: "dark".into(),
            backdrop_material: "solid".into(),
            glass_mode: "off".into(),
            custom_accent: String::new(),
            corner_radius: "default".into(),
            ui_density: "comfortable".into(),
            ui_scale: 100,
            hero_dim: "medium".into(),
            hero_accent: true,
            card_style: "filled".into(),
            motion_mode: "full".into(),
        }
    }
}

impl Appearance {
    /// Значення із config.json: невідоме (пошкоджений файл, новіша версія) стає стандартним.
    pub fn normalize(&mut self) {
        let standard = Self::default();
        fn fix(value: &mut String, allowed: &[&str], standard: String) {
            if !allowed.contains(&value.as_str()) {
                *value = standard;
            }
        }
        fix(&mut self.theme_mode, &THEME_MODES, standard.theme_mode);
        fix(
            &mut self.backdrop_material,
            &MATERIALS,
            standard.backdrop_material,
        );
        fix(&mut self.glass_mode, &GLASS_MODES, standard.glass_mode);
        fix(&mut self.corner_radius, &CORNERS, standard.corner_radius);
        fix(&mut self.ui_density, &DENSITIES, standard.ui_density);
        fix(&mut self.hero_dim, &HERO_DIMS, standard.hero_dim);
        fix(&mut self.card_style, &CARD_STYLES, standard.card_style);
        fix(&mut self.motion_mode, &MOTION_MODES, standard.motion_mode);
        if !UI_SCALES.contains(&self.ui_scale) {
            self.ui_scale = standard.ui_scale;
        }
        self.custom_accent = normalize_hex(&self.custom_accent).unwrap_or_default();
    }

    /// Значення з інтерфейсу: невідоме — помилка, а не тиха заміна. Колір повертається
    /// в канонічному вигляді (`#rrggbb`).
    pub fn checked(&self) -> Result<Self> {
        if !self.custom_accent.trim().is_empty() && normalize_hex(&self.custom_accent).is_none() {
            return fail(tr(
                "Некоректний колір — потрібен HEX на зразок #3cc46f",
                "Invalid colour — use a HEX value like #3cc46f",
            ));
        }
        let mut clean = self.clone();
        clean.normalize();
        let mut given = self.clone();
        given.custom_accent = clean.custom_accent.clone();
        if clean != given {
            return fail("unknown appearance value");
        }
        Ok(clean)
    }
}

/// Стандартний фон головної картки — для збірок, які не мають власного (вибір — ПКМ по фону).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Backdrop {
    /// `slideshow` — картинки з `pool` по черзі; `single` — завжди `active`.
    pub mode: String,
    pub pool: Vec<String>,
    pub active: String,
}

impl Default for Backdrop {
    fn default() -> Self {
        Self {
            mode: BACKDROP_MODES[0].into(),
            pool: BACKDROPS.map(String::from).to_vec(),
            active: BACKDROPS[0].into(),
        }
    }
}

impl Backdrop {
    /// Невідоме стає стандартним, `pool` — без повторів, у порядку [`BACKDROPS`] і ніколи не порожній.
    pub fn normalize(&mut self) {
        let standard = Self::default();
        if !BACKDROP_MODES.contains(&self.mode.as_str()) {
            self.mode = standard.mode;
        }
        if !BACKDROPS.contains(&self.active.as_str()) {
            self.active = standard.active;
        }
        let known = standard.pool.iter().filter(|id| self.pool.contains(id));
        let known: Vec<String> = known.cloned().collect();
        self.pool = if known.is_empty() { standard.pool } else { known };
    }

    /// Значення з інтерфейсу: невідоме — помилка, а не тиха заміна (як [`Appearance::checked`]).
    pub fn checked(&self) -> Result<Self> {
        let mut clean = self.clone();
        clean.normalize();
        if clean != *self {
            return fail("unknown backdrop value");
        }
        Ok(clean)
    }
}

/// Читає блок вигляду із config.json. Зіпсований блок (не той тип поля) не має коштувати гравцеві
/// решти конфігу — акаунта, ніків і проєкту, тож замість помилки повертаються стандартні значення.
pub fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(
    deserializer: D,
) -> std::result::Result<T, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// `#rgb`, `#rrggbb` (з `#` чи без, будь-який регістр) → `#rrggbb`; усе інше — `None`.
pub fn normalize_hex(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let digits = raw.strip_prefix('#').unwrap_or(raw);
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let full: String = match digits.len() {
        6 => digits.to_string(),
        3 => digits.chars().flat_map(|c| [c, c]).collect(),
        _ => return None,
    };
    Some(format!("#{}", full.to_ascii_lowercase()))
}

// ───────────────────────────── матеріал вікна ─────────────────────────────

/// Мінімальна збірка Windows для матеріалу (`None` — такого матеріалу немає).
fn required_build(material: &str) -> Option<u32> {
    match material {
        "solid" => Some(0),
        "mica" => Some(BUILD_MICA),
        "mica_alt" | "acrylic" => Some(BUILD_BACKDROP),
        _ => None,
    }
}

/// Матеріали, які ця збірка Windows уміє малювати. `solid` працює завжди.
fn supported_materials(build: u32) -> Vec<&'static str> {
    MATERIALS
        .into_iter()
        .filter(|material| required_build(material).is_some_and(|needed| build >= needed))
        .collect()
}

/// Обраний матеріал, якщо він доступний, інакше — безпечний `solid`.
fn effective_material(wanted: &str, build: u32) -> &'static str {
    supported_materials(build)
        .into_iter()
        .find(|material| *material == wanted)
        .unwrap_or("solid")
}

/// Номер збірки Windows (`CurrentBuildNumber`); 0 — невідомо або не Windows, тобто лише `solid`.
fn windows_build() -> u32 {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| read_windows_build().unwrap_or(0))
}

#[cfg(windows)]
fn read_windows_build() -> Option<u32> {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let mut buffer = [0u16; 32];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return None;
    }
    let chars = (size as usize / 2).min(buffer.len());
    String::from_utf16_lossy(&buffer[..chars])
        .trim_end_matches('\0')
        .trim()
        .parse()
        .ok()
}

#[cfg(not(windows))]
fn read_windows_build() -> Option<u32> {
    None
}

/// Атрибути DWM: темна рамка й матеріал. Помилку повертаємо, щоб інтерфейс не лишився прозорим
/// над порожнім вікном.
#[cfg(windows)]
mod dwm {
    use std::ffi::c_void;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TABBEDWINDOW,
        DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWINDOWATTRIBUTE,
    };

    /// Mica у Windows 11 21H2 (збірки 22000–22620), де ще немає `DWMWA_SYSTEMBACKDROP_TYPE`.
    const DWMWA_MICA_EFFECT: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(1029);

    fn set(hwnd: isize, attribute: DWMWINDOWATTRIBUTE, value: i32) -> windows::core::Result<()> {
        unsafe {
            DwmSetWindowAttribute(
                HWND(hwnd as *mut c_void),
                attribute,
                (&value as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            )
        }
    }

    pub fn set_dark_frame(hwnd: isize, dark: bool) -> windows::core::Result<()> {
        set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark))
    }

    pub fn set_material(hwnd: isize, material: &str, build: u32) -> windows::core::Result<()> {
        if build >= super::BUILD_BACKDROP {
            let kind = match material {
                "mica" => DWMSBT_MAINWINDOW,
                "mica_alt" => DWMSBT_TABBEDWINDOW,
                "acrylic" => DWMSBT_TRANSIENTWINDOW,
                _ => DWMSBT_NONE,
            };
            return set(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, kind.0);
        }
        if build >= super::BUILD_MICA {
            return set(hwnd, DWMWA_MICA_EFFECT, i32::from(material == "mica"));
        }
        Ok(())
    }
}

/// `prefers-color-scheme` самої сторінки. «Авто» повертає WebView2 до теми Windows: інакше після
/// явної темної чи світлої режим «Як у системі» бачив би попередній вибір.
fn set_page_scheme(window: &WebviewWindow, theme: Option<Theme>) {
    #[cfg(windows)]
    {
        let _ = window.with_webview(move |webview| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::{
                ICoreWebView2_13, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
                COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
                COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
            };
            use windows::core::Interface;
            let scheme = match theme {
                Some(Theme::Dark) => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
                Some(_) => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
                None => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
            };
            let profile = webview
                .controller()
                .CoreWebView2()
                .and_then(|core| core.cast::<ICoreWebView2_13>())
                .and_then(|core| core.Profile());
            if let Ok(profile) = profile {
                let _ = profile.SetPreferredColorScheme(scheme);
            }
        });
    }
    #[cfg(not(windows))]
    let _ = (window, theme);
}

/// Фон WebView2: непрозоре полотно теми або повністю прозорий — щоб крізь сторінку було видно матеріал.
fn set_page_background(window: &WebviewWindow, dark: bool, transparent: bool) {
    let (r, g, b) = if dark { CANVAS_DARK } else { CANVAS_LIGHT };
    let color = if transparent {
        tauri::window::Color(0, 0, 0, 0)
    } else {
        tauri::window::Color(r, g, b, 255)
    };
    let _ = window.set_background_color(Some(color));
}

/// Що справді застосовано: інтерфейс робить своє полотно напівпрозорим лише за `material`,
/// а не за бажаним значенням.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct AppliedAppearance {
    pub material: &'static str,
    /// Обраний матеріал недоступний — залишився `solid`.
    pub fallback: bool,
    pub dark: bool,
}

/// Тема рамки, матеріал і фон вікна. Порядок такий, щоб прозора сторінка ніколи не опинилася
/// над вікном без матеріалу: вмикаємо спершу матеріал, вимикаємо — спершу прозорість.
pub fn apply(window: &WebviewWindow, theme_mode: &str, material: &str) -> AppliedAppearance {
    let theme = match theme_mode {
        "dark" => Some(Theme::Dark),
        "light" => Some(Theme::Light),
        _ => None,
    };
    let _ = window.set_theme(theme);
    set_page_scheme(window, theme);
    let dark = match theme {
        Some(theme) => theme == Theme::Dark,
        None => window
            .theme()
            .map(|theme| theme == Theme::Dark)
            .unwrap_or(true),
    };

    let build = windows_build();
    let mut active = effective_material(material, build);
    #[cfg(windows)]
    {
        let Some(hwnd) = crate::commands::window_handle(window) else {
            set_page_background(window, dark, false);
            return AppliedAppearance {
                material: "solid",
                fallback: material != "solid",
                dark,
            };
        };
        let _ = dwm::set_dark_frame(hwnd, dark);
        if active != "solid" && dwm::set_material(hwnd, active, build).is_err() {
            active = "solid";
        }
        set_page_background(window, dark, active != "solid");
        if active == "solid" {
            let _ = dwm::set_material(hwnd, "solid", build);
        }
    }
    #[cfg(not(windows))]
    {
        active = "solid";
        set_page_background(window, dark, false);
    }
    AppliedAppearance {
        material: active,
        fallback: active != material,
        dark,
    }
}

// ───────────────────────────── команди ─────────────────────────────

/// Застосовує тему рамки й матеріал до вікна (нічого не зберігає — це робить `save_settings`).
#[tauri::command]
pub async fn apply_window_appearance(
    window: WebviewWindow,
    theme_mode: String,
    backdrop_material: String,
) -> Result<AppliedAppearance> {
    check_window_values(&theme_mode, &backdrop_material)?;
    Ok(apply(&window, &theme_mode, &backdrop_material))
}

fn check_window_values(theme_mode: &str, material: &str) -> Result<()> {
    if !THEME_MODES.contains(&theme_mode) {
        return fail("unknown theme mode");
    }
    if !MATERIALS.contains(&material) {
        return fail("unknown window material");
    }
    Ok(())
}

#[derive(Serialize)]
pub struct WindowMaterials {
    /// Збірка Windows (0 — невідома).
    pub build: u32,
    pub supported: Vec<&'static str>,
}

/// Матеріали, доступні на цьому ПК: решту інтерфейс показує вимкненими з поясненням.
#[tauri::command]
pub async fn get_supported_window_materials() -> Result<WindowMaterials> {
    let build = windows_build();
    Ok(WindowMaterials {
        build,
        supported: supported_materials(build),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_backdrop_is_bundled() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/assets/bg");
        for id in BACKDROPS {
            for file in [format!("{id}.webp"), format!("thumb/{id}.webp")] {
                let bytes = std::fs::read(dir.join(&file)).expect(&file);
                assert_eq!(&bytes[8..12], b"WEBP", "{file}");
            }
        }
    }

    #[test]
    fn backdrop_values_are_checked() {
        let set = |mode: &str, pool: &[&str], active: &str| Backdrop {
            mode: mode.into(),
            pool: pool.iter().map(|id| id.to_string()).collect(),
            active: active.into(),
        };
        assert!(Backdrop::default().checked().is_ok());
        assert!(set("single", &["def2"], "def3").checked().is_ok());
        for bad in [
            set("shuffle", &["def1"], "def1"),
            set("slideshow", &[], "def1"),
            set("slideshow", &["def1", "def1"], "def1"),
            set("slideshow", &["def99"], "def1"),
            set("single", &["def1"], "../def1"),
        ] {
            assert!(bad.checked().is_err(), "{bad:?}");
        }
        let mut mixed = set("slideshow", &["def4", "def99", "def2", "def4"], "");
        mixed.normalize();
        assert_eq!(mixed, set("slideshow", &["def2", "def4"], "def1"));
    }

    #[test]
    fn hex_colours_are_normalized() {
        for (raw, clean) in [
            ("#3cc46f", "#3cc46f"),
            ("3CC46F", "#3cc46f"),
            (" #E11D48 ", "#e11d48"),
            ("#fff", "#ffffff"),
            ("0aF", "#00aaff"),
        ] {
            assert_eq!(normalize_hex(raw).as_deref(), Some(clean), "{raw}");
        }
        for bad in [
            "",
            "#",
            "#12",
            "#1234",
            "#12345",
            "#1234567",
            "#12345678",
            "#ggg",
            "##fff",
            "red",
            "#3cc46f;",
            "#ффф",
            "rgb(1,2,3)",
            "var(--x)",
            "url(https://example.com)",
        ] {
            assert_eq!(normalize_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn materials_depend_on_the_windows_build() {
        // Windows 10 22H2 і невідома система — лише суцільний фон.
        assert_eq!(supported_materials(0), ["solid"]);
        assert_eq!(supported_materials(19_045), ["solid"]);
        assert_eq!(supported_materials(21_999), ["solid"]);
        // Windows 11 21H2 — Mica; 22H2 і новіші — усе.
        assert_eq!(supported_materials(22_000), ["solid", "mica"]);
        assert_eq!(supported_materials(22_620), ["solid", "mica"]);
        assert_eq!(supported_materials(22_621), MATERIALS);
        assert_eq!(supported_materials(26_200), MATERIALS);
    }

    #[test]
    fn unsupported_material_falls_back_to_solid() {
        assert_eq!(effective_material("mica", 19_045), "solid");
        assert_eq!(effective_material("mica_alt", 22_000), "solid");
        assert_eq!(effective_material("acrylic", 22_000), "solid");
        assert_eq!(effective_material("mica", 22_000), "mica");
        assert_eq!(effective_material("mica_alt", 22_621), "mica_alt");
        assert_eq!(effective_material("acrylic", 22_621), "acrylic");
        assert_eq!(effective_material("plasma", 26_200), "solid");
    }

    #[test]
    fn window_command_rejects_unknown_values() {
        for mode in THEME_MODES {
            for material in MATERIALS {
                assert!(check_window_values(mode, material).is_ok());
            }
        }
        assert!(check_window_values("neon", "mica").is_err());
        assert!(check_window_values("dark", "Mica").is_err());
        assert!(check_window_values("", "").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_build_is_read_from_the_registry() {
        // Лаунчер працює лише на Windows 10+ (перша збірка — 10240).
        assert!(windows_build() >= 10_240, "{}", windows_build());
    }

    #[test]
    fn defaults_are_valid_and_unknown_values_become_default() {
        let standard = Appearance::default();
        assert_eq!(standard.checked().unwrap(), standard);

        let mut broken = Appearance {
            theme_mode: "neon".into(),
            backdrop_material: "plasma".into(),
            glass_mode: "max".into(),
            custom_accent: "javascript:alert(1)".into(),
            corner_radius: "round".into(),
            ui_density: "tiny".into(),
            ui_scale: 400,
            hero_dim: "black".into(),
            hero_accent: false,
            card_style: "3d".into(),
            motion_mode: "wild".into(),
        };
        assert!(broken.checked().is_err());
        broken.normalize();
        assert_eq!(
            broken,
            Appearance {
                hero_accent: false,
                ..Appearance::default()
            }
        );
    }

    #[test]
    fn every_allowed_value_is_accepted() {
        let base = Appearance::default;
        for value in THEME_MODES {
            assert!(Appearance {
                theme_mode: value.into(),
                ..base()
            }
            .checked()
            .is_ok());
        }
        for value in MATERIALS {
            assert!(Appearance {
                backdrop_material: value.into(),
                ..base()
            }
            .checked()
            .is_ok());
        }
        for value in GLASS_MODES {
            assert!(Appearance {
                glass_mode: value.into(),
                ..base()
            }
            .checked()
            .is_ok());
        }
        for value in CORNERS {
            assert!(Appearance {
                corner_radius: value.into(),
                ..base()
            }
            .checked()
            .is_ok());
        }
        for value in DENSITIES {
            assert!(Appearance {
                ui_density: value.into(),
                ..base()
            }
            .checked()
            .is_ok());
        }
        for value in UI_SCALES {
            assert!(Appearance {
                ui_scale: value,
                ..base()
            }
            .checked()
            .is_ok());
        }
        for value in HERO_DIMS {
            assert!(Appearance {
                hero_dim: value.into(),
                ..base()
            }
            .checked()
            .is_ok());
        }
        for value in CARD_STYLES {
            assert!(Appearance {
                card_style: value.into(),
                ..base()
            }
            .checked()
            .is_ok());
        }
        for value in MOTION_MODES {
            assert!(Appearance {
                motion_mode: value.into(),
                ..base()
            }
            .checked()
            .is_ok());
        }
    }

    #[test]
    fn accent_is_stored_in_canonical_form() {
        let look = Appearance {
            custom_accent: "F0A".into(),
            ..Appearance::default()
        };
        assert_eq!(look.checked().unwrap().custom_accent, "#ff00aa");
        let empty = Appearance {
            custom_accent: "  ".into(),
            ..Appearance::default()
        };
        assert_eq!(empty.checked().unwrap().custom_accent, "");
        for bad in ["#12", "blue", "#12345g"] {
            assert!(
                Appearance {
                    custom_accent: bad.into(),
                    ..Appearance::default()
                }
                .checked()
                .is_err(),
                "{bad}"
            );
        }
    }
}
