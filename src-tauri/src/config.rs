use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};

use crate::appearance::{self, Appearance, Backdrop};
use crate::constants::{DEFAULT_GAME_LANG, DEFAULT_PRESET, DEFAULT_UI_LANG};
use crate::error::{fail, AppError, Result};
use crate::i18n::tr;

pub const PRESETS: [&str; 4] = ["low", "medium", "high", "ultra"];
/// Кольорові палітри (акцент інтерфейсу). Самі кольори — у `ui/js/theme.js` (THEMES).
pub const THEMES: [&str; 12] = [
    "emerald", "cobalt", "amber", "ruby", "amethyst", "graphite", "ocean", "sakura", "mint", "indigo",
    "terracotta", "mono",
];
pub const DEFAULT_THEME: &str = "emerald";
/// Палітра з власним акцентом гравця (`Appearance::custom_accent`).
pub const CUSTOM_THEME: &str = "custom";

/// Чи можна зберегти таку палітру: готова — завжди, `custom` — лише разом із коректним HEX.
pub fn is_theme(theme: &str, custom_accent: &str) -> bool {
    THEMES.contains(&theme) || (theme == CUSTOM_THEME && appearance::normalize_hex(custom_accent).is_some())
}
/// Макети головного вікна: перший — стандартний.
pub const LAYOUT_MODES: [&str; 2] = ["classic", "redesigned"];
pub const UI_LANGS: [&str; 3] = ["uk", "en", "ru"];
pub const GAME_LANGS: [&str; 10] = [
    "uk_ua", "en_us", "en_gb", "pl_pl", "de_de", "fr_fr", "es_es", "cs_cz", "ru_ru", "be_by",
];

/// Версія формату config.json: 0 — до v0.4.1 (незалежні профілі), 2 — єдиний акаунт `@username`.
pub const CONFIG_SCHEMA: u32 = 2;
/// Скільки акаунтів, з яких вийшли, лаунчер пам'ятає на цьому ПК.
const MAX_REMEMBERED: usize = 10;

fn default_ram() -> u32 {
    4096
}

fn default_preset() -> String {
    DEFAULT_PRESET.to_string()
}

fn default_ui_lang() -> String {
    DEFAULT_UI_LANG.to_string()
}

fn default_game_lang() -> String {
    DEFAULT_GAME_LANG.to_string()
}

fn default_theme() -> String {
    DEFAULT_THEME.to_string()
}

fn default_true() -> bool {
    true
}

/// Ігровий нік усередині акаунта Terrapolis (з власним скіном) — під ним гравець заходить
/// у Minecraft. До v0.4.1 це були окремі «профілі»; формат запису той самий, тож старі ніки
/// та скіни (`skins/<id>.png`) переносяться без змін.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Profile {
    pub id: String,
    pub nickname: String,
    #[serde(default)]
    pub has_skin: bool,
}

/// Акаунт, з якого гравець вийшов на цьому комп'ютері: токен і ніки лишаються локально,
/// тож повторний вхід з тим самим `@username` повертає все як було.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RememberedAccount {
    pub username: String,
    #[serde(default)]
    pub account_id: String,
    pub account_token: String,
    /// Незавершена заміна токена (див. [`Config::pending_token`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pending_token: String,
    #[serde(default)]
    pub characters: Vec<Profile>,
    #[serde(default)]
    pub active_character: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ProjectBinding {
    /// Код, який увів гравець (як показувати в інтерфейсі).
    pub code: String,
    #[serde(default)]
    pub name: String,
    /// Повне https-посилання на instances.json (або manifest.json старого формату).
    pub index_url: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    /// Старе поле з версії 0.1 — переноситься у ніки й більше не зберігається.
    #[serde(rename = "nickname", default, skip_serializing)]
    pub legacy_nickname: String,
    /// Формат файлу (див. [`CONFIG_SCHEMA`]). Відсутнє поле = конфіг до v0.4.1.
    #[serde(default)]
    pub schema: u32,
    /// UUID акаунта в Supabase (порожньо — акаунт створено офлайн і ще не зареєстровано).
    #[serde(default)]
    pub account_id: String,
    /// Унікальний логін лаунчера `@username` (3–20 символів `[A-Za-z0-9_]`).
    #[serde(default)]
    pub username: String,
    /// Випадковий 32-байтний секрет (hex). Сервер зберігає лише його SHA-256.
    #[serde(default)]
    pub account_token: String,
    /// Новий токен, надісланий у `rotate_token`, відповідь на який ще не отримано. Зберігається
    /// ДО запиту: якщо відповідь загубиться, сервер уже може знати лише новий хеш — без цієї
    /// копії акаунт було б втрачено. Heartbeat доводить заміну до кінця.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pending_token: String,
    /// `@username` підтверджено сервером (`register_account`).
    #[serde(default)]
    pub account_synced: bool,
    /// Офлайн-створений `@username` виявився зайнятим — треба обрати інший.
    #[serde(default)]
    pub account_conflict: bool,
    /// Акаунти, з яких вийшли на цьому ПК.
    #[serde(default)]
    pub remembered: Vec<RememberedAccount>,
    /// Ігрові ніки та скіни акаунта. До v0.4.1 поле називалося `profiles`.
    #[serde(rename = "characters", alias = "profiles", default)]
    pub profiles: Vec<Profile>,
    #[serde(rename = "active_character", alias = "active_profile", default)]
    pub active_profile: String,
    #[serde(default = "default_ram")]
    pub ram_mb: u32,
    #[serde(default)]
    pub project: Option<ProjectBinding>,
    #[serde(default)]
    pub active_instance: String,
    /// Порожньо = стандартна папка лаунчера (AppData).
    #[serde(default)]
    pub data_dir: String,
    #[serde(default = "default_preset")]
    pub graphics_preset: String,
    #[serde(default = "default_ui_lang")]
    pub ui_lang: String,
    #[serde(default = "default_game_lang")]
    pub game_lang: String,
    /// Автоматично завантажувати й встановлювати оновлення лаунчера (інакше — лише сповіщення).
    #[serde(default)]
    pub auto_update_launcher: bool,
    /// Запускати гру одразу після встановлення / оновлення збірки. За замовчуванням — ні:
    /// «Встановити» / «Оновити» лише завантажують і перевіряють файли, далі кнопка «Грати».
    #[serde(default)]
    pub auto_launch_after_install: bool,
    /// Ключ CurseForge Core API (https://console.curseforge.com). Без нього працює лише Modrinth.
    #[serde(default)]
    pub curseforge_api_key: String,
    /// Акцентна палітра інтерфейсу (див. [`THEMES`] і [`CUSTOM_THEME`]).
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Тема, матеріал вікна, скло, радіуси, щільність і решта вигляду (з v0.5.5).
    #[serde(default, deserialize_with = "appearance::lenient")]
    pub appearance: Appearance,
    /// Макет головного вікна: `classic` | `redesigned` (див. [`LAYOUT_MODES`], з v0.6.0).
    #[serde(default = "default_layout", deserialize_with = "lenient_layout")]
    pub layout_mode: String,
    /// Стандартний фон збірок без власного (з v0.6.0).
    #[serde(default, deserialize_with = "appearance::lenient")]
    pub hero_backdrop: Backdrop,
    /// Гравець пройшов майстер першого запуску (@username + нік + палітра → проєкт або «Пропустити»).
    #[serde(default)]
    pub onboarded: bool,
    /// Режим невидимки: друзі бачать гравця офлайн (heartbeat завжди надсилає `offline`).
    #[serde(default)]
    pub invisible: bool,
    /// Звук сповіщень (`ui/notif.mp3`) разом зі спливаючими повідомленнями.
    #[serde(default = "default_true")]
    pub notification_sounds: bool,
    /// Відеокарта для гри: `auto` | `discrete` | `integrated` (див. [`crate::hardware`]).
    /// За замовчуванням — `discrete`; на ПК без дискретної відеокарти — `auto`
    /// (див. [`Config::reconcile_gpu`]).
    #[serde(default = "default_gpu")]
    pub gpu_preference: String,
    /// Гравець сам обрав відеокарту в налаштуваннях — лаунчер більше не підбирає її автоматично.
    #[serde(default)]
    pub gpu_user_set: bool,
    /// Версія правил вибору відеокарти: 0 — до v0.5.5 (стандартним було `auto`).
    #[serde(default)]
    pub gpu_schema: u32,
    /// Оптимізувати конфіг CustomSkinLoader перед запуском (локальний кеш і швидкі джерела першими).
    /// Без конфігу у збірці оптимізований створюється завжди; власний конфіг гравця з вимкненим
    /// прапорцем не чіпається.
    #[serde(default = "default_true")]
    pub skin_optimization: bool,
    /// Кнопка «Консоль гри» на головному екрані (журнал stdout/stderr у реальному часі).
    #[serde(default)]
    pub show_console: bool,
    /// «Гра по локальній мережі (LAN) без ліцензії»: Java-збірки запускаються з вбудованим
    /// `terrapolis-lan-agent.jar`, який вимикає online-mode LAN-світу (див. [`crate::lan_agent`]).
    #[serde(default = "default_true")]
    pub allow_offline_lan: bool,
}

/// Поточна версія правил вибору відеокарти (див. [`Config::gpu_schema`]).
pub const GPU_SCHEMA: u32 = 1;

fn default_layout() -> String {
    LAYOUT_MODES[0].to_string()
}

/// Значення не того типу не має коштувати гравцеві решти конфігу (як і `appearance::lenient`).
fn lenient_layout<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<String, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_str().map_or_else(default_layout, str::to_string))
}

fn default_gpu() -> String {
    crate::hardware::DEFAULT_GPU.to_string()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            legacy_nickname: String::new(),
            schema: CONFIG_SCHEMA,
            account_id: String::new(),
            username: String::new(),
            account_token: String::new(),
            pending_token: String::new(),
            account_synced: false,
            account_conflict: false,
            remembered: Vec::new(),
            profiles: Vec::new(),
            active_profile: String::new(),
            ram_mb: default_ram(),
            project: None,
            active_instance: String::new(),
            data_dir: String::new(),
            graphics_preset: default_preset(),
            ui_lang: default_ui_lang(),
            game_lang: default_game_lang(),
            auto_update_launcher: false,
            auto_launch_after_install: false,
            curseforge_api_key: String::new(),
            theme: default_theme(),
            appearance: Appearance::default(),
            layout_mode: default_layout(),
            hero_backdrop: Backdrop::default(),
            onboarded: false,
            invisible: false,
            notification_sounds: true,
            gpu_preference: default_gpu(),
            gpu_user_set: false,
            gpu_schema: GPU_SCHEMA,
            skin_optimization: true,
            show_console: false,
            allow_offline_lan: true,
        }
    }
}

impl Config {
    pub(crate) fn normalize(&mut self) {
        let legacy = std::mem::take(&mut self.legacy_nickname);
        let legacy = legacy.trim();
        if self.profiles.is_empty() && validate_nickname(legacy).is_ok() {
            self.profiles.push(Profile {
                id: new_id(),
                nickname: legacy.to_string(),
                has_skin: false,
            });
        }
        if !self.profiles.iter().any(|p| p.id == self.active_profile) {
            self.active_profile = self
                .profiles
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        if !PRESETS.contains(&self.graphics_preset.as_str()) {
            self.graphics_preset = default_preset();
        }
        if !UI_LANGS.contains(&self.ui_lang.as_str()) {
            self.ui_lang = default_ui_lang();
        }
        if !GAME_LANGS.contains(&self.game_lang.as_str()) {
            self.game_lang = default_game_lang();
        }
        self.appearance.normalize();
        self.hero_backdrop.normalize();
        if !LAYOUT_MODES.contains(&self.layout_mode.as_str()) {
            self.layout_mode = default_layout();
        }
        if !is_theme(&self.theme, &self.appearance.custom_accent) {
            self.theme = default_theme();
        }
        if !crate::hardware::GPU_PREFERENCES.contains(&self.gpu_preference.as_str()) {
            self.gpu_preference = default_gpu();
            self.gpu_user_set = false;
        }
        // Конфіг до v0.5.5: стандартним було `auto`, тепер — дискретна (якщо вона є, див.
        // [`Config::reconcile_gpu`]). «Вбудована» — свідомий вибір гравця, його не чіпаємо;
        // «Дискретна» збігається з новим стандартом і далі підбирається автоматично.
        if self.gpu_schema < GPU_SCHEMA {
            if self.gpu_preference == "integrated" {
                self.gpu_user_set = true;
            } else if !self.gpu_user_set {
                self.gpu_preference = default_gpu();
            }
            self.gpu_schema = GPU_SCHEMA;
        }
        // Конфіг до v0.4.1 (міграція при оновленні): у кого вже є нік, той повний майстер
        // не бачить — лише коротке вікно вибору @username (`needs_username`). Ніки, скіни,
        // палітра, налаштування, збірки й проєкт лишаються як були.
        if self.schema < CONFIG_SCHEMA {
            if !self.profiles.is_empty() {
                self.onboarded = true;
            }
            self.schema = CONFIG_SCHEMA;
        }
        // @username завжди в нижньому регістрі: старі «SteveUA» тихо стають «steveua» — сесія
        // (id, токен, синхронізація) лишається тією самою, тож виходити з акаунта не треба.
        self.username = normalize_username(&self.username);
        for remembered in &mut self.remembered {
            remembered.username = normalize_username(&remembered.username);
        }
        if validate_username(&self.username).is_err() {
            self.username.clear();
            self.account_synced = false;
        }
        if !is_token(&self.account_token) {
            self.account_token.clear();
            self.account_synced = false;
        }
        if !self.account_synced {
            self.account_id.clear();
        }
        if !is_token(&self.pending_token) {
            self.pending_token.clear();
        }
        self.remembered
            .retain(|r| validate_username(&r.username).is_ok() && is_token(&r.account_token));
    }

    /// Гравець уже користувався лаунчером, але ще не має `@username` (оновлення з v0.4.0)
    /// або офлайн-створене ім'я виявилося зайнятим.
    pub fn needs_username(&self) -> bool {
        self.onboarded && (self.username.is_empty() || self.account_conflict)
    }

    /// `(account_id, account_token)`, якщо акаунт зареєстровано на сервері.
    pub fn online_account(&self) -> Option<(String, String)> {
        if self.account_synced && !self.account_id.is_empty() && is_token(&self.account_token) {
            Some((self.account_id.clone(), self.account_token.clone()))
        } else {
            None
        }
    }

    /// «Вийти з акаунта»: очищається лише активна сесія (`account_id`, `username`,
    /// `account_token`, `onboarded = false`) — лаунчер повертається до майстра першого запуску.
    /// Локальні ігрові ніки та скіни, збірки, проєкт і налаштування лишаються на місці.
    ///
    /// Токен і id додатково запам'ятовуються в `remembered`: акаунти, створені до v0.4.2
    /// з випадковим токеном, теж повертаються повторним входом з тим самим @username.
    /// Нові акаунти й так отримують той самий токен — [`derive_device_account_token`].
    pub fn sign_out(&mut self) {
        if !self.username.is_empty() && is_token(&self.account_token) {
            let username = self.username.clone();
            self.remembered
                .retain(|r| !r.username.eq_ignore_ascii_case(&username));
            self.remembered.push(RememberedAccount {
                username,
                account_id: if self.account_synced {
                    self.account_id.clone()
                } else {
                    String::new()
                },
                account_token: self.account_token.clone(),
                pending_token: self.pending_token.clone(),
                characters: self.profiles.clone(),
                active_character: self.active_profile.clone(),
            });
            let excess = self.remembered.len().saturating_sub(MAX_REMEMBERED);
            self.remembered.drain(..excess);
        }
        self.account_id.clear();
        self.username.clear();
        self.account_token.clear();
        self.pending_token.clear();
        self.account_synced = false;
        self.account_conflict = false;
        self.onboarded = false;
    }

    /// Забирає з `remembered` акаунт із цим @username (повторний вхід на цьому ПК).
    pub fn take_remembered(&mut self, username: &str) -> Option<RememberedAccount> {
        let index = self
            .remembered
            .iter()
            .position(|r| r.username.eq_ignore_ascii_case(username))?;
        Some(self.remembered.remove(index))
    }

    /// Скидання «технічних» налаштувань (Danger Zone): лишаються акаунт, ніки, проєкт,
    /// мова інтерфейсу, палітра й оформлення — усе інше повертається до стандартних значень.
    pub fn reset_technical(&self) -> Config {
        Config {
            account_id: self.account_id.clone(),
            username: self.username.clone(),
            account_token: self.account_token.clone(),
            pending_token: self.pending_token.clone(),
            account_synced: self.account_synced,
            account_conflict: self.account_conflict,
            remembered: self.remembered.clone(),
            profiles: self.profiles.clone(),
            active_profile: self.active_profile.clone(),
            project: self.project.clone(),
            ui_lang: self.ui_lang.clone(),
            theme: self.theme.clone(),
            appearance: self.appearance.clone(),
            layout_mode: self.layout_mode.clone(),
            hero_backdrop: self.hero_backdrop.clone(),
            onboarded: self.onboarded,
            invisible: self.invisible,
            notification_sounds: self.notification_sounds,
            gpu_preference: self.gpu_preference.clone(),
            gpu_user_set: self.gpu_user_set,
            ..Config::default()
        }
    }

    /// Автоматичний вибір відеокарти за знайденими адаптерами, доки гравець не обрав її сам:
    /// є дискретна (або список невідомий) — `discrete`, лише вбудована — `auto`.
    /// Повертає `true`, якщо вибір змінився і конфіг треба зберегти.
    pub fn reconcile_gpu(&mut self, gpus: &[crate::hardware::Gpu]) -> bool {
        if self.gpu_user_set {
            return false;
        }
        let wanted = crate::hardware::default_preference(gpus);
        if self.gpu_preference == wanted {
            return false;
        }
        self.gpu_preference = wanted.to_string();
        true
    }

    pub fn active_profile(&self) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == self.active_profile)
    }

    /// Ключ CurseForge: з налаштувань, а якщо там порожньо — зі змінної середовища.
    pub fn curseforge_key(&self) -> Option<String> {
        let saved = self.curseforge_api_key.trim();
        if !saved.is_empty() {
            return Some(saved.to_string());
        }
        ["TERRAPOLIS_CURSEFORGE_KEY", "CURSEFORGE_API_KEY"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .map(|value| value.trim().to_string())
            .find(|value| !value.is_empty())
    }
}

/// Ключ API: друковані ASCII-символи без пробілів (інакше заголовок HTTP буде некоректним).
pub fn validate_api_key(key: &str) -> Result<()> {
    if key.len() > 200 || !key.chars().all(|c| c.is_ascii_graphic()) {
        return fail(tr(
            "Ключ CurseForge виглядає некоректно — скопіюй його ще раз без пробілів",
            "The CurseForge key looks invalid — copy it again without spaces",
        ));
    }
    Ok(())
}

pub fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("p{:x}", nanos)
}

fn is_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Новий секрет акаунта: 32 випадкові байти з генератора ОС (hex, 64 символи).
pub fn new_account_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| AppError(format!("random: {e}")))?;
    Ok(hex::encode(bytes))
}

/// SHA-256 токена (hex) — саме його отримує сервер під час реєстрації.
pub fn token_hash(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

// ───────────────────────────── ключ пристрою ─────────────────────────────

/// Локальний ключ пристрою: `%LOCALAPPDATA%\Terrapolis\.device_key`. Створюється один раз
/// і не видаляється ні виходом з акаунта, ні технічним скиданням (Danger Zone чистить лише
/// папки `com.custom.mclauncher`).
const DEVICE_KEY_DIR: &str = "Terrapolis";
const DEVICE_KEY_FILE: &str = ".device_key";

/// Детермінований токен акаунта для цього ПК:
/// `sha256_hex(секрет пристрою ‖ username.trim().to_lowercase())`.
///
/// Секрет пристрою — Windows `MachineGuid` (`HKLM\SOFTWARE\Microsoft\Cryptography`) разом
/// із локальним `.device_key`. Тож повторний вхід під тим самим `@username` на цьому ж ПК
/// (навіть після виходу з акаунта) дає ідентичний токен, і `register_account` повертає
/// існуючий акаунт разом із друзями. На іншому ПК потрібен код відновлення.
pub fn derive_device_account_token(username: &str) -> String {
    derive_token_with_secret(device_secret(), username)
}

/// Чиста частина [`derive_device_account_token`] (секрет передається явно — для тестів).
pub(crate) fn derive_token_with_secret(secret: &str, username: &str) -> String {
    let material = format!(
        "terrapolis-account-v1\n{secret}\n{}",
        username.trim().trim_start_matches('@').to_lowercase()
    );
    sha256_hex(material.as_bytes())
}

/// Секрет пристрою (обчислюється один раз за запуск). Якщо ні `MachineGuid`, ні `.device_key`
/// недоступні, використовується випадковий секрет сеансу — токен тоді не детермінований,
/// але й не передбачуваний (лише з @username його не обчислити).
fn device_secret() -> &'static str {
    static SECRET: OnceLock<String> = OnceLock::new();
    SECRET.get_or_init(|| {
        let guid = machine_guid().unwrap_or_default();
        let key = device_key_path()
            .and_then(|path| load_or_create_device_key(&path))
            .unwrap_or_default();
        if guid.is_empty() && key.is_empty() {
            return new_account_token().unwrap_or_else(|_| new_id());
        }
        format!("{}|{key}", guid.to_lowercase())
    })
}

fn device_key_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local").join("share")))?;
    Some(base.join(DEVICE_KEY_DIR).join(DEVICE_KEY_FILE))
}

/// Читає `.device_key` (64 hex-символи) або створює його один раз (32 випадкові байти).
fn load_or_create_device_key(path: &Path) -> Option<String> {
    use std::io::Write;
    let read = |path: &Path| {
        std::fs::read_to_string(path)
            .ok()
            .map(|text| text.trim().to_ascii_lowercase())
            .filter(|key| is_token(key))
    };
    if let Some(key) = read(path) {
        return Some(key);
    }
    let key = new_account_token().ok()?;
    std::fs::create_dir_all(path.parent()?).ok()?;
    // create_new: якщо файл паралельно створив інший процес — беремо його ключ.
    match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
            file.write_all(key.as_bytes()).ok()?;
            file.sync_all().ok()?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if let Some(existing) = read(path) {
                return Some(existing);
            }
            // Пошкоджений файл (не 64 hex) — перезаписуємо валідним ключем.
            std::fs::write(path, key.as_bytes()).ok()?;
        }
        Err(_) => return None,
    }
    read(path)
}

/// `MachineGuid` з `HKLM\SOFTWARE\Microsoft\Cryptography` (64-бітне представлення реєстру).
#[cfg(windows)]
fn machine_guid() -> Option<String> {
    use windows::core::w;
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
    };
    let mut buffer = [0u16; 128];
    let mut size = (buffer.len() * std::mem::size_of::<u16>()) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Cryptography"),
            w!("MachineGuid"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return None;
    }
    let chars = (size as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..chars]);
    let guid = text.trim_end_matches('\0').trim().to_string();
    (!guid.is_empty()).then_some(guid)
}

#[cfg(not(windows))]
fn machine_guid() -> Option<String> {
    std::fs::read_to_string("/etc/machine-id")
        .ok()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
}

// ───────────────────────────── код відновлення ─────────────────────────────

const RECOVERY_PREFIX: &str = "TP1";

/// Код відновлення акаунта: `TP1-<username>-<токен>` — переносить акаунт на інший ПК
/// або після перевстановлення ОС (сервер знає лише SHA-256 токена).
pub fn recovery_code(username: &str, token: &str) -> Option<String> {
    let username = normalize_username(username);
    if validate_username(&username).is_err() || !is_token(token) {
        return None;
    }
    Some(format!("{RECOVERY_PREFIX}-{username}-{token}"))
}

/// Розбирає код відновлення: `(username, token)`. Пробіли й переноси рядків ігноруються.
pub fn parse_recovery_code(code: &str) -> Option<(String, String)> {
    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let mut parts = compact.splitn(3, '-');
    let prefix = parts.next()?;
    if !prefix.eq_ignore_ascii_case(RECOVERY_PREFIX) {
        return None;
    }
    let username = normalize_username(parts.next()?);
    let token = parts.next()?.to_ascii_lowercase();
    if validate_username(&username).is_err() || !is_token(&token) {
        return None;
    }
    Some((username, token))
}

/// Канонічний вигляд `@username`: без пробілів і «@» на початку, лише нижній регістр.
/// Застосовується до будь-якого вводу (реєстрація, вхід, пошук, заявки) і до збереженого конфігу.
pub fn normalize_username(raw: &str) -> String {
    raw.trim().trim_start_matches('@').to_lowercase()
}

/// `@username`: 3–20 символів — латиниця, цифри та `_` (унікальний без урахування регістру).
pub fn validate_username(username: &str) -> Result<()> {
    let length = username.chars().count();
    if !(3..=20).contains(&length) {
        return fail(tr(
            "@username має містити від 3 до 20 символів",
            "@username must be 3 to 20 characters long",
        ));
    }
    if !username.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return fail(tr(
            "@username може містити лише латинські літери, цифри та символ _",
            "@username may contain only Latin letters, digits and _",
        ));
    }
    Ok(())
}

/// Підказка для вікна оновлення: поточний основний нік (правила ніка — підмножина правил @username).
pub fn suggested_username(config: &Config) -> String {
    let candidate = config
        .active_profile()
        .or_else(|| config.profiles.first())
        .map(|p| normalize_username(&p.nickname))
        .unwrap_or_default();
    if validate_username(&candidate).is_ok() {
        candidate
    } else {
        String::new()
    }
}

pub fn parse(text: &str) -> Config {
    // Пошкоджений config.json (обірваний запис, BOM) не валить лаунчер — стартуємо зі стандартних.
    let mut config: Config =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default();
    config.normalize();
    config
}

pub async fn load(root: &Path) -> Config {
    match tokio::fs::read_to_string(root.join("config.json")).await {
        Ok(text) => parse(&text),
        Err(_) => {
            let mut config = Config::default();
            config.normalize();
            config
        }
    }
}

pub async fn save(root: &Path, config: &Config) -> Result<()> {
    tokio::fs::create_dir_all(root).await?;
    let text = serde_json::to_string_pretty(config)?;
    let target = root.join("config.json");
    let temp = root.join("config.json.tmp");
    tokio::fs::write(&temp, text).await?;
    tokio::fs::rename(&temp, &target).await?;
    Ok(())
}

pub fn validate_nickname(nickname: &str) -> Result<()> {
    let length = nickname.chars().count();
    if !(3..=16).contains(&length) {
        return fail(tr(
            "Нікнейм має містити від 3 до 16 символів",
            "Nickname must be 3 to 16 characters long",
        ));
    }
    if !nickname
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return fail(tr(
            "Нікнейм може містити лише латинські літери, цифри та символ _",
            "Nickname may contain only Latin letters, digits and _",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Реальний config.json лаунчера v0.4.0: два профілі (один зі скіном), палітра,
    /// підключений проєкт, вибрана власна збірка, нестандартні налаштування.
    const V040_CONFIG: &str = r#"{
      "profiles": [
        {"id": "p17a2b", "nickname": "Steve_UA", "has_skin": true},
        {"id": "p17a2c", "nickname": "Alex", "has_skin": false}
      ],
      "active_profile": "p17a2c",
      "ram_mb": 8192,
      "project": {"code": "TERRA", "name": "Terrapolis SMP", "index_url": "https://raw.githubusercontent.com/hodiw1/terrapolis-smp/main/instances.json"},
      "active_instance": "my-18f00aa",
      "data_dir": "D:\\Games\\Terrapolis",
      "graphics_preset": "high",
      "ui_lang": "en",
      "game_lang": "pl_pl",
      "auto_update_launcher": true,
      "curseforge_api_key": "secret-key",
      "theme": "amethyst",
      "onboarded": true
    }"#;

    #[test]
    fn migration_from_v040_keeps_everything_and_asks_for_username() {
        let config = parse(V040_CONFIG);
        // Нічого не втрачено.
        assert_eq!(config.profiles.len(), 2);
        assert_eq!(config.profiles[0].nickname, "Steve_UA");
        assert!(config.profiles[0].has_skin);
        assert_eq!(config.profiles[1].nickname, "Alex");
        assert_eq!(config.active_profile, "p17a2c");
        assert_eq!(config.theme, "amethyst");
        assert_eq!(config.project.as_ref().map(|p| p.code.as_str()), Some("TERRA"));
        assert_eq!(config.active_instance, "my-18f00aa");
        assert_eq!(config.ram_mb, 8192);
        assert_eq!(config.data_dir, "D:\\Games\\Terrapolis");
        assert_eq!(config.graphics_preset, "high");
        assert_eq!(config.ui_lang, "en");
        assert_eq!(config.game_lang, "pl_pl");
        assert!(config.auto_update_launcher);
        assert_eq!(config.curseforge_api_key, "secret-key");
        // Повного майстра немає — лише вибір @username з підказкою від основного ніка.
        assert!(config.onboarded);
        assert!(config.needs_username());
        assert_eq!(suggested_username(&config), "alex");
        assert_eq!(config.schema, CONFIG_SCHEMA);

        // Новий формат: ніки зберігаються як `characters`, і після повторного читання все на місці.
        let saved = serde_json::to_string(&config).unwrap();
        assert!(saved.contains("\"characters\""));
        assert!(saved.contains("\"active_character\""));
        assert!(!saved.contains("\"profiles\""));
        let reloaded = parse(&saved);
        assert_eq!(reloaded.profiles.len(), 2);
        assert_eq!(reloaded.active_profile, "p17a2c");
        assert!(reloaded.profiles[0].has_skin);
        assert_eq!(reloaded.theme, "amethyst");
        assert!(reloaded.project.is_some());
        assert!(reloaded.needs_username());
    }

    #[test]
    fn v040_profiles_without_onboarded_flag_still_skip_the_wizard() {
        // v0.3.x: профіль є, прапорця onboarded ще не існувало.
        let config = parse(r#"{"profiles":[{"id":"p1","nickname":"Steve"}]}"#);
        assert!(config.onboarded);
        assert!(config.needs_username());
        assert_eq!(config.theme, DEFAULT_THEME);
    }

    #[test]
    fn legacy_single_nickname_is_migrated() {
        let config = parse(r#"{"nickname":"OldPlayer"}"#);
        assert_eq!(config.profiles.len(), 1);
        assert_eq!(config.profiles[0].nickname, "OldPlayer");
        assert!(config.needs_username());
    }

    #[test]
    fn fresh_install_shows_full_onboarding() {
        let config = parse("{}");
        assert!(!config.onboarded);
        assert!(!config.needs_username());
    }

    #[test]
    fn discrete_gpu_is_the_default() {
        let fresh = Config::default();
        assert_eq!(fresh.gpu_preference, "discrete");
        assert!(!fresh.gpu_user_set);
        let parsed = parse("{}");
        assert_eq!(parsed.gpu_preference, "discrete");
        assert!(!parsed.gpu_user_set);
        assert_eq!(parse(r#"{"gpu_preference":"rtx"}"#).gpu_preference, "discrete");
    }

    #[test]
    fn old_auto_gpu_migrates_to_discrete_but_explicit_choices_stay() {
        // v0.5.4: «Авто» було стандартним — тепер дискретна.
        let old = parse(r#"{"gpu_preference":"auto"}"#);
        assert_eq!(old.gpu_preference, "discrete");
        assert!(!old.gpu_user_set);
        assert_eq!(old.gpu_schema, GPU_SCHEMA);
        // «Вбудована» гравець обрав сам.
        let integrated = parse(r#"{"gpu_preference":"integrated"}"#);
        assert_eq!(integrated.gpu_preference, "integrated");
        assert!(integrated.gpu_user_set);
        // Після міграції явне «Авто» зберігається між запусками.
        let explicit = parse(r#"{"gpu_preference":"auto","gpu_user_set":true,"gpu_schema":1}"#);
        assert_eq!(explicit.gpu_preference, "auto");
        let reloaded = parse(&serde_json::to_string(&explicit).unwrap());
        assert_eq!(reloaded.gpu_preference, "auto");
        assert!(reloaded.reset_technical().gpu_user_set);
    }

    #[test]
    fn gpu_follows_hardware_until_the_player_chooses() {
        use crate::hardware::Gpu;
        let gpu = |kind: &str| Gpu { name: kind.into(), kind: kind.into(), ..Gpu::default() };
        let mut config = parse("{}");
        // Ноутбук лише з iGPU — «Авто», щоб запуск не зламався.
        assert!(config.reconcile_gpu(&[gpu("integrated")]));
        assert_eq!(config.gpu_preference, "auto");
        // З'явилася дискретна — знову «Дискретна».
        assert!(config.reconcile_gpu(&[gpu("integrated"), gpu("discrete")]));
        assert_eq!(config.gpu_preference, "discrete");
        assert!(!config.reconcile_gpu(&[gpu("discrete")]));
        // Гравець обрав сам — автоматика більше не втручається.
        config.gpu_preference = "integrated".into();
        config.gpu_user_set = true;
        assert!(!config.reconcile_gpu(&[gpu("discrete")]));
        assert_eq!(config.gpu_preference, "integrated");
    }

    #[test]
    fn unknown_theme_falls_back() {
        let config = parse(r#"{"theme":"neon-pink"}"#);
        assert_eq!(config.theme, DEFAULT_THEME);
        assert!(!config.onboarded);
    }

    #[test]
    fn every_palette_round_trips() {
        for theme in THEMES {
            let config = parse(&format!(r#"{{"theme":"{theme}"}}"#));
            assert_eq!(config.theme, theme);
            assert_eq!(parse(&serde_json::to_string(&config).unwrap()).theme, theme);
        }
    }

    #[test]
    fn old_config_gets_the_standard_appearance() {
        // v0.4.0 … v0.5.4: блоку `appearance` ще немає — вигляд лишається звичним, дані на місці.
        let config = parse(V040_CONFIG);
        assert_eq!(config.appearance, Appearance::default());
        assert_eq!(config.theme, "amethyst");
        assert_eq!(config.profiles.len(), 2);
        assert_eq!(config.appearance.theme_mode, "dark");
        assert_eq!(config.appearance.backdrop_material, "solid");
        assert_eq!(config.appearance.glass_mode, "off");
        assert_eq!(config.appearance.ui_scale, 100);
    }

    #[test]
    fn appearance_round_trips_and_survives_reset() {
        let mut config = account();
        config.theme = CUSTOM_THEME.into();
        config.appearance = Appearance {
            theme_mode: "light".into(),
            backdrop_material: "mica_alt".into(),
            glass_mode: "medium".into(),
            custom_accent: "#e11d48".into(),
            corner_radius: "soft".into(),
            ui_density: "compact".into(),
            ui_scale: 110,
            hero_dim: "deep".into(),
            hero_accent: false,
            card_style: "glass".into(),
            motion_mode: "reduced".into(),
        };
        let reloaded = parse(&serde_json::to_string(&config).unwrap());
        assert_eq!(reloaded.appearance, config.appearance);
        assert_eq!(reloaded.theme, CUSTOM_THEME);
        let reset = reloaded.reset_technical();
        assert_eq!(reset.appearance, config.appearance);
        assert_eq!(reset.theme, CUSTOM_THEME);
    }

    #[test]
    fn layout_mode_defaults_to_classic_and_round_trips() {
        assert_eq!(Config::default().layout_mode, "classic");
        // Конфіг до v0.6.0, невідоме значення й не той тип — «Класика», решта даних на місці.
        for old in [
            r#"{"username":"steveua"}"#,
            r#"{"username":"steveua","layout_mode":"tiles"}"#,
            r#"{"username":"steveua","layout_mode":7}"#,
            r#"{"username":"steveua","layout_mode":null}"#,
        ] {
            let config = parse(old);
            assert_eq!(config.layout_mode, "classic", "{old}");
            assert_eq!(config.username, "steveua", "{old}");
        }
        for mode in LAYOUT_MODES {
            let mut config = account();
            config.layout_mode = mode.into();
            let json = serde_json::to_value(&config).unwrap();
            assert_eq!(json["layout_mode"], mode);
            let reloaded = parse(&json.to_string());
            assert_eq!(reloaded.layout_mode, mode);
            assert_eq!(reloaded.reset_technical().layout_mode, mode);
        }
    }

    #[test]
    fn hero_backdrop_defaults_to_slideshow_and_round_trips() {
        // Конфіг без блоку, з `null` або не тим типом — слайд-шоу з усіх фонів, решта даних на місці.
        for old in [
            r#"{"username":"steveua"}"#,
            r#"{"username":"steveua","hero_backdrop":null}"#,
            r#"{"username":"steveua","hero_backdrop":{"pool":7}}"#,
            r#"{"username":"steveua","hero_backdrop":{"mode":"shuffle","pool":[],"active":"def99"}}"#,
        ] {
            let config = parse(old);
            assert_eq!(config.hero_backdrop, Backdrop::default(), "{old}");
            assert_eq!(config.username, "steveua", "{old}");
        }
        let mut config = account();
        config.hero_backdrop = Backdrop { mode: "single".into(), pool: vec!["def2".into(), "def4".into()], active: "def3".into() };
        let reloaded = parse(&serde_json::to_string(&config).unwrap());
        assert_eq!(reloaded.hero_backdrop, config.hero_backdrop);
        assert_eq!(reloaded.reset_technical().hero_backdrop, config.hero_backdrop);
    }

    #[test]
    fn partial_appearance_is_completed_with_defaults() {
        let config = parse(r##"{"appearance":{"theme_mode":"system","custom_accent":"#ABC","ui_scale":55,"future":1}}"##);
        assert_eq!(
            config.appearance,
            Appearance { theme_mode: "system".into(), custom_accent: "#aabbcc".into(), ..Appearance::default() }
        );
    }

    #[test]
    fn broken_appearance_never_costs_the_account() {
        // Не той тип поля всередині `appearance` не має скинути весь конфіг разом з акаунтом.
        let mut value = serde_json::to_value(account()).unwrap();
        for broken in [
            serde_json::json!("dark"),
            serde_json::json!(null),
            serde_json::json!([1, 2]),
            serde_json::json!({ "ui_scale": "big", "theme_mode": 7 }),
        ] {
            value["appearance"] = broken;
            let config = parse(&value.to_string());
            assert_eq!(config.username, "steveua");
            assert_eq!(config.profiles.len(), 2);
            assert!(config.online_account().is_some());
            assert_eq!(config.appearance, Appearance::default());
        }
    }

    #[test]
    fn custom_palette_needs_a_valid_colour() {
        let config = parse(r##"{"theme":"custom","appearance":{"custom_accent":"F43F5E"}}"##);
        assert_eq!(config.theme, CUSTOM_THEME);
        assert_eq!(config.appearance.custom_accent, "#f43f5e");
        for bad in [r#"{"theme":"custom"}"#, r#"{"theme":"custom","appearance":{"custom_accent":"red"}}"#] {
            let config = parse(bad);
            assert_eq!(config.theme, DEFAULT_THEME, "{bad}");
            assert!(config.appearance.custom_accent.is_empty(), "{bad}");
        }
    }

    fn account() -> Config {
        let mut config = parse(V040_CONFIG);
        config.username = "steveua".into();
        config.account_id = "8a6e0804-2bd0-4672-b79d-d97027f9071a".into();
        config.account_token = "ab".repeat(32);
        config.account_synced = true;
        config
    }

    #[test]
    fn signed_in_v041_config_round_trips() {
        let config = account();
        let reloaded = parse(&serde_json::to_string(&config).unwrap());
        assert!(!reloaded.needs_username());
        assert_eq!(reloaded.username, "steveua");
        assert!(reloaded.online_account().is_some());
        assert_eq!(reloaded.profiles.len(), 2);
    }

    #[test]
    fn sign_out_returns_to_onboarding_and_remembers_the_account() {
        let mut config = account();
        config.sign_out();
        assert!(config.username.is_empty());
        assert!(config.account_id.is_empty());
        assert!(config.account_token.is_empty());
        assert!(!config.account_synced);
        assert!(!config.onboarded);
        // Локальні ігрові ніки та скіни лишаються на місці.
        assert_eq!(config.profiles.len(), 2);
        assert!(config.profiles[0].has_skin);
        assert_eq!(config.active_profile, "p17a2c");
        // Збірки, проєкт і налаштування лишаються.
        assert!(config.project.is_some());
        assert_eq!(config.active_instance, "my-18f00aa");
        assert_eq!(config.theme, "amethyst");

        // Після перезапуску лаунчер не «повертає» онбординг через старі ніки.
        let reloaded = parse(&serde_json::to_string(&config).unwrap());
        assert!(!reloaded.onboarded);
        assert!(!reloaded.needs_username());

        // Повторний вхід з тим самим @username (будь-який регістр) повертає токен і ніки.
        let mut reloaded = reloaded;
        let back = reloaded.take_remembered("steveua").unwrap();
        assert_eq!(back.account_token, "ab".repeat(32));
        assert_eq!(back.characters.len(), 2);
        assert_eq!(back.active_character, "p17a2c");
        assert!(reloaded.remembered.is_empty());
    }

    #[test]
    fn broken_account_fields_are_dropped() {
        let config = parse(
            r#"{"schema":2,"onboarded":true,"characters":[{"id":"p1","nickname":"Steve"}],
                "username":"bad name!","account_token":"short","account_synced":true,"account_id":"x"}"#,
        );
        assert!(config.username.is_empty());
        assert!(config.account_token.is_empty());
        assert!(!config.account_synced);
        assert!(config.account_id.is_empty());
        assert!(config.needs_username());
    }

    #[test]
    fn usernames_are_validated() {
        for ok in ["abc", "Steve_UA", "a_very_long_name_20c"] {
            assert!(validate_username(ok).is_ok(), "{ok}");
        }
        for bad in ["ab", "with space", "кирилиця", "a_very_long_name_21ch", "@steve", ""] {
            assert!(validate_username(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tokens_are_random_hex_and_hashed() {
        let a = new_account_token().unwrap();
        let b = new_account_token().unwrap();
        assert!(is_token(&a) && is_token(&b));
        assert_ne!(a, b);
        let hash = token_hash(&a);
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, a);
        assert_eq!(
            token_hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn device_token_is_stable_for_the_same_username() {
        let secret = "4c4c4544-0042-3510-8051-b4c04f4e3332|".to_string() + &"cd".repeat(32);
        let token = derive_token_with_secret(&secret, "SteveUA");
        assert!(is_token(&token));
        // Регістр, пробіли й «@» не змінюють токен.
        assert_eq!(derive_token_with_secret(&secret, "  steveua "), token);
        assert_eq!(derive_token_with_secret(&secret, "@STEVEUA"), token);
        // Інше ім'я або інший пристрій — інший токен.
        assert_ne!(derive_token_with_secret(&secret, "AlexUA"), token);
        assert_ne!(derive_token_with_secret("other-device|", "SteveUA"), token);
        // Без секрету пристрою токен не збігається з «голим» хешем імені.
        assert_ne!(token, sha256_hex(b"steveua"));
    }

    #[test]
    fn derive_device_account_token_survives_sign_out_and_relogin() {
        // Перший вхід на цьому ПК.
        let mut config = account();
        config.account_token = derive_device_account_token("SteveUA");
        assert!(is_token(&config.account_token));
        let first = config.account_token.clone();
        let first_hash = token_hash(&first);

        // «Вийти з акаунта» очищає сесію, але не ключ пристрою.
        config.sign_out();
        let reloaded = parse(&serde_json::to_string(&config).unwrap());
        assert!(reloaded.account_token.is_empty());

        // Повторний вхід під тим самим @username (будь-який регістр) — той самий токен,
        // отже сервер отримає той самий SHA-256 і поверне існуючий акаунт.
        let again = derive_device_account_token(" steveua ");
        assert_eq!(again, first);
        assert_eq!(token_hash(&again), first_hash);
        assert_eq!(derive_device_account_token("SteveUA"), first);
        assert_ne!(derive_device_account_token("SomeoneElse"), first);
    }

    #[cfg(windows)]
    #[test]
    fn machine_guid_is_read_from_the_registry() {
        let guid = machine_guid().expect("MachineGuid");
        assert_eq!(guid.len(), 36, "{guid}");
    }

    #[test]
    fn device_key_file_is_created_once() {
        let dir = std::env::temp_dir().join(format!("terrapolis-device-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(DEVICE_KEY_FILE);
        let first = load_or_create_device_key(&path).unwrap();
        assert!(is_token(&first));
        assert_eq!(load_or_create_device_key(&path).unwrap(), first);
        // Пошкоджений ключ замінюється валідним.
        std::fs::write(&path, "garbage").unwrap();
        let fixed = load_or_create_device_key(&path).unwrap();
        assert!(is_token(&fixed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_codes_round_trip() {
        let token = "ab".repeat(32);
        let code = recovery_code("Steve_UA", &token).unwrap();
        assert_eq!(code, format!("TP1-steve_ua-{token}"));
        assert_eq!(parse_recovery_code(&code), Some(("steve_ua".into(), token.clone())));
        // Пробіли, перенос рядка й регістр — не проблема (старі коди з великими літерами теж).
        let messy = format!("  tp1-Steve_UA-{}\n{}  ", &token[..32].to_uppercase(), &token[32..]);
        assert_eq!(parse_recovery_code(&messy), Some(("steve_ua".into(), token.clone())));
        for bad in ["", "TP1", "TP1-Steve_UA", "TP2-Steve_UA-x", "TP1-bad name-abc", "TP1-ab-cdef"] {
            assert!(parse_recovery_code(bad).is_none(), "{bad}");
        }
        assert!(recovery_code("Steve_UA", "short").is_none());
        assert!(recovery_code("", &token).is_none());
    }

    #[test]
    fn uppercase_usernames_are_lowercased_without_signing_out() {
        // Конфіг v0.4.1/v0.4.2 з «SteveUA»: сесія та токен лишаються, змінюється лише регістр.
        let token = "ab".repeat(32);
        let text = format!(
            r#"{{"schema":2,"onboarded":true,"characters":[{{"id":"p1","nickname":"Steve"}}],
                "username":"  SteveUA ","account_id":"8a6e0804-2bd0-4672-b79d-d97027f9071a",
                "account_token":"{token}","account_synced":true,
                "remembered":[{{"username":"Old_Acc","account_token":"{token}"}}]}}"#
        );
        let config = parse(&text);
        assert_eq!(config.username, "steveua");
        assert!(config.account_synced);
        assert_eq!(config.account_token, token);
        assert!(config.online_account().is_some());
        assert!(!config.needs_username());
        assert_eq!(config.remembered[0].username, "old_acc");
        assert!(serde_json::to_string(&config).unwrap().contains("\"username\":\"steveua\""));
        assert_eq!(normalize_username(" @MiXeD_1 "), "mixed_1");
    }

    #[test]
    fn invisible_mode_round_trips_and_survives_reset() {
        let mut config = account();
        assert!(!config.invisible);
        config.invisible = true;
        let reloaded = parse(&serde_json::to_string(&config).unwrap());
        assert!(reloaded.invisible);
        assert!(reloaded.reset_technical().invisible);
    }

    #[test]
    fn notification_sounds_default_on_and_survive_reset() {
        assert!(parse("{}").notification_sounds);
        let mut config = account();
        config.notification_sounds = false;
        let reloaded = parse(&serde_json::to_string(&config).unwrap());
        assert!(!reloaded.notification_sounds);
        assert!(!reloaded.reset_technical().notification_sounds);
    }

    #[test]
    fn pending_rotation_survives_sign_out() {
        let mut config = account();
        config.pending_token = "cd".repeat(32);
        config.sign_out();
        assert!(config.pending_token.is_empty());
        let back = config.take_remembered("steveua").unwrap();
        assert_eq!(back.pending_token, "cd".repeat(32));
    }

    #[test]
    fn technical_reset_keeps_identity() {
        let mut config = account();
        config.data_dir = "D:\\Games".into();
        config.theme = "ruby".into();
        let reset = config.reset_technical();
        assert_eq!(reset.profiles.len(), 2);
        assert_eq!(reset.active_profile, "p17a2c");
        assert!(reset.project.is_some());
        assert_eq!(reset.theme, "ruby");
        assert_eq!(reset.username, "steveua");
        assert!(reset.online_account().is_some());
        assert_eq!(reset.ram_mb, 4096);
        assert!(reset.data_dir.is_empty());
        assert!(reset.curseforge_api_key.is_empty());
    }
}
