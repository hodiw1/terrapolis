//! Діагностика помилок і крашів: першопричина простою мовою (UKR / ENG), виявлений
//! проблемний мод чи файл і покрокова інструкція виправлення.
//!
//! Два входи:
//! - [`analyze_crash`] — гра завершилась із помилкою: код виходу, `game_output.log`,
//!   `logs/latest.log`, останній `crash-reports/crash-*.txt` і `hs_err_pid*.log` (краш JVM);
//! - [`analyze_error`] — помилка самого лаунчера (диск, права, мережа, дзеркала, SHA-256).
//!
//! Правила йдуть від найконкретніших до загальних: битий `.jar` перевіряється раніше за
//! «конфлікт модів», бо саме він часто й спричиняє збій завантаження модів.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

// ───────────────────────────── модель ─────────────────────────────

/// Текст двома мовами — інтерфейс показує потрібну.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Text {
    pub uk: String,
    pub en: String,
}

fn tx(uk: impl Into<String>, en: impl Into<String>) -> Text {
    Text {
        uk: uk.into(),
        en: en.into(),
    }
}

impl Text {
    pub fn get(&self, en: bool) -> &str {
        if en {
            &self.en
        } else {
            &self.uk
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Гра / встановлення неможливі без втручання.
    Critical,
    #[default]
    Error,
    /// Можна грати далі, але щось не так (мережа, сервер, шейдери).
    Warning,
}

/// Головна дія у вікні діагностики.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    #[default]
    None,
    /// «Полагодити / Repair» — повна перевірка SHA-256 і докачування файлів збірки.
    Repair,
    /// Повзунок ОЗП у Налаштуваннях.
    Ram,
    /// Вибір іншої папки даних у Налаштуваннях (місце на диску, довгий шлях, права).
    DataFolder,
    /// Повторити дію (мережа).
    Retry,
    /// Оновити драйвер відеокарти (посилання виробника).
    Drivers,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Diagnosis {
    /// Стабільний ідентифікатор класу збою: `memory_low`, `java_version`, `mixin`, `corrupt_jar`, ...
    pub category: String,
    pub title: Text,
    /// Що сталося — одним-двома реченнями.
    pub summary: Text,
    pub probable_cause: Text,
    pub fix_steps: Vec<Text>,
    /// Виявлений винуватець: id / назва мода, `.jar`, конфіг, DLL драйвера, файл із 404.
    pub culprit_mod_or_file: Option<String>,
    /// Фрагмент логу навколо знайденої ознаки.
    pub raw_excerpt: String,
    pub severity: Severity,
    /// Чи допоможе «Полагодити / Repair» (перевірка й докачування файлів збірки).
    pub can_repair: bool,
    pub action: Action,
    /// Рекомендований обсяг ОЗП для повзунка (МБ), якщо причина — пам'ять.
    pub suggested_ram_mb: Option<u32>,
}

/// Усе, що відомо про завершення гри.
#[derive(Default)]
pub struct CrashContext {
    pub exit_code: Option<i32>,
    /// stdout + stderr процесу гри (`.launcher/game_output.log`).
    pub game_log: String,
    /// `logs/latest.log` збірки.
    pub latest_log: String,
    /// Останній `crash-reports/crash-*.txt` цього запуску.
    pub crash_report: String,
    pub crash_report_name: Option<String>,
    /// `hs_err_pid*.log` — нативний краш JVM.
    pub hs_err: String,
    pub ram_mb: u32,
    pub total_ram_mb: u32,
    pub recommended_ram_mb: Option<u32>,
    pub java_major: Option<u32>,
}

const EXCERPT_MAX: usize = 4000;

// ───────────────────────────── пошук у тексті ─────────────────────────────

/// Текст і його ASCII-нижній регістр (байтові позиції збігаються — можна різати оригінал).
struct Hay<'a> {
    text: &'a str,
    lower: String,
}

impl<'a> Hay<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            lower: text.to_ascii_lowercase(),
        }
    }

    /// Перша позиція будь-якої з ознак (ознаки — у нижньому регістрі).
    fn find_any(&self, needles: &[&str]) -> Option<usize> {
        needles.iter().filter_map(|n| self.lower.find(n)).min()
    }

    fn has(&self, needle: &str) -> bool {
        self.lower.contains(needle)
    }

    fn line_start(&self, index: usize) -> usize {
        self.text[..index].rfind('\n').map(|i| i + 1).unwrap_or(0)
    }

    fn line_end(&self, index: usize) -> usize {
        self.text[index..].find('\n').map(|i| index + i).unwrap_or(self.text.len())
    }

    fn line_at(&self, index: usize) -> &'a str {
        self.text[self.line_start(index)..self.line_end(index)].trim_end_matches('\r')
    }

    /// Рядки навколо позиції: `before` вище, `after` нижче.
    fn around(&self, index: usize, before: usize, after: usize) -> &'a str {
        let mut start = self.line_start(index);
        for _ in 0..before {
            if start == 0 {
                break;
            }
            start = self.line_start(start - 1);
        }
        let mut end = self.line_end(index);
        for _ in 0..after {
            if end >= self.text.len() {
                break;
            }
            end = self.line_end(end + 1);
        }
        &self.text[start..end]
    }

    /// Текст від позиції до кінця (для пошуку деталей нижче ознаки).
    fn from(&self, index: usize) -> &'a str {
        &self.text[index..]
    }
}

fn excerpt(text: &str) -> String {
    let text = text.trim_matches(['\n', '\r']);
    if text.len() <= EXCERPT_MAX {
        return text.to_string();
    }
    let mut cut = EXCERPT_MAX;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n…", &text[..cut])
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '%' | '#' | '!' | '~' | ' ')
}

/// Ім'я `.jar` у фрагменті: `mods/Some Mod-1.0.jar`, `~[examplemod-1.0.jar%23123!/:?]`.
/// Пропускає ядро гри та завантажувача (minecraft, forge, fmlloader, ...).
fn jar_in(text: &str) -> Option<String> {
    const CORE: [&str; 14] = [
        "minecraft", "client-", "forge-", "fmlloader", "fmlcore", "javafmllanguage", "lowcodelanguage",
        "mclanguage", "securejarhandler", "bootstraplauncher", "modlauncher", "mixin-", "fabric-loader", "launchwrapper",
    ];
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(".jar") {
        let end = from + found + 4;
        from = end;
        // Кінець імені файлу, а не «.jarfile», «impl.Jar.<init>» чи «.jar.disabled».
        let after = lower[end..].chars().next();
        let boundary = after.map_or(true, |c| {
            c.is_whitespace() || matches!(c, ']' | ':' | '!' | '%' | '"' | '\'' | ')' | ',' | '/' | ';' | '}')
        });
        if !boundary {
            continue;
        }
        let head = &text[..end - 4];
        let stop = head.char_indices().rev().find(|(_, c)| !is_name_char(*c));
        let start = stop.map(|(i, c)| i + c.len_utf8()).unwrap_or(0);
        let raw = text[start..end].trim().trim_start_matches(['~', '!', '#']).trim();
        // Пробіли в імені допустимі лише після шляху (`mods/Better Animals.jar`), інакше — останнє слово.
        let after_path = matches!(stop, Some((_, '/' | '\\')));
        let name = if after_path {
            raw
        } else {
            raw.rsplit(char::is_whitespace).next().unwrap_or(raw)
        };
        let name = percent_decode(name);
        let lower_name = name.to_ascii_lowercase();
        if name.len() <= 4 || CORE.iter().any(|core| lower_name.starts_with(core)) {
            continue;
        }
        return Some(name);
    }
    None
}

/// Найближчий `.jar` до позиції: спершу її рядок, потім рядки навколо.
fn jar_near(hay: &Hay, index: usize) -> Option<String> {
    jar_in(hay.line_at(index))
        .or_else(|| jar_in(hay.around(index, 0, 6)))
        .or_else(|| jar_in(hay.around(index, 4, 0)))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Значення між `'...'` після мітки: `Mod ID: 'geckolib'` → `geckolib`.
fn quoted_after<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    let lower = text.to_ascii_lowercase();
    let at = lower.find(&label.to_ascii_lowercase())? + label.len();
    let rest = &text[at..];
    let open = rest.find(['\'', '"'])?;
    let quote = rest[open..].chars().next()?;
    let rest = &rest[open + 1..];
    let close = rest.find(quote)?;
    let value = rest[..close].trim();
    (!value.is_empty() && value.len() <= 80).then_some(value)
}

/// Слово (ідентифікатор) одразу після мітки: `from mod sodium` → `sodium`.
fn word_after<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    let lower = text.to_ascii_lowercase();
    let at = lower.find(&label.to_ascii_lowercase())? + label.len();
    let rest = text[at..].trim_start_matches([' ', '\'', '"', '[', '(']);
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '$')))
        .unwrap_or(rest.len());
    let word = rest[..end].trim_end_matches(['.', '/']);
    (!word.is_empty() && word.len() <= 160).then_some(word)
}

/// Конфіг міксинів у фрагменті: `sodium.mixins.json`, `mixins.iris.json`.
fn mixin_config(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(".json") {
        let end = from + found + 5;
        from = end;
        let start = lower[..end - 5]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
            .map(|i| i + 1)
            .unwrap_or(0);
        let token = &text[start..end];
        if token.to_ascii_lowercase().contains("mixin") && token.len() > 10 {
            return Some(token.to_string());
        }
    }
    None
}

/// `sodium.mixins.json` → `sodium`, `mixins.iris.json` → `iris`, `create-common.mixins.json` → `create`.
fn mod_from_mixin_config(config: &str) -> Option<String> {
    const SKIP: [&str; 10] = ["mixins", "mixin", "json", "client", "common", "server", "core", "compat", "refmap", "accessors"];
    let token = config
        .trim_end_matches(".json")
        .split('.')
        .find(|part| !part.is_empty() && !SKIP.contains(&part.to_ascii_lowercase().as_str()))?;
    let mut id = token.to_string();
    for suffix in ["-common", "-forge", "-fabric", "-client", "_common", "-mixins", "_mixins"] {
        if id.to_ascii_lowercase().ends_with(suffix) {
            id.truncate(id.len() - suffix.len());
        }
    }
    (!id.is_empty()).then_some(id)
}

/// Файл конфігу у фрагменті: `config/fnafmod-common.toml`, `sodium-options.json`.
fn config_file(text: &str) -> Option<String> {
    const EXTENSIONS: [&str; 6] = [".toml", ".json5", ".json", ".cfg", ".properties", ".yml"];
    let lower = text.to_ascii_lowercase();
    let mut best: Option<(usize, String)> = None;
    for extension in EXTENSIONS {
        let mut from = 0;
        while let Some(found) = lower[from..].find(extension) {
            let end = from + found + extension.len();
            from = end;
            if lower[end..].chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
                continue;
            }
            let start = text[..end - extension.len()]
                .rfind(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | '\\')))
                .map(|i| i + 1)
                .unwrap_or(0);
            let path = text[start..end].replace('\\', "/");
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            if name.len() <= extension.len() || name.to_ascii_lowercase().contains("mixin") {
                continue;
            }
            let shown = match path.to_ascii_lowercase().find("config/") {
                Some(at) => path[at..].to_string(),
                None => name,
            };
            if best.as_ref().map(|(at, _)| start < *at).unwrap_or(true) {
                best = Some((start, shown));
            }
        }
    }
    best.map(|(_, path)| path)
}

/// Остання частина адреси з повідомлення: `HTTP 404 Not Found: https://…/mods/a%20b.jar` → `a b.jar`.
fn file_from_url(message: &str) -> Option<String> {
    let at = message.find("https://").or_else(|| message.find("http://"))?;
    let url = message[at..]
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ',' | '<' | '>'))
        .next()?;
    let path = url.split(['?', '#']).next()?.trim_end_matches(':');
    let last = path.rsplit('/').next()?;
    let name = percent_decode(last);
    (!name.is_empty() && name.len() <= 120 && name.contains('.')).then_some(name)
}

fn round_ram(mb: u32) -> u32 {
    (mb / 512) * 512
}

// ───────────────────────────── конструктор ─────────────────────────────

struct Builder {
    d: Diagnosis,
}

fn diag(category: &str, severity: Severity) -> Builder {
    Builder {
        d: Diagnosis {
            category: category.to_string(),
            severity,
            ..Diagnosis::default()
        },
    }
}

impl Builder {
    fn title(mut self, uk: &str, en: &str) -> Self {
        self.d.title = tx(uk, en);
        self
    }
    fn summary(mut self, uk: impl Into<String>, en: impl Into<String>) -> Self {
        self.d.summary = tx(uk, en);
        self
    }
    fn cause(mut self, uk: impl Into<String>, en: impl Into<String>) -> Self {
        self.d.probable_cause = tx(uk, en);
        self
    }
    fn step(mut self, uk: impl Into<String>, en: impl Into<String>) -> Self {
        self.d.fix_steps.push(tx(uk, en));
        self
    }
    fn culprit(mut self, culprit: Option<String>) -> Self {
        self.d.culprit_mod_or_file = culprit.filter(|c| !c.trim().is_empty());
        self
    }
    fn excerpt(mut self, text: &str) -> Self {
        self.d.raw_excerpt = excerpt(text);
        self
    }
    fn repair(mut self) -> Self {
        self.d.can_repair = true;
        if self.d.action == Action::None {
            self.d.action = Action::Repair;
        }
        self
    }
    fn action(mut self, action: Action) -> Self {
        self.d.action = action;
        self
    }
    fn ram(mut self, mb: Option<u32>) -> Self {
        self.d.suggested_ram_mb = mb;
        self
    }
    fn done(self) -> Diagnosis {
        self.d
    }
}

fn culprit_label(culprit: &Option<String>) -> (String, String) {
    match culprit {
        Some(c) => (format!(" «{c}»"), format!(" \"{c}\"")),
        None => (String::new(), String::new()),
    }
}

// ───────────────────────────── краші гри ─────────────────────────────

/// Причина, з якою завершилася гра. Повертає найконкретніший знайдений діагноз.
pub fn analyze_crash(ctx: &CrashContext) -> Diagnosis {
    // Звіт про краш і hs_err — найточніші; лог гри — для ознак, яких у звіті немає.
    let mut text = String::new();
    for part in [&ctx.hs_err, &ctx.crash_report, &ctx.latest_log, &ctx.game_log] {
        if !part.trim().is_empty() {
            text.push_str(part);
            text.push('\n');
        }
    }
    let hay = Hay::new(&text);
    let mut found = detect_jvm(ctx, &hay)
        .or_else(|| detect_memory(ctx, &hay))
        .or_else(|| detect_java_version(ctx, &hay))
        .or_else(|| detect_corrupt_jar(&hay))
        .or_else(|| detect_duplicates(&hay))
        .or_else(|| detect_missing_deps(&hay))
        .or_else(|| detect_mixin(&hay))
        .or_else(|| detect_config(&hay))
        .or_else(|| detect_options(&hay))
        .or_else(|| detect_shaders(&hay))
        .or_else(|| detect_graphics(&hay))
        .or_else(|| detect_wrong_side(&hay))
        .or_else(|| detect_mod_loading(&hay))
        .or_else(|| detect_linkage(&hay))
        .or_else(|| detect_server(&hay))
        .or_else(|| detect_exit_code(ctx, &hay))
        .unwrap_or_else(|| generic_crash(ctx, &hay));
    if found.raw_excerpt.is_empty() {
        found.raw_excerpt = excerpt(&tail_lines(&text, 40));
    }
    // Звідки фрагмент: назва звіту про краш цього запуску.
    if let Some(name) = ctx.crash_report_name.as_deref().filter(|_| !ctx.crash_report.trim().is_empty()) {
        found.raw_excerpt = format!("[crash-reports/{name}]\n{}", found.raw_excerpt);
    }
    found
}

fn tail_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

/// Нативний краш JVM: драйвер відеокарти чи пошкоджена Java.
fn detect_jvm(_ctx: &CrashContext, hay: &Hay) -> Option<Diagnosis> {
    const DRIVERS: [(&str, &str); 12] = [
        ("ig75icd64.dll", "Intel"),
        ("ig9icd64.dll", "Intel"),
        ("ig8icd64.dll", "Intel"),
        ("ig7icd64.dll", "Intel"),
        ("igxelpicd64.dll", "Intel"),
        ("igdumdim64.dll", "Intel"),
        ("atio6axx.dll", "AMD"),
        ("atioglxx.dll", "AMD"),
        ("amdxc64.dll", "AMD"),
        ("nvoglv64.dll", "NVIDIA"),
        ("nvoglv32.dll", "NVIDIA"),
        ("nvd3dumx.dll", "NVIDIA"),
    ];
    let violation = hay.find_any(&["exception_access_violation", "0xc0000005", "sigsegv"]);
    let driver = DRIVERS
        .iter()
        .filter_map(|(dll, vendor)| hay.lower.find(dll).map(|at| (at, *dll, *vendor)))
        .min_by_key(|(at, _, _)| *at);
    if let (Some(_), Some((at, dll, vendor))) = (violation, driver) {
        let site = match vendor {
            "Intel" => "intel.com/content/www/us/en/download-center",
            "AMD" => "amd.com/support",
            _ => "nvidia.com/drivers",
        };
        return Some(
            diag("gpu_driver", Severity::Critical)
                .title("Збій відеодрайвера", "Graphics driver crash")
                .summary(
                    format!("Гра аварійно завершилася всередині драйвера відеокарти {vendor} ({dll})."),
                    format!("The game crashed inside the {vendor} graphics driver ({dll})."),
                )
                .cause(
                    "Застарілий або пошкоджений драйвер відеокарти (EXCEPTION_ACCESS_VIOLATION). Буває й через оверлеї (Discord, MSI Afterburner) чи агресивні шейдери.",
                    "An outdated or broken graphics driver (EXCEPTION_ACCESS_VIOLATION). Overlays (Discord, MSI Afterburner) or heavy shaders can also trigger it.",
                )
                .step(
                    format!("Завантаж свіжий драйвер {vendor} з офіційного сайту ({site}) і встанови його з «чистою інсталяцією»."),
                    format!("Download the latest {vendor} driver from the official site ({site}) and install it with a \"clean install\"."),
                )
                .step(
                    "На ноутбуці з двома відеокартами: Параметри Windows → Дисплей → Графіка → для javaw.exe обери «Висока продуктивність».",
                    "On a laptop with two GPUs: Windows Settings → Display → Graphics → set javaw.exe to \"High performance\".",
                )
                .step(
                    "Вимкни оверлеї (Discord, GeForce Experience, MSI Afterburner) і шейдери, потім запусти гру знову.",
                    "Turn off overlays (Discord, GeForce Experience, MSI Afterburner) and shaders, then start the game again.",
                )
                .culprit(Some(dll.to_string()))
                .excerpt(hay.around(at, 3, 3))
                .action(Action::Drivers)
                .done(),
        );
    }
    if let Some(at) = violation {
        if hay.has("jvm.dll") || hay.has("libjvm") || hay.has("problematic frame") {
            let frame = hay.find_any(&["problematic frame"]).unwrap_or(at);
            return Some(
                diag("jvm_crash", Severity::Critical)
                    .title("Аварійне завершення Java", "Java crashed")
                    .summary(
                        "Віртуальна машина Java аварійно завершилася (нативний збій, файл hs_err_pid).",
                        "The Java virtual machine crashed (native failure, hs_err_pid file).",
                    )
                    .cause(
                        "Пошкоджені файли Java або гри, нестабільний розгін ОЗП/процесора чи несумісний нативний мод.",
                        "Damaged Java or game files, an unstable RAM/CPU overclock or an incompatible native mod.",
                    )
                    .step(
                        "Натисни «Полагодити» — лаунчер перевірить SHA-256 файлів збірки та бібліотек і докачає пошкоджені.",
                        "Press \"Repair\" — the launcher checks SHA-256 of the modpack and libraries and re-downloads damaged files.",
                    )
                    .step(
                        "Якщо не допомогло — вимкни розгін (XMP/EXPO, Afterburner) і онови драйвер відеокарти.",
                        "If it doesn't help, disable overclocking (XMP/EXPO, Afterburner) and update the GPU driver.",
                    )
                    .excerpt(hay.around(frame, 2, 6))
                    .repair()
                    .done(),
            );
        }
    }
    None
}

fn java_from_class(version: f32) -> u32 {
    (version as u32).saturating_sub(44)
}

/// Число після мітки: `class file version 65.0` → 65.0.
fn number_after(text: &str, label: &str) -> Option<f32> {
    let lower = text.to_ascii_lowercase();
    let at = lower.find(label)? + label.len();
    let rest = text[at..].trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    rest[..end].trim_end_matches('.').parse().ok()
}

fn detect_java_version(ctx: &CrashContext, hay: &Hay) -> Option<Diagnosis> {
    if let Some(at) = hay.find_any(&["unsupportedclassversionerror", "has been compiled by a more recent version", "unsupported major.minor version"]) {
        let block = hay.around(at, 0, 3);
        let need = number_after(block, "class file version")
            .or_else(|| number_after(block, "major.minor version"))
            .map(java_from_class);
        let have = number_after(block, "class file versions up to").map(java_from_class).or(ctx.java_major);
        let class = word_after(block, "unsupportedclassversionerror:")
            .map(|c| c.replace('/', "."));
        let culprit = jar_near(hay, at).or(class);
        let (need_uk, need_en) = match (need, have) {
            (Some(n), Some(h)) => (format!("Потрібна Java {n}, а запущено Java {h}."), format!("Java {n} is required, but Java {h} is running.")),
            (Some(n), None) => (format!("Потрібна Java {n}."), format!("Java {n} is required.")),
            _ => (String::new(), String::new()),
        };
        let (c_uk, c_en) = culprit_label(&culprit);
        return Some(
            diag("java_version", Severity::Critical)
                .title("Несумісна версія Java", "Incompatible Java version")
                .summary(
                    format!("Клас{c_uk} скомпільовано для новішої Java, ніж та, що запускає гру. {need_uk}"),
                    format!("Class{c_en} was compiled for a newer Java than the one running the game. {need_en}"),
                )
                .cause(
                    "Мод зібрано під іншу версію Minecraft/Java (наприклад, Java 17/21-мод у збірці на Java 8), або в маніфесті збірки вказано не ту java_major.",
                    "A mod was built for another Minecraft/Java version (e.g. a Java 17/21 mod in a Java 8 modpack), or the modpack manifest specifies the wrong java_major.",
                )
                .step(
                    "Натисни «Полагодити» — лаунчер перевірить і докачає Java, потрібну збірці.",
                    "Press \"Repair\" — the launcher checks and downloads the Java version the modpack needs.",
                )
                .step(
                    format!("Якщо помилка повторюється — мод{c_uk} не підходить до цієї версії гри: прибери його або заміни версією для своєї версії Minecraft."),
                    format!("If it happens again, the mod{c_en} doesn't fit this game version: remove it or replace it with a build for your Minecraft version."),
                )
                .step(
                    "Для збірки проєкту — надішли звіт адміністратору: можливо, у manifest.json потрібно змінити java_major.",
                    "For a project modpack, send the report to the admin: java_major in manifest.json may need changing.",
                )
                .culprit(culprit)
                .excerpt(block)
                .repair()
                .done(),
        );
    }
    // Forge 1.12 і старші під Java 9+.
    if let Some(at) = hay.find_any(&["cannot be cast to class java.net.urlclassloader", "cannot be cast to java.net.urlclassloader"]) {
        return Some(
            diag("java_version", Severity::Critical)
                .title("Потрібна Java 8", "Java 8 is required")
                .summary(
                    "Стара версія Forge (1.12.2 і раніше) запущена на новій Java і не може завантажити класи.",
                    "An old Forge (1.12.2 and earlier) is running on a newer Java and can't load classes.",
                )
                .cause(
                    "Ці версії Minecraft працюють лише на Java 8.",
                    "These Minecraft versions only work on Java 8.",
                )
                .step(
                    "Натисни «Полагодити» — лаунчер підбере й докачає Java 8 для цієї збірки.",
                    "Press \"Repair\" — the launcher picks and downloads Java 8 for this modpack.",
                )
                .step(
                    "Для збірки проєкту — повідом адміністратора: у manifest.json має бути \"java_major\": 8.",
                    "For a project modpack, tell the admin: manifest.json should contain \"java_major\": 8.",
                )
                .excerpt(hay.around(at, 1, 4))
                .repair()
                .done(),
        );
    }
    if let Some(at) = hay.find_any(&["unrecognized vm option", "unrecognized option:", "could not create the java virtual machine"]) {
        return Some(
            diag("java_args", Severity::Critical)
                .title("Java не запустилася", "Java failed to start")
                .summary(
                    "Java відхилила параметри запуску і не створила віртуальну машину.",
                    "Java rejected the launch options and couldn't create the virtual machine.",
                )
                .cause(
                    "Параметр JVM не підтримується цією версією Java — зазвичай невідповідність версії Java і збірки.",
                    "A JVM option isn't supported by this Java version — usually a Java/modpack version mismatch.",
                )
                .step(
                    "Натисни «Полагодити», щоб лаунчер перевірив Java для цієї збірки.",
                    "Press \"Repair\" so the launcher verifies Java for this modpack.",
                )
                .excerpt(hay.around(at, 1, 3))
                .repair()
                .done(),
        );
    }
    None
}

fn detect_memory(ctx: &CrashContext, hay: &Hay) -> Option<Diagnosis> {
    let total = ctx.total_ram_mb;
    let cap = if total > 0 { total.saturating_sub(2048).max(1024) } else { 16384 };
    if let Some(at) = hay.find_any(&[
        "could not reserve enough space",
        "invalid maximum heap size",
        "initial heap size set to a larger value",
        "there is insufficient memory for the java runtime",
        "native memory allocation (malloc) failed",
        "native memory allocation (mmap) failed",
    ]) {
        let target = if ctx.ram_mb > 0 {
            let mut t = ctx.ram_mb.saturating_sub(1024).min(cap);
            if total > 0 {
                t = t.min(total * 6 / 10);
            }
            Some(round_ram(t.max(2048)))
        } else {
            None
        };
        let (ram_uk, ram_en) = match target {
            Some(t) => (format!("Зменш ОЗП у Налаштуваннях до {} ГБ (зараз {} ГБ).", gb(t), gb(ctx.ram_mb)), format!("Lower RAM in Settings to {} GB (currently {} GB).", gb(t), gb(ctx.ram_mb))),
            None => ("Зменш ОЗП у Налаштуваннях (кнопка «Поставити рекомендоване»).".to_string(), "Lower RAM in Settings (\"Use recommended\").".to_string()),
        };
        return Some(
            diag("memory_too_high", Severity::Critical)
                .title("Забагато пам'яті для Java", "Too much memory for Java")
                .summary(
                    "Java не змогла виділити вказаний обсяг ОЗП і не запустилася.",
                    "Java couldn't allocate the requested amount of RAM and didn't start.",
                )
                .cause(
                    "Повзунок ОЗП вищий за вільну пам'ять комп'ютера (або Windows обмежила файл підкачки).",
                    "The RAM slider is higher than the PC's free memory (or Windows limited the page file).",
                )
                .step(ram_uk, ram_en)
                .step(
                    "Закрий браузер та інші важкі програми перед запуском гри.",
                    "Close the browser and other heavy programs before starting the game.",
                )
                .step(
                    "Якщо пам'яті все одно бракує — увімкни автоматичний розмір файлу підкачки в Windows.",
                    "If memory is still short, enable the automatic page file size in Windows.",
                )
                .excerpt(hay.around(at, 1, 3))
                .action(Action::Ram)
                .ram(target)
                .done(),
        );
    }
    let oom = hay.find_any(&["java.lang.outofmemoryerror", "gc overhead limit exceeded"]);
    let by_code = matches!(ctx.exit_code, Some(-805306369) | Some(137));
    if oom.is_none() && !by_code {
        return None;
    }
    let line = oom.map(|at| hay.line_at(at).to_ascii_lowercase()).unwrap_or_default();
    let (kind_uk, kind_en, cause_uk, cause_en) = if line.contains("metaspace") {
        ("Metaspace", "Metaspace", "Забагато класів (модів) для поточного обсягу пам'яті.", "Too many classes (mods) for the current amount of memory.")
    } else if line.contains("direct buffer") {
        ("Direct buffer memory", "Direct buffer memory", "Бракує пам'яті поза кучею — шейдери, великі текстури чи ресурс-паки.", "Off-heap memory ran out — shaders, large textures or resource packs.")
    } else {
        ("Java heap space", "Java heap space", "Збірці потрібно більше ОЗП, ніж виділено в лаунчері.", "The modpack needs more RAM than the launcher allocates.")
    };
    let wanted = ctx
        .recommended_ram_mb
        .unwrap_or(0)
        .max(ctx.ram_mb.saturating_add(2048));
    let target = (ctx.ram_mb > 0).then(|| round_ram(wanted.min(cap)));
    let can_grow = matches!(target, Some(t) if t > ctx.ram_mb);
    let (ram_uk, ram_en) = match target {
        Some(t) if can_grow => (
            format!("Збільш ОЗП у Налаштуваннях до {} ГБ (зараз {} ГБ).", gb(t), gb(ctx.ram_mb)),
            format!("Increase RAM in Settings to {} GB (currently {} GB).", gb(t), gb(ctx.ram_mb)),
        ),
        Some(_) => (
            "Повзунок ОЗП уже на максимумі для цього ПК: закрий інші програми або вимкни шейдери й важкі ресурс-паки.".to_string(),
            "The RAM slider is already at this PC's maximum: close other programs or turn off shaders and heavy resource packs.".to_string(),
        ),
        None => ("Збільш ОЗП у Налаштуваннях.".to_string(), "Increase RAM in Settings.".to_string()),
    };
    let code_note = match ctx.exit_code {
        Some(-805306369) => (" Код виходу -805306369 (0xCFFFFFFF) означає нестачу пам'яті.", " Exit code -805306369 (0xCFFFFFFF) means out of memory."),
        Some(137) => (" Код виходу 137 — процес завершила система через нестачу пам'яті.", " Exit code 137 — the system killed the process for lack of memory."),
        _ => ("", ""),
    };
    let at = oom.unwrap_or(0);
    Some(
        diag("memory_low", Severity::Critical)
            .title("Грі не вистачило пам'яті", "The game ran out of memory")
            .summary(
                format!("Java вичерпала пам'ять ({kind_uk}).{}", code_note.0),
                format!("Java ran out of memory ({kind_en}).{}", code_note.1),
            )
            .cause(cause_uk, cause_en)
            .step(ram_uk, ram_en)
            .step(
                "Не ставь більше ніж (ОЗП комп'ютера − 2 ГБ): Windows теж потрібна пам'ять.",
                "Don't go above (PC RAM − 2 GB): Windows needs memory too.",
            )
            .step(
                "Якщо гра падає й далі — вимкни шейдери та ресурс-паки високої роздільності.",
                "If it still crashes, turn off shaders and high-resolution resource packs.",
            )
            .excerpt(if oom.is_some() { hay.around(at, 1, 4) } else { "" })
            .action(Action::Ram)
            .ram(target.filter(|_| can_grow))
            .done(),
    )
}

fn gb(mb: u32) -> String {
    let value = mb as f32 / 1024.0;
    if (value - value.round()).abs() < 0.05 {
        format!("{}", value.round() as u32)
    } else {
        format!("{value:.1}")
    }
}

fn detect_corrupt_jar(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "zipexception",
        "invalid cen header",
        "invalid loc header",
        "zip end header not found",
        "error in opening zip file",
        "zip file is empty",
        "java.util.zip.ziperror",
        "invalid or corrupt jarfile",
        "is not a valid mod file",
        "failed to read mod file",
        "is not a jar file",
        "invalid jar file",
    ])?;
    let culprit = jar_near(hay, at);
    let (c_uk, c_en) = culprit_label(&culprit);
    Some(
        diag("corrupt_jar", Severity::Critical)
            .title("Пошкоджений файл мода", "Damaged mod file")
            .summary(
                format!("Архів мода{c_uk} пошкоджений — гра не може його прочитати."),
                format!("The mod archive{c_en} is damaged — the game can't read it."),
            )
            .cause(
                "Файл недокачався (обрив з'єднання), його пошкодив антивірус або диск, або у mods/ лежить не .jar, а сторінка-заглушка.",
                "The file didn't finish downloading (connection drop), an antivirus or the disk damaged it, or mods/ contains a stub page instead of a .jar.",
            )
            .step(
                "Натисни «Полагодити» — лаунчер звірить SHA-256 кожного файлу збірки і заново завантажить пошкоджені.",
                "Press \"Repair\" — the launcher compares SHA-256 of every modpack file and re-downloads damaged ones.",
            )
            .step(
                format!("Для власної збірки: видали{c_uk} з папки mods/ і встанови мод заново з каталогу."),
                format!("For a custom modpack: delete{c_en} from the mods/ folder and reinstall the mod from the catalog."),
            )
            .step(
                "Якщо файл псується знову — додай папку лаунчера у винятки антивірусу.",
                "If the file gets damaged again, add the launcher folder to your antivirus exclusions.",
            )
            .culprit(culprit)
            .excerpt(hay.around(at, 2, 4))
            .repair()
            .done(),
    )
}

fn detect_duplicates(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "duplicatemodsfoundexception",
        "found a duplicate mod",
        "found duplicate mods",
        "duplicate mods found",
        "duplicate mod ",
        "is provided by multiple mods",
    ])?;
    let block = hay.around(at, 0, 4);
    let culprit = word_after(block, "found a duplicate mod")
        .map(str::to_string)
        .or_else(|| quoted_after(block, "mod id:").map(str::to_string))
        .or_else(|| quoted_after(block, "mod id").map(str::to_string))
        .or_else(|| jar_in(block));
    let (c_uk, c_en) = culprit_label(&culprit);
    Some(
        diag("duplicate_mods", Severity::Critical)
            .title("Дублікати модів", "Duplicate mods")
            .summary(
                format!("У папці mods/ кілька копій одного мода{c_uk}."),
                format!("The mods/ folder contains several copies of the same mod{c_en}."),
            )
            .cause(
                "Стара й нова версії мода лежать поруч (наприклад, після ручного оновлення).",
                "An old and a new version of the mod sit side by side (e.g. after a manual update).",
            )
            .step(
                "Для збірки проєкту натисни «Полагодити» — зайві .jar, яких немає в збірці, буде прибрано.",
                "For a project modpack press \"Repair\" — extra .jar files not in the modpack are removed.",
            )
            .step(
                format!("Для власної збірки відкрий папку mods/ і залиш лише одну (новішу) версію{c_uk}."),
                format!("For a custom modpack open mods/ and keep only one (the newer) version{c_en}."),
            )
            .culprit(culprit)
            .excerpt(block)
            .repair()
            .done(),
    )
}

fn detect_missing_deps(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "missing or unsupported mandatory dependencies",
        "missingmodsexception",
        "dependencyresolutionexception",
        "modresolutionexception",
        "incompatible mods found",
        "incompatible mod set",
        "which is missing!",
        ", which is missing",
        "missing mods:",
    ])?;
    let block = hay.around(at, 0, 8);
    // Forge 1.17+: Mod ID: 'geckolib', Requested by: 'fnafmod', Expected range: '[4.2,)', Actual version: '[MISSING]'
    let forge_missing = quoted_after(block, "mod id:").map(str::to_string);
    let forge_by = quoted_after(block, "requested by:").map(str::to_string);
    // Fabric/Quilt: - Mod 'Sodium Extra' (sodium-extra) 0.5.1 requires any version of sodium, which is missing!
    let fabric_mod = quoted_after(block, "- mod ").map(str::to_string);
    let fabric_dep = block.to_ascii_lowercase().find("version of ").and_then(|i| {
        let rest = &block[i + "version of ".len()..];
        let end = rest.find([',', '\n', '!']).unwrap_or(rest.len());
        let dep = rest[..end].trim().trim_start_matches("mod ").trim_matches(['\'', '"']).trim();
        (!dep.is_empty() && dep.len() <= 64).then(|| dep.to_string())
    });
    // Forge 1.12: MissingModsException: Mod examplemod (Example Mod) requires [jei@[4.0,)]
    let legacy = word_after(block, "missingmodsexception: mod ").map(str::to_string);
    let legacy_dep = block.find("requires [").and_then(|i| {
        let rest = &block[i + "requires [".len()..];
        let end = rest.find(['@', ']', ',']).unwrap_or(rest.len());
        let dep = rest[..end].trim();
        (!dep.is_empty()).then(|| dep.to_string())
    });

    let missing = forge_missing.clone().or(fabric_dep.clone()).or(legacy_dep);
    let requester = forge_by.or(fabric_mod).or(legacy);
    let culprit = match (&requester, &missing) {
        (Some(r), Some(m)) => Some(format!("{r} → {m}")),
        (None, Some(m)) => Some(m.clone()),
        (Some(r), None) => Some(r.clone()),
        _ => None,
    };
    let (m_uk, m_en) = culprit_label(&missing);
    let (r_uk, r_en) = culprit_label(&requester);
    Some(
        diag("missing_dependency", Severity::Critical)
            .title("Бракує залежності мода", "A mod dependency is missing")
            .summary(
                format!("Мод{r_uk} не може завантажитися: бракує бібліотеки чи мода{m_uk} або вона не тієї версії."),
                format!("The mod{r_en} can't load: the library or mod{m_en} is missing or the wrong version."),
            )
            .cause(
                "Мод додали без його залежності, або версії модів не збігаються між собою чи з версією завантажувача (Forge / NeoForge / Fabric / Quilt).",
                "A mod was added without its dependency, or mod versions don't match each other or the loader (Forge / NeoForge / Fabric / Quilt).",
            )
            .step(
                "Для збірки проєкту натисни «Полагодити» — лаунчер відновить точний набір модів зі збірки.",
                "For a project modpack press \"Repair\" — the launcher restores the exact set of mods from the modpack.",
            )
            .step(
                format!("Для власної збірки встанови{m_uk} з каталогу (Modrinth / CurseForge) у версії для своєї гри й завантажувача."),
                format!("For a custom modpack install{m_en} from the catalog (Modrinth / CurseForge) for your game and loader version."),
            )
            .step(
                format!("Або прибери мод{r_uk}, якщо він тобі не потрібен."),
                format!("Or remove the mod{r_en} if you don't need it."),
            )
            .culprit(culprit)
            .excerpt(block)
            .repair()
            .done(),
    )
}

fn detect_mixin(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "mixinapplyerror",
        "mixintransformererror",
        "mixin apply failed",
        "mixin apply for mod",
        "invalidmixinexception",
        "invalidinjectionexception",
        "mixinprepareerror",
        "mixininitialisationerror",
        "critical injection failure",
    ])?;
    let after = hay.from(at);
    let window = &after[..after.len().min(6000)];
    let from_mod = word_after(window, "from mod ")
        .or_else(|| word_after(window, "mixin apply for mod "))
        .map(str::to_string);
    let config = mixin_config(window);
    let culprit = from_mod
        .clone()
        .or_else(|| config.as_deref().and_then(mod_from_mixin_config))
        .or_else(|| jar_near(hay, at));
    let config_note = config
        .as_ref()
        .map(|c| (format!(" (конфіг міксинів {c})"), format!(" (mixin config {c})")))
        .unwrap_or_default();
    let (c_uk, c_en) = culprit_label(&culprit);
    Some(
        diag("mixin", Severity::Critical)
            .title("Конфлікт модів (Mixin)", "Mod conflict (Mixin)")
            .summary(
                format!("Мод{c_uk} не зміг вбудуватися в код гри{}.", config_note.0),
                format!("The mod{c_en} failed to patch the game code{}.", config_note.1),
            )
            .cause(
                "Мод несумісний з версією Minecraft / завантажувача або з іншим модом, що змінює той самий код (часто — оптимізатори: Sodium/Embeddium/Rubidium, OptiFine).",
                "The mod is incompatible with the Minecraft / loader version or with another mod patching the same code (often optimizers: Sodium/Embeddium/Rubidium, OptiFine).",
            )
            .step(
                format!("Онови мод{c_uk} до версії саме для своєї версії гри та завантажувача — або тимчасово вимкни його."),
                format!("Update the mod{c_en} to the build for your exact game and loader version — or temporarily disable it."),
            )
            .step(
                "Не тримай разом OptiFine і Sodium/Embeddium/Rubidium — вони конфліктують.",
                "Don't keep OptiFine together with Sodium/Embeddium/Rubidium — they conflict.",
            )
            .step(
                "Для збірки проєкту натисни «Полагодити» — зайві й змінені моди буде прибрано; якщо не допоможе — надішли звіт адміністратору.",
                "For a project modpack press \"Repair\" — extra and modified mods are removed; if that doesn't help, send the report to the admin.",
            )
            .culprit(culprit)
            .excerpt(hay.around(at, 1, 10))
            .repair()
            .done(),
    )
}

fn detect_config(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "com.electronwill.nightconfig.core.io.parsingexception",
        "nightconfig.core.io.parsingexception",
        "failed loading config file",
        "failed to load config file",
        "configloadingexception",
        "com.google.gson.jsonsyntaxexception",
        "malformedjsonexception",
        "com.google.gson.stream.malformedjsonexception",
        "toml parsing",
        "error parsing config",
        "failed to parse config",
    ])?;
    let block = hay.around(at, 1, 4);
    let culprit = config_file(block);
    let modid = word_after(block, "for modid ").map(str::to_string);
    let (c_uk, c_en) = culprit_label(&culprit);
    let file = culprit.clone().unwrap_or_else(|| "config/…".to_string());
    Some(
        diag("config", Severity::Critical)
            .title("Пошкоджений файл налаштувань мода", "Damaged mod config file")
            .summary(
                format!("Конфіг{c_uk} має помилку формату (TOML/JSON) — мод не може його прочитати."),
                format!("The config{c_en} has a format error (TOML/JSON) — the mod can't read it."),
            )
            .cause(
                "Файл обрізаний (гру закрили під час запису), відредагований з помилкою або залишився від іншої версії мода.",
                "The file is truncated (the game was closed while writing), edited with a mistake, or left over from another mod version.",
            )
            .step(
                format!("Відкрий папку збірки й видали (або перейменуй у .bak) файл {file} — мод створить новий із типовими значеннями."),
                format!("Open the modpack folder and delete (or rename to .bak) {file} — the mod will create a fresh default one."),
            )
            .step(
                "Для збірки проєкту після цього натисни «Полагодити» — лаунчер поверне версію файлу від адміністратора.",
                "For a project modpack press \"Repair\" afterwards — the launcher restores the admin's version of the file.",
            )
            .culprit(culprit.or(modid))
            .excerpt(block)
            .repair()
            .done(),
    )
}

fn detect_options(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "failed to load options",
        "exception loading options",
        "failed to parse option",
        "error loading options",
        "couldn't load options",
        "optionsof.txt",
    ])?;
    let line = hay.line_at(at).to_ascii_lowercase();
    // optionsof.txt згадується й у звичайних рядках OptiFine — лише разом з помилкою.
    if line.contains("optionsof.txt") && !(line.contains("error") || line.contains("exception") || line.contains("failed")) {
        return None;
    }
    let file = if line.contains("optionsof.txt") { "optionsof.txt" } else { "options.txt" };
    Some(
        diag("options", Severity::Error)
            .title("Пошкоджені налаштування гри", "Damaged game settings")
            .summary(
                format!("Файл {file} пошкоджений — гра не може прочитати налаштування."),
                format!("The {file} file is damaged — the game can't read its settings."),
            )
            .cause(
                "Файл обрізаний (гру закрили під час збереження) або в ньому значення з іншої версії гри.",
                "The file is truncated (the game was closed while saving) or contains values from another game version.",
            )
            .step(
                format!("Відкрий папку збірки й видали {file} (або перейменуй у {file}.bak)."),
                format!("Open the modpack folder and delete {file} (or rename it to {file}.bak)."),
            )
            .step(
                "Запусти гру — лаунчер заново застосує пресет графіки й мову.",
                "Start the game — the launcher re-applies the graphics preset and language.",
            )
            .culprit(Some(file.to_string()))
            .excerpt(hay.around(at, 1, 3))
            .done(),
    )
}

fn detect_shaders(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "failed to compile shader",
        "shader compilation failed",
        "could not compile shader",
        "shadercompileexception",
        "error compiling fragment shader",
        "error compiling vertex shader",
        "[shaders] error",
        "failed to load shader pack",
        "shaderpack failed",
        "iris failed to load",
    ])?;
    let pack = ["using shaderpack:", "shader pack:", "loading shaderpack:", "shaderpack:", "shaders: loaded"]
        .iter()
        .find_map(|label| {
            let i = hay.lower.find(label)?;
            let line = hay.line_at(i + label.len());
            let value = line[line.to_ascii_lowercase().find(label)? + label.len()..].trim();
            (!value.is_empty() && value.len() <= 120).then(|| value.to_string())
        });
    let (c_uk, c_en) = culprit_label(&pack);
    Some(
        diag("shaders", Severity::Warning)
            .title("Помилка шейдерів", "Shader error")
            .summary(
                format!("Шейдер-пак{c_uk} не скомпілювався під твою відеокарту чи версію Iris / OptiFine."),
                format!("The shader pack{c_en} failed to compile for your GPU or Iris / OptiFine version."),
            )
            .cause(
                "Шейдер-пак несумісний з версією Iris/OptiFine, драйвером відеокарти або іншим графічним модом.",
                "The shader pack is incompatible with the Iris/OptiFine version, the GPU driver or another graphics mod.",
            )
            .step(
                "Вимкни шейдери: у грі — Налаштування → Відео → Шейдери → «Вимк.» (або прибери пак із папки shaderpacks/).",
                "Turn shaders off: in game — Options → Video → Shader Packs → \"Off\" (or remove the pack from shaderpacks/).",
            )
            .step(
                "Візьми версію шейдер-пака для свого Iris / OptiFine і онови драйвер відеокарти.",
                "Get the shader pack build for your Iris / OptiFine and update the GPU driver.",
            )
            .culprit(pack)
            .excerpt(hay.around(at, 2, 6))
            .action(Action::Drivers)
            .done(),
    )
}

fn detect_graphics(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "pixel format not accelerated",
        "glfw error 65542",
        "glfw error 65543",
        "does not appear to support opengl",
        "couldn't set pixel format",
        "no opengl context",
        "wgl: the driver does not appear to support opengl",
    ])?;
    Some(
        diag("gpu_opengl", Severity::Critical)
            .title("Відеокарта не запустила OpenGL", "The GPU couldn't start OpenGL")
            .summary(
                "Драйвер відеокарти не надав гру потрібну версію OpenGL.",
                "The graphics driver didn't provide the OpenGL version the game needs.",
            )
            .cause(
                "Не встановлено драйвер виробника (працює «Базовий відеоадаптер Microsoft»), драйвер застарів або гра запускається на вбудованій відеокарті без підтримки.",
                "The vendor driver isn't installed (\"Microsoft Basic Display Adapter\" is used), it's outdated, or the game runs on an integrated GPU without support.",
            )
            .step(
                "Встанови свіжий драйвер з сайту NVIDIA, AMD або Intel (не через Windows Update).",
                "Install the latest driver from the NVIDIA, AMD or Intel website (not via Windows Update).",
            )
            .step(
                "На ноутбуці: Параметри Windows → Дисплей → Графіка → для javaw.exe обери «Висока продуктивність».",
                "On a laptop: Windows Settings → Display → Graphics → set javaw.exe to \"High performance\".",
            )
            .excerpt(hay.around(at, 1, 3))
            .action(Action::Drivers)
            .done(),
    )
}

fn detect_wrong_side(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&["for invalid dist", "attempted to load class", "environment type server", "invalid dist dedicated_server"])?;
    if !hay.has("invalid dist") && !hay.has("environment type") {
        return None;
    }
    let culprit = jar_near(hay, at).or_else(|| {
        word_after(hay.line_at(at), "attempted to load class ").map(|c| c.replace('/', "."))
    });
    let (c_uk, c_en) = culprit_label(&culprit);
    Some(
        diag("wrong_side", Severity::Critical)
            .title("Мод не для цієї сторони гри", "Mod for the wrong side")
            .summary(
                format!("Мод{c_uk} намагається завантажити код, який існує лише на сервері (або лише на клієнті)."),
                format!("The mod{c_en} tries to load code that exists only on the server (or only on the client)."),
            )
            .cause(
                "У клієнтську збірку потрапив серверний мод (або навпаки), чи мод має помилку розділення клієнт/сервер.",
                "A server-only mod got into the client modpack (or vice versa), or the mod has a client/server separation bug.",
            )
            .step(
                format!("Прибери{c_uk} з папки mods/ або встанови клієнтську версію мода."),
                format!("Remove{c_en} from mods/ or install the client build of the mod."),
            )
            .step(
                "Для збірки проєкту натисни «Полагодити» й повідом адміністратора.",
                "For a project modpack press \"Repair\" and tell the admin.",
            )
            .culprit(culprit)
            .excerpt(hay.around(at, 1, 6))
            .repair()
            .done(),
    )
}

fn detect_mod_loading(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "modloadingexception",
        "mod loading has failed",
        "failed to create mod instance",
        "loadingfailedexception",
        "-- mod ",
        "caught exception from ",
        "error during pre-loading phase",
        "mod loading error has occurred",
    ])?;
    let window = hay.around(at, 0, 14);
    let culprit = word_after(window, "-- mod ")
        .or_else(|| word_after(window, "modid: "))
        .or_else(|| word_after(window, "mod id: "))
        .map(str::to_string)
        .or_else(|| {
            // Fabric: Caught exception from Mod Name (modid)
            let line = hay.line_at(at);
            let open = line.rfind('(')?;
            let close = line[open..].find(')')? + open;
            let id = line[open + 1..close].trim();
            (!id.is_empty() && id.len() <= 64 && !id.contains(' ')).then(|| id.to_string())
        })
        .or_else(|| {
            let lower = window.to_ascii_lowercase();
            let i = lower.find("mod file:")?;
            jar_in(&window[i..])
        })
        .or_else(|| jar_near(hay, at));
    let (c_uk, c_en) = culprit_label(&culprit);
    Some(
        diag("mod_loading", Severity::Critical)
            .title("Помилка завантаження мода", "Mod loading error")
            .summary(
                format!("Під час завантаження модів стався збій у моді{c_uk}."),
                format!("A failure happened while loading the mod{c_en}."),
            )
            .cause(
                "Мод несумісний з версією гри, завантажувача чи іншими модами, або має власну помилку.",
                "The mod is incompatible with the game, loader or other mods, or has its own bug.",
            )
            .step(
                "Для збірки проєкту натисни «Полагодити» — лаунчер поверне точний набір модів зі збірки.",
                "For a project modpack press \"Repair\" — the launcher restores the exact mod set.",
            )
            .step(
                format!("Для власної збірки вимкни{c_uk} у вкладці модів або онови його до сумісної версії."),
                format!("For a custom modpack disable{c_en} on the mods tab or update it to a compatible version."),
            )
            .step(
                "Якщо не допомагає — скопіюй звіт і надішли адміністратору або автору мода.",
                "If it doesn't help, copy the report and send it to the admin or the mod author.",
            )
            .culprit(culprit)
            .excerpt(window)
            .repair()
            .done(),
    )
}

fn detect_linkage(hay: &Hay) -> Option<Diagnosis> {
    let at = hay.find_any(&[
        "java.lang.noclassdeffounderror",
        "java.lang.nosuchmethoderror",
        "java.lang.nosuchfielderror",
        "java.lang.abstractmethoderror",
        "java.lang.classnotfoundexception",
        "java.lang.incompatibleclasschangeerror",
    ])?;
    let line = hay.line_at(at);
    let symbol = line
        .split_once(':')
        .map(|(_, rest)| rest.trim().split_whitespace().next().unwrap_or("").replace('/', "."))
        .filter(|s| !s.is_empty() && s.len() <= 160);
    let jar = jar_near(hay, at);
    let culprit = jar.clone().or(symbol.clone());
    let (c_uk, c_en) = culprit_label(&culprit);
    let (s_uk, s_en) = match &symbol {
        Some(s) => (format!(" (не знайдено: {s})"), format!(" (not found: {s})")),
        None => (String::new(), String::new()),
    };
    Some(
        diag("mod_api_mismatch", Severity::Critical)
            .title("Несумісні версії модів", "Incompatible mod versions")
            .summary(
                format!("Мод{c_uk} звертається до коду, якого немає в інших модах чи грі{s_uk}."),
                format!("The mod{c_en} calls code that doesn't exist in other mods or the game{s_en}."),
            )
            .cause(
                "Мод зібрано під іншу версію бібліотеки, завантажувача або Minecraft (NoClassDefFoundError / NoSuchMethodError / AbstractMethodError).",
                "The mod was built against another version of a library, the loader or Minecraft (NoClassDefFoundError / NoSuchMethodError / AbstractMethodError).",
            )
            .step(
                "Для збірки проєкту натисни «Полагодити» — версії модів буде вирівняно зі збіркою.",
                "For a project modpack press \"Repair\" — mod versions are aligned with the modpack.",
            )
            .step(
                format!("Для власної збірки онови{c_uk} і бібліотеки, від яких він залежить (Architectury, Cloth Config, GeckoLib, Fabric API…), до версій для своєї гри."),
                format!("For a custom modpack update{c_en} and the libraries it depends on (Architectury, Cloth Config, GeckoLib, Fabric API…) to builds for your game version."),
            )
            .culprit(culprit)
            .excerpt(hay.around(at, 1, 8))
            .repair()
            .done(),
    )
}

fn detect_server(hay: &Hay) -> Option<Diagnosis> {
    if let Some(at) = hay.find_any(&[
        "invalid session",
        "invalidsession",
        "failed to verify username",
        "not authenticated with minecraft",
        "disconnect.loginfailedinfo",
        "unverified_username",
    ]) {
        return Some(
            diag("auth_online_mode", Severity::Warning)
                .title("Сервер вимагає ліцензійний вхід", "The server requires a licensed login")
                .summary(
                    "Сервер відхилив вхід: «Invalid session».",
                    "The server rejected the login: \"Invalid session\".",
                )
                .cause(
                    "На сервері (або хостингу) увімкнено online-mode=true — він перевіряє акаунт через Mojang/Microsoft. Лаунчер працює в офлайн-режимі (нік без ліцензії), тож такий сервер його не пускає.",
                    "The server (or host) has online-mode=true — it verifies accounts through Mojang/Microsoft. The launcher works in offline mode (nickname without a license), so such a server refuses it.",
                )
                .step(
                    "Адміністратору сервера: у server.properties постав online-mode=false (а для захисту ніків — плагін авторизації на кшталт AuthMe), перезапусти сервер.",
                    "For the server admin: set online-mode=false in server.properties (and use an auth plugin such as AuthMe to protect nicknames), then restart the server.",
                )
                .step(
                    "За Velocity/BungeeCord online-mode налаштовується на проксі, а не на бекенд-сервері.",
                    "Behind Velocity/BungeeCord online-mode is configured on the proxy, not on the backend server.",
                )
                .excerpt(hay.around(at, 1, 2))
                .done(),
        );
    }
    if let Some(at) = hay.find_any(&[
        "mismatched mod channel list",
        "mismatched mod channel",
        "fml.modmismatch",
        "mod rejections",
        "incompatible fml modded server",
        "this server has mods that require",
        "server is running a different version",
        "connection closed - mismatched",
        "multiplayer.disconnect.incompatible",
    ]) {
        let culprit = jar_near(hay, at);
        return Some(
            diag("server_mod_mismatch", Severity::Warning)
                .title("Моди не збігаються з сервером", "Mods don't match the server")
                .summary(
                    "Сервер відхилив підключення: набір або версії модів на клієнті й сервері різні (Mismatched mod channel list).",
                    "The server refused the connection: the client and server have different mods or versions (Mismatched mod channel list).",
                )
                .cause(
                    "Збірку на сервері вже оновили, а в тебе стара версія — або ти додав/прибрав моди, що потрібні обом сторонам.",
                    "The server's modpack was updated but you have the old version — or you added/removed mods required on both sides.",
                )
                .step(
                    "Натисни «Полагодити» (або «ОНОВИТИ», якщо є) — лаунчер приведе збірку до актуальної версії проєкту.",
                    "Press \"Repair\" (or \"UPDATE\" if shown) — the launcher brings the modpack to the project's current version.",
                )
                .step(
                    "Власні моди, додані поверх збірки, вимкни перед входом на сервер.",
                    "Disable your own mods added on top of the modpack before joining the server.",
                )
                .culprit(culprit)
                .excerpt(hay.around(at, 1, 6))
                .repair()
                .done(),
        );
    }
    if let Some(at) = hay.find_any(&[
        "connection refused",
        "connecttimeoutexception",
        "connection timed out",
        "annotatedconnectexception",
        "unknownhostexception",
        "disconnect.timeout",
        "couldn't connect to server",
    ]) {
        return Some(
            diag("server_unreachable", Severity::Warning)
                .title("Сервер не відповідає", "The server isn't responding")
                .summary(
                    "Гра не змогла підключитися до сервера (Connection refused / Timed out).",
                    "The game couldn't connect to the server (Connection refused / Timed out).",
                )
                .cause(
                    "Сервер вимкнено чи перезапускається, адресу або порт указано з помилкою, або підключення блокує брандмауер / VPN.",
                    "The server is off or restarting, the address or port is wrong, or a firewall / VPN blocks the connection.",
                )
                .step(
                    "Перевір статус сервера на картці збірки й адресу (host:port).",
                    "Check the server status on the modpack card and the address (host:port).",
                )
                .step(
                    "Вимкни VPN/проксі й дозволь Java (javaw.exe) у брандмауері Windows.",
                    "Turn off VPN/proxy and allow Java (javaw.exe) in Windows Firewall.",
                )
                .excerpt(hay.around(at, 1, 2))
                .action(Action::Retry)
                .done(),
        );
    }
    None
}

fn detect_exit_code(ctx: &CrashContext, hay: &Hay) -> Option<Diagnosis> {
    match ctx.exit_code? {
        // 0xC0000005 / 0xC0000409 без hs_err — найчастіше драйвер або оверлей.
        -1073741819 | -1073740791 => Some(
            diag("native_crash", Severity::Critical)
                .title("Аварійне завершення (нативний збій)", "Native crash")
                .summary(
                    format!("Процес гри завершився з системною помилкою (код {}).", ctx.exit_code.unwrap_or(0)),
                    format!("The game process ended with a system error (code {}).", ctx.exit_code.unwrap_or(0)),
                )
                .cause(
                    "Найчастіше — драйвер відеокарти, оверлей (Discord, RivaTuner) або антивірус, що втручається в процес.",
                    "Most often a graphics driver, an overlay (Discord, RivaTuner) or an antivirus interfering with the process.",
                )
                .step(
                    "Онови драйвер відеокарти й вимкни оверлеї.",
                    "Update the graphics driver and turn off overlays.",
                )
                .step(
                    "Натисни «Полагодити», щоб перевірити файли гри.",
                    "Press \"Repair\" to verify the game files.",
                )
                .excerpt(&tail_lines(hay.text, 30))
                .repair()
                .done(),
        ),
        _ => None,
    }
}

fn generic_crash(ctx: &CrashContext, hay: &Hay) -> Diagnosis {
    let at = hay.find_any(&["exception in thread", "caused by:", "description:", "error:"]);
    let culprit = at.and_then(|at| jar_near(hay, at));
    let code = ctx
        .exit_code
        .map(|c| (format!(" (код виходу {c})"), format!(" (exit code {c})")))
        .unwrap_or_default();
    diag("unknown_crash", Severity::Error)
        .title("Гра завершилась із помилкою", "The game closed with an error")
        .summary(
            format!("Точну причину автоматично визначити не вдалося{}.", code.0),
            format!("The exact cause couldn't be detected automatically{}.", code.1),
        )
        .cause(
            "Найчастіше — пошкоджені або несумісні файли збірки.",
            "Most often — damaged or incompatible modpack files.",
        )
        .step(
            "Натисни «Полагодити» — це виправляє більшість проблем.",
            "Press \"Repair\" — it fixes most problems.",
        )
        .step(
            "Якщо не допомогло — скопіюй повний звіт і надішли адміністратору.",
            "If it doesn't help, copy the full report and send it to the admin.",
        )
        .culprit(culprit)
        .excerpt(&match at {
            Some(at) => hay.around(at, 2, 12).to_string(),
            None => tail_lines(hay.text, 40),
        })
        .repair()
        .done()
}

// ───────────────────────────── помилки лаунчера ─────────────────────────────

/// Помилка лаунчера (встановлення, синхронізація, дзеркала, файли) → діагноз.
pub fn analyze_error(message: &str) -> Diagnosis {
    let hay = Hay::new(message);
    let url_file = file_from_url(message);
    let raw = excerpt(message);
    let with_raw = |d: Builder| d.excerpt(&raw).done();

    if hay.find_any(&["(os error 112)", "(os error 39)", "error_disk_full", "not enough space", "no space left", "недостатньо місця"]).is_some() {
        return with_raw(
            diag("disk_full", Severity::Critical)
                .title("Закінчилося місце на диску", "The disk is full")
                .summary("Файл не вдалося записати: на диску немає вільного місця.", "A file couldn't be written: the disk has no free space.")
                .cause("Збірка, Java і ресурси гри займають кілька гігабайт, а вільного місця не вистачило.", "The modpack, Java and game assets take several gigabytes, and free space ran out.")
                .step("Звільни щонайменше 5–10 ГБ (Кошик, Завантаження, %TEMP%, старі збірки в Налаштуваннях → «Встановлені збірки»).", "Free at least 5–10 GB (Recycle Bin, Downloads, %TEMP%, old modpacks in Settings → \"Installed modpacks\").")
                .step("Або перенеси дані лаунчера на інший диск: Налаштування → «Папка даних».", "Or move the launcher data to another drive: Settings → \"Data folder\".")
                .step("Потім натисни «Спробувати ще».", "Then press \"Try again\".")
                .culprit(url_file.clone())
                .action(Action::DataFolder),
        );
    }
    if hay.find_any(&["(os error 206)", "filename or extension is too long", "path too long", "file name too long"]).is_some() {
        return with_raw(
            diag("path_too_long", Severity::Critical)
                .title("Задовгий шлях до файлу", "File path is too long")
                .summary("Windows не може створити файл: повний шлях довший за 260 символів.", "Windows can't create the file: the full path is longer than 260 characters.")
                .cause("Папка даних лаунчера лежить глибоко (наприклад, у OneDrive з довгим ім'ям користувача), а файли модів мають довгі назви.", "The launcher data folder is nested deeply (e.g. in OneDrive with a long user name), and mod files have long names.")
                .step("Перенеси дані лаунчера в коротку папку, наприклад C:\\Terrapolis: Налаштування → «Папка даних».", "Move the launcher data to a short folder such as C:\\Terrapolis: Settings → \"Data folder\".")
                .step("Або увімкни довгі шляхи Windows: реєстр HKLM\\SYSTEM\\CurrentControlSet\\Control\\FileSystem → LongPathsEnabled = 1, потім перезавантаж ПК.", "Or enable Windows long paths: registry HKLM\\SYSTEM\\CurrentControlSet\\Control\\FileSystem → LongPathsEnabled = 1, then restart the PC.")
                .culprit(url_file.clone())
                .action(Action::DataFolder),
        );
    }
    if hay.find_any(&["(os error 32)", "being used by another process", "sharing violation", "процес не може отримати доступ"]).is_some() {
        return with_raw(
            diag("file_locked", Severity::Error)
                .title("Файл зайнятий іншою програмою", "The file is in use by another program")
                .summary("Лаунчер не може змінити файл: його тримає відкритим інший процес.", "The launcher can't change a file: another process keeps it open.")
                .cause("Запущена гра (javaw.exe), відкрита папка збірки у Провіднику, архіватор або антивірус, що саме сканує файл.", "The game (javaw.exe) is running, the modpack folder is open in Explorer, an archiver, or an antivirus is scanning the file.")
                .step("Закрий Minecraft (перевір у Диспетчері завдань, що немає javaw.exe) і вікна Провідника з папкою збірки.", "Close Minecraft (check Task Manager for javaw.exe) and Explorer windows showing the modpack folder.")
                .step("Зачекай хвилину, поки антивірус завершить перевірку, і натисни «Спробувати ще».", "Wait a minute for the antivirus scan to finish and press \"Try again\".")
                .culprit(url_file.clone())
                .action(Action::Retry),
        );
    }
    if hay.find_any(&["(os error 225)", "contains a virus", "potentially unwanted software", "(os error 4551)", "application control policy", "(os error 1260)", "blocked by group policy", "smart app control"]).is_some() {
        return with_raw(
            diag("antivirus_block", Severity::Critical)
                .title("Файл заблоковано захистом Windows", "Windows security blocked the file")
                .summary("Windows Defender або Smart App Control заблокував файл гри чи лаунчера.", "Windows Defender or Smart App Control blocked a game or launcher file.")
                .cause("Захист Windows вважає непідписаний .jar / .exe підозрілим (хибне спрацювання) і не дає його записати чи запустити.", "Windows security treats an unsigned .jar / .exe as suspicious (a false positive) and won't let it be written or run.")
                .step("Безпека Windows → Захист від вірусів і загроз → Журнал захисту: віднови файл і дозволь його.", "Windows Security → Virus & threat protection → Protection history: restore and allow the file.")
                .step("Додай папку даних лаунчера у винятки: Параметри захисту → Винятки → Додати папку.", "Add the launcher data folder to exclusions: Protection settings → Exclusions → Add a folder.")
                .step("Smart App Control не має винятків — якщо він блокує запуск, його можна вимкнути в «Керування програмами та браузером».", "Smart App Control has no exclusions — if it blocks launching, it can be turned off in \"App & browser control\".")
                .culprit(url_file.clone())
                .action(Action::Retry),
        );
    }
    if hay.find_any(&["(os error 5)", "access is denied", "permission denied", "відмовлено в доступі", "(os error 19)", "read-only file system", "write-protected"]).is_some() {
        return with_raw(
            diag("access_denied", Severity::Critical)
                .title("Немає доступу до файлу", "Access to the file is denied")
                .summary("Лаунчеру заборонено записати чи змінити файл (Access is denied, os error 5).", "The launcher isn't allowed to write or change a file (Access is denied, os error 5).")
                .cause("Файл тримає відкритим гра чи Провідник, його заблокував антивірус (Defender / Smart App Control) або папка захищена від запису (Program Files, «Контрольований доступ до папок»).", "The game or Explorer holds the file open, an antivirus (Defender / Smart App Control) blocked it, or the folder is write-protected (Program Files, \"Controlled folder access\").")
                .step("Закрий гру (javaw.exe) і вікна Провідника з папкою збірки, потім «Спробувати ще».", "Close the game (javaw.exe) and Explorer windows with the modpack folder, then \"Try again\".")
                .step("Перевір «Безпека Windows → Захист від програм-вимагачів → Контрольований доступ до папок» і додай лаунчер у дозволені.", "Check \"Windows Security → Ransomware protection → Controlled folder access\" and allow the launcher.")
                .step("Або обери іншу папку даних у Налаштуваннях (не в Program Files).", "Or choose another data folder in Settings (not in Program Files).")
                .culprit(url_file.clone())
                .action(Action::DataFolder),
        );
    }
    let java_start = hay.find_any(&["не вдалося запустити java", "failed to start java"]).is_some();
    if java_start || (hay.has("java") && hay.find_any(&["(os error 193)", "(os error 216)", "not a valid win32 application"]).is_some()) {
        return with_raw(
            diag("java_broken", Severity::Critical)
                .title("Java не запускається", "Java won't start")
                .summary("Файл Java відсутній або пошкоджений — гру неможливо запустити.", "The Java executable is missing or damaged — the game can't start.")
                .cause("Антивірус видалив/заблокував java.exe, завантаження Java обірвалося або папку runtime пошкоджено.", "An antivirus removed/blocked java.exe, the Java download was interrupted or the runtime folder is damaged.")
                .step("Натисни «Полагодити» — лаунчер перевірить і заново завантажить Java для цієї збірки.", "Press \"Repair\" — the launcher verifies and re-downloads Java for this modpack.")
                .step("Якщо Java зникає знову — додай папку даних лаунчера у винятки антивірусу.", "If Java disappears again, add the launcher data folder to your antivirus exclusions.")
                .repair(),
        );
    }
    if hay.find_any(&["sha-256 mismatch", "контрольна сума", "checksum", "hash mismatch", "sha1 mismatch"]).is_some() {
        return with_raw(
            diag("checksum", Severity::Error)
                .title("Файл завантажився пошкодженим", "A file was downloaded damaged")
                .summary("Контрольна сума SHA-256 завантаженого файлу не збіглася з маніфестом на жодному дзеркалі.", "The SHA-256 checksum of the downloaded file didn't match the manifest on any mirror.")
                .cause("Обрив завантаження, проксі/антивірус змінює трафік, або дзеркало ще віддає стару версію файлу одразу після оновлення збірки.", "An interrupted download, a proxy/antivirus altering traffic, or a mirror still serving the old file right after the modpack update.")
                .step("Натисни «Полагодити» або «Спробувати ще» — лаунчер завантажить файл заново з іншого дзеркала.", "Press \"Repair\" or \"Try again\" — the launcher re-downloads the file from another mirror.")
                .step("Якщо повторюється з тим самим файлом — збірку саме оновлюють: зачекай кілька хвилин і натисни ↻.", "If it keeps failing on the same file, the modpack is being updated: wait a few minutes and press ↻.")
                .culprit(url_file.clone())
                .repair(),
        );
    }
    let api = hay.has("api.github.com") || hay.has("github api") || hay.has("rate limit") || hay.has("rate limiting");
    if hay.find_any(&["http 429", "429 too many", "rate limit", "rate limiting", "обмежив кількість запитів"]).is_some() || (api && hay.has("http 403")) {
        return with_raw(
            diag("rate_limit", Severity::Warning)
                .title("Ліміт запитів GitHub", "GitHub rate limit")
                .summary("GitHub тимчасово обмежив кількість запитів (HTTP 403/429).", "GitHub temporarily limited the number of requests (HTTP 403/429).")
                .cause("Без входу api.github.com дозволяє 60 запитів на годину з однієї IP-адреси (у спільній мережі ліміт ділиться). Це стосується лише перевірки оновлень лаунчера й каталогу проєктів — файли збірок ідуть через дзеркала (raw / jsDelivr) без цього ліміту.", "Without sign-in api.github.com allows 60 requests per hour per IP address (shared on a common network). It only affects launcher update checks and the project catalog — modpack files go through mirrors (raw / jsDelivr) without this limit.")
                .step("Грати й оновлювати збірки можна далі — кнопка «ОНОВИТИ» від цього не залежить.", "You can keep playing and updating modpacks — the \"UPDATE\" button doesn't depend on it.")
                .step("Перевірку оновлень лаунчера повтори за 10–60 хвилин (або зміни мережу / вимкни VPN).", "Retry the launcher update check in 10–60 minutes (or switch network / turn off VPN).")
                .action(Action::Retry),
        );
    }
    if hay.find_any(&["http 451", "451 unavailable"]).is_some() {
        return with_raw(
            diag("blocked", Severity::Error)
                .title("Джерело заблоковано", "The source is blocked")
                .summary("Провайдер або мережа блокує джерело файлів (HTTP 451), а дзеркала теж недоступні.", "Your ISP or network blocks the file source (HTTP 451), and the mirrors are unreachable too.")
                .cause("Блокування на рівні провайдера чи корпоративної мережі.", "Blocking by the ISP or a corporate network.")
                .step("Спробуй пізніше, через інше підключення (мобільний інтернет) або імпортуй збірку з .zip.", "Try later, via another connection (mobile internet), or import the modpack from a .zip.")
                .culprit(url_file.clone())
                .action(Action::Retry),
        );
    }
    let missing = hay.find_any(&["http 404", "404 not found", "http 410"]).is_some();
    if missing || (hay.has("not found:") && url_file.is_some()) {
        let (c_uk, c_en) = culprit_label(&url_file);
        return with_raw(
            diag("not_found", Severity::Error)
                .title("Файл не знайдено на сервері", "File not found on the server")
                .summary(format!("Файлу{c_uk} немає ні в джерелі, ні на дзеркалах (HTTP 404)."), format!("The file{c_en} is missing from the source and all mirrors (HTTP 404)."))
                .cause("Посилання в manifest.json зламане або файл ще не завантажено в реліз — збірку, ймовірно, саме оновлюють.", "The link in manifest.json is broken or the file hasn't been uploaded to the release yet — the modpack is probably being updated.")
                .step("Зачекай кілька хвилин і натисни ↻ (Синхронізувати), потім «Спробувати ще».", "Wait a few minutes, press ↻ (Sync), then \"Try again\".")
                .step(format!("Якщо не минає — напиши адміністратору проєкту, що бракує файлу{c_uk}."), format!("If it persists, tell the project admin that the file{c_en} is missing."))
                .culprit(url_file.clone())
                .action(Action::Retry),
        );
    }
    if hay.find_any(&["certificate", "handshake", "unknownissuer", "tls error", "ssl error", "rustls"]).is_some() {
        return with_raw(
            diag("tls", Severity::Error)
                .title("Помилка захищеного з'єднання", "Secure connection error")
                .summary("Не вдалося встановити HTTPS-з'єднання (TLS/SSL handshake).", "Couldn't establish an HTTPS connection (TLS/SSL handshake).")
                .cause("Неправильні дата й час на ПК, антивірус перевіряє HTTPS-трафік (підміняє сертифікат) або мережа перехоплює з'єднання.", "Wrong date and time on the PC, an antivirus inspecting HTTPS traffic (replacing the certificate) or a network intercepting the connection.")
                .step("Перевір дату, час і часовий пояс (Параметри → Час і мова → «Встановлювати час автоматично»).", "Check the date, time and time zone (Settings → Time & language → \"Set time automatically\").")
                .step("Вимкни в антивірусі «Перевірку HTTPS / зашифрованих з'єднань» або додай лаунчер у винятки.", "Turn off \"HTTPS / encrypted connection scanning\" in the antivirus or add the launcher to exclusions.")
                .action(Action::Retry),
        );
    }
    if hay.find_any(&["dns error", "failed to lookup", "no such host", "(os error 11001)", "(os error 11004)", "name or service not known", "getaddrinfo"]).is_some() {
        return with_raw(
            diag("dns", Severity::Error)
                .title("Не вдалося знайти сервер (DNS)", "Couldn't resolve the server (DNS)")
                .summary("Адресу сервера не вдалося перетворити на IP (помилка DNS).", "The server address couldn't be resolved to an IP (DNS error).")
                .cause("Немає інтернету, DNS провайдера не працює або домен заблоковано.", "No internet, the ISP's DNS isn't working, or the domain is blocked.")
                .step("Перевір інтернет і спробуй ще раз.", "Check the internet connection and try again.")
                .step("Зміни DNS на 1.1.1.1 / 8.8.8.8 (Параметри мережі → DNS) або вимкни VPN.", "Switch DNS to 1.1.1.1 / 8.8.8.8 (Network settings → DNS) or turn off VPN.")
                .action(Action::Retry),
        );
    }
    if hay.find_any(&["error decoding response body", "connection reset", "unexpected eof", "connection closed before message completed", "end of file before message length", "incompletemessage", "(os error 10054)", "broken pipe"]).is_some() {
        return with_raw(
            diag("download_interrupted", Severity::Error)
                .title("Завантаження обірвалося", "The download was interrupted")
                .summary("З'єднання розірвалося посеред завантаження файлу.", "The connection dropped in the middle of a file download.")
                .cause("Нестабільний інтернет (Wi-Fi, мобільний), VPN або сервер обірвав довге завантаження.", "Unstable internet (Wi-Fi, mobile), a VPN, or the server cut off a long download.")
                .step("Натисни «Спробувати ще» — лаунчер продовжить з іншого дзеркала, вже завантажені файли не качатимуться повторно.", "Press \"Try again\" — the launcher continues from another mirror; files already downloaded won't be fetched again.")
                .step("Якщо обривається постійно — під'єднайся кабелем або вимкни VPN.", "If it keeps dropping, use a cable connection or turn off VPN.")
                .culprit(url_file.clone())
                .action(Action::Retry),
        );
    }
    if hay.find_any(&["timed out", "timeout", "(os error 10060)"]).is_some() {
        return with_raw(
            diag("timeout", Severity::Error)
                .title("Сервер відповідає надто довго", "The server takes too long to respond")
                .summary("Джерело файлів не відповіло вчасно, і всі дзеркала теж.", "The file source didn't respond in time, nor did the mirrors.")
                .cause("Повільне або перевантажене з'єднання, VPN чи тимчасові проблеми CDN.", "A slow or congested connection, a VPN, or temporary CDN issues.")
                .step("Спробуй ще раз за хвилину.", "Try again in a minute.")
                .action(Action::Retry),
        );
    }
    if hay.find_any(&["error sending request", "all mirrors unreachable", "connection refused", "connect error", "network is unreachable", "(os error 10061)", "(os error 10051)", "(os error 10065)", "немає з'єднання"]).is_some() {
        return with_raw(
            diag("offline", Severity::Error)
                .title("Немає з'єднання", "No connection")
                .summary("Жодне джерело файлів (GitHub, jsDelivr, прямі дзеркала) не відповіло.", "No file source (GitHub, jsDelivr, direct mirrors) responded.")
                .cause("Немає інтернету, або брандмауер/провайдер блокує з'єднання.", "No internet, or a firewall/ISP blocks the connection.")
                .step("Перевір підключення до інтернету.", "Check your internet connection.")
                .step("Дозволь лаунчер у брандмауері Windows і вимкни VPN, потім «Спробувати ще».", "Allow the launcher in Windows Firewall and turn off VPN, then \"Try again\".")
                .action(Action::Retry),
        );
    }
    if hay.find_any(&["server error", "http 500", "http 502", "http 503", "http 504", "500 internal", "502 bad", "503 service", "504 gateway"]).is_some() {
        return with_raw(
            diag("server_error", Severity::Warning)
                .title("Сервер файлів тимчасово недоступний", "The file server is temporarily unavailable")
                .summary("Джерело відповіло помилкою сервера (5xx).", "The source answered with a server error (5xx).")
                .cause("Тимчасовий збій GitHub / CDN.", "A temporary GitHub / CDN outage.")
                .step("Спробуй трохи пізніше — лаунчер автоматично перебере інші дзеркала.", "Try again a bit later — the launcher automatically tries other mirrors.")
                .action(Action::Retry),
        );
    }
    // Не впізнали — показуємо саме повідомлення (воно вже людською мовою з бекенда).
    let text = message.trim().to_string();
    Diagnosis {
        category: "generic".to_string(),
        title: tx("Щось пішло не так", "Something went wrong"),
        summary: tx(text.clone(), text),
        culprit_mod_or_file: url_file,
        raw_excerpt: String::new(),
        severity: Severity::Error,
        ..Diagnosis::default()
    }
}

// ───────────────────────────── файли крашу ─────────────────────────────

/// Найновіший файл у папці, змінений не раніше `since`, за фільтром імені.
fn newest(dir: &Path, since: SystemTime, matches: impl Fn(&str) -> bool) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| matches(&entry.file_name().to_string_lossy()))
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            (modified >= since).then(|| (modified, entry.path()))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

/// Звіт про краш (`crash-reports/crash-*.txt`) цього запуску.
pub fn crash_report_since(game_dir: &Path, since: SystemTime) -> Option<PathBuf> {
    newest(&game_dir.join("crash-reports"), since, |name| name.ends_with(".txt"))
}

/// Нативний краш JVM (`hs_err_pid*.log` у робочій папці гри).
pub fn hs_err_since(game_dir: &Path, since: SystemTime) -> Option<PathBuf> {
    newest(game_dir, since, |name| name.starts_with("hs_err_pid") && name.ends_with(".log"))
}

/// Збирає з диска все для [`analyze_crash`]: лог процесу, `logs/latest.log`, звіт про краш і hs_err.
pub fn gather(game_dir: &Path, game_log: &Path, since: SystemTime) -> CrashContext {
    let report = crash_report_since(game_dir, since);
    let hs_err = hs_err_since(game_dir, since);
    CrashContext {
        game_log: crate::instance::tail_text(game_log, 256 * 1024),
        latest_log: crate::instance::tail_text(&game_dir.join("logs").join("latest.log"), 192 * 1024),
        crash_report_name: report
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string()),
        crash_report: report
            .map(|p| crate::instance::tail_text(&p, 96 * 1024))
            .unwrap_or_default(),
        hs_err: hs_err
            .map(|p| crate::instance::tail_text(&p, 64 * 1024))
            .unwrap_or_default(),
        ..CrashContext::default()
    }
}

/// Звіт для буфера обміну: діагноз мовою інтерфейсу + технічний фрагмент.
pub fn report_text(d: &Diagnosis, en: bool) -> String {
    let mut out = String::new();
    let (what, cause, culprit, steps, severity) = if en {
        ("What happened", "Probable cause", "Problem mod / file", "How to fix", "Severity")
    } else {
        ("Що сталося", "Ймовірна причина", "Проблемний мод / файл", "Як виправити", "Серйозність")
    };
    out.push_str(&format!("=== {} [{}] ===\n", d.title.get(en), d.category));
    out.push_str(&format!("{severity}: {:?}\n", d.severity));
    out.push_str(&format!("{what}: {}\n", d.summary.get(en)));
    if !d.probable_cause.get(en).is_empty() {
        out.push_str(&format!("{cause}: {}\n", d.probable_cause.get(en)));
    }
    if let Some(c) = &d.culprit_mod_or_file {
        out.push_str(&format!("{culprit}: {c}\n"));
    }
    if let Some(ram) = d.suggested_ram_mb {
        out.push_str(&format!("RAM → {ram} MB\n"));
    }
    if !d.fix_steps.is_empty() {
        out.push_str(&format!("{steps}:\n"));
        for (i, step) in d.fix_steps.iter().enumerate() {
            out.push_str(&format!("  {}. {}\n", i + 1, step.get(en)));
        }
    }
    if !d.raw_excerpt.is_empty() {
        out.push_str("--- log excerpt ---\n");
        out.push_str(&d.raw_excerpt);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crash(text: &str) -> Diagnosis {
        analyze_crash(&CrashContext {
            crash_report: text.to_string(),
            exit_code: Some(1),
            ram_mb: 4096,
            total_ram_mb: 16384,
            ..CrashContext::default()
        })
    }

    #[test]
    fn out_of_memory_recommends_more_ram() {
        let d = crash("---- Minecraft Crash Report ----\njava.lang.OutOfMemoryError: Java heap space\n\tat java.util.Arrays.copyOf");
        assert_eq!(d.category, "memory_low");
        assert_eq!(d.action, Action::Ram);
        assert_eq!(d.suggested_ram_mb, Some(6144));
        assert!(d.summary.uk.contains("Java heap space"));
        assert!(d.fix_steps[0].en.contains("6 GB"));

        let meta = crash("java.lang.OutOfMemoryError: Metaspace");
        assert!(meta.summary.en.contains("Metaspace"));

        // Без тексту — лише код виходу 0xCFFFFFFF.
        let code = analyze_crash(&CrashContext {
            exit_code: Some(-805306369),
            ram_mb: 3072,
            total_ram_mb: 8192,
            ..CrashContext::default()
        });
        assert_eq!(code.category, "memory_low");
        assert_eq!(code.suggested_ram_mb, Some(5120));
        assert!(code.summary.en.contains("0xCFFFFFFF"));

        // Забагато: Java не стартувала.
        let high = analyze_crash(&CrashContext {
            game_log: "Error occurred during initialization of VM\nCould not reserve enough space for 12582912KB object heap".into(),
            exit_code: Some(1),
            ram_mb: 12288,
            total_ram_mb: 16384,
            ..CrashContext::default()
        });
        assert_eq!(high.category, "memory_too_high");
        assert_eq!(high.suggested_ram_mb, Some(9728));
    }

    #[test]
    fn unsupported_class_version_names_java_and_class() {
        let d = crash(
            "Exception in thread \"main\" java.lang.UnsupportedClassVersionError: net/fabricmc/loader/impl/launch/knot/KnotClient has been compiled by a more recent version of the Java Runtime (class file version 65.0), this version of the Java Runtime only recognizes class file versions up to 52.0",
        );
        assert_eq!(d.category, "java_version");
        assert!(d.can_repair);
        assert!(d.summary.en.contains("Java 21 is required, but Java 8 is running"));
        assert_eq!(d.culprit_mod_or_file.as_deref(), Some("net.fabricmc.loader.impl.launch.knot.KnotClient"));
    }

    #[test]
    fn mixin_error_extracts_the_mod() {
        let d = crash(
            "org.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: An unexpected critical error was encountered\nCaused by: org.spongepowered.asm.mixin.throwables.MixinApplyError: Mixin [embeddium.mixins.json:features.render.MixinChunkRenderer] from phase [DEFAULT] in config [embeddium.mixins.json] FAILED during APPLY",
        );
        assert_eq!(d.category, "mixin");
        assert_eq!(d.culprit_mod_or_file.as_deref(), Some("embeddium"));
        assert!(d.summary.uk.contains("embeddium.mixins.json"));

        let fabric = crash("Mixin apply for mod create failed create.mixins.json:accessor.EntityAccessor from mod create -> net.minecraft.class_1297: org.spongepowered.asm.mixin.transformer.throwables.InvalidMixinException");
        assert_eq!(fabric.culprit_mod_or_file.as_deref(), Some("create"));

        assert_eq!(mod_from_mixin_config("mixins.iris.json").as_deref(), Some("iris"));
        assert_eq!(mod_from_mixin_config("create-common.mixins.json").as_deref(), Some("create"));
    }

    #[test]
    fn corrupt_jar_names_the_file() {
        let d = crash(
            "[main/ERROR] [ne.mi.fm.lo.mo.ModFileParser/LOADING]: Failed to read mod file C:\\Terrapolis\\instances\\faz\\mods\\Better Animals-1.2.jar\njava.util.zip.ZipException: zip END header not found",
        );
        assert_eq!(d.category, "corrupt_jar");
        assert!(d.can_repair);
        assert_eq!(d.culprit_mod_or_file.as_deref(), Some("Better Animals-1.2.jar"));

        let cen = crash("java.util.zip.ZipException: invalid CEN header (bad entry name)\n\tat java.util.zip.ZipFile$Source.initCEN\n\tat cpw.mods.jarhandling.impl.Jar.<init> ~[securejarhandler-2.1.10.jar:?] mods/geckolib-forge-1.20.1-4.2.jar");
        assert_eq!(cen.culprit_mod_or_file.as_deref(), Some("geckolib-forge-1.20.1-4.2.jar"));
    }

    #[test]
    fn missing_dependencies_and_duplicates() {
        let forge = crash("Missing or unsupported mandatory dependencies:\n\tMod ID: 'geckolib', Requested by: 'fnafmod', Expected range: '[4.2,)', Actual version: '[MISSING]'");
        assert_eq!(forge.category, "missing_dependency");
        assert_eq!(forge.culprit_mod_or_file.as_deref(), Some("fnafmod → geckolib"));

        let fabric = crash("net.fabricmc.loader.impl.FormattedException: Mod resolution encountered an incompatible mod set!\nA potential solution has been determined:\n - Mod 'Sodium Extra' (sodium-extra) 0.5.1 requires any version of sodium, which is missing!");
        assert_eq!(fabric.culprit_mod_or_file.as_deref(), Some("Sodium Extra → sodium"));

        let legacy = crash("net.minecraftforge.fml.common.MissingModsException: Mod examplemod (Example Mod) requires [jei@[4.0,)]");
        assert_eq!(legacy.culprit_mod_or_file.as_deref(), Some("examplemod → jei"));

        let dup = crash("net.minecraftforge.fml.common.DuplicateModsFoundException\nFound a duplicate mod jei at [mods/jei-1.jar, mods/jei-2.jar]");
        assert_eq!(dup.category, "duplicate_mods");
        assert_eq!(dup.culprit_mod_or_file.as_deref(), Some("jei"));
    }

    #[test]
    fn gpu_driver_from_hs_err() {
        let d = analyze_crash(&CrashContext {
            hs_err: "# A fatal error has been detected by the Java Runtime Environment:\n#\n#  EXCEPTION_ACCESS_VIOLATION (0xc0000005) at pc=0x00007ffb, pid=1234\n# Problematic frame:\n# C  [ig9icd64.dll+0x1c2f3]".into(),
            exit_code: Some(1),
            ..CrashContext::default()
        });
        assert_eq!(d.category, "gpu_driver");
        assert_eq!(d.culprit_mod_or_file.as_deref(), Some("ig9icd64.dll"));
        assert_eq!(d.action, Action::Drivers);
        assert!(d.summary.en.contains("Intel"));
    }

    #[test]
    fn config_options_shaders_and_server() {
        let cfg = crash("com.electronwill.nightconfig.core.io.ParsingException: Not enough data available\nFailed loading config file fnafmod-common.toml of type COMMON for modid fnafmod");
        assert_eq!(cfg.category, "config");
        assert_eq!(cfg.culprit_mod_or_file.as_deref(), Some("fnafmod-common.toml"));

        let options = crash("[Render thread/ERROR]: Failed to load options\njava.lang.NumberFormatException: For input string");
        assert_eq!(options.category, "options");

        let shaders = crash("[Iris] Using shaderpack: BSL_v8.2.09.zip\n[Render thread/ERROR]: Failed to compile shader program composite");
        assert_eq!(shaders.category, "shaders");
        assert_eq!(shaders.culprit_mod_or_file.as_deref(), Some("BSL_v8.2.09.zip"));

        let session = crash("[Render thread/INFO]: Disconnecting: Failed to login: Invalid session (Try restarting your game)");
        assert_eq!(session.category, "auth_online_mode");
        assert!(session.probable_cause.en.contains("online-mode=true"));

        let channels = crash("Connection closed - mismatched mod channel list");
        assert_eq!(channels.category, "server_mod_mismatch");
        assert!(channels.can_repair);
    }

    #[test]
    fn linkage_errors_point_at_the_jar() {
        let d = crash("java.lang.NoSuchMethodError: 'void net.minecraft.world.level.Level.foo()'\n\tat com.example.Bar.tick(Bar.java:12) ~[examplemod-1.0.jar%23123!/:?]");
        assert_eq!(d.category, "mod_api_mismatch");
        assert_eq!(d.culprit_mod_or_file.as_deref(), Some("examplemod-1.0.jar"));
    }

    #[test]
    fn launcher_io_errors() {
        let denied = analyze_error("Access is denied. (os error 5)");
        assert_eq!(denied.category, "access_denied");
        assert_eq!(denied.action, Action::DataFolder);
        let locked = analyze_error("The process cannot access the file because it is being used by another process. (os error 32)");
        assert_eq!(locked.category, "file_locked");
        assert_eq!(analyze_error("There is not enough space on the disk. (os error 112)").category, "disk_full");
        assert_eq!(analyze_error("The filename or extension is too long. (os error 206)").category, "path_too_long");
        assert_eq!(analyze_error("Operation did not complete successfully because the file contains a virus (os error 225)").category, "antivirus_block");
    }

    #[test]
    fn launcher_network_errors() {
        let limit = analyze_error("HTTP 429 Too Many Requests (GitHub API rate limit): https://api.github.com/repos/o/r/releases/latest");
        assert_eq!(limit.category, "rate_limit");
        assert_eq!(limit.severity, Severity::Warning);
        assert!(limit.fix_steps[0].en.contains("UPDATE"));
        assert_eq!(analyze_error("HTTP 403 Forbidden: https://api.github.com/x rate limit").category, "rate_limit");

        let sha = analyze_error("не вдалося завантажити https://raw.githubusercontent.com/o/r/main/mods/Better%20Mod.jar: контрольна сума не збігається (SHA-256 mismatch): https://cdn.jsdelivr.net/gh/o/r@main/mods/Better%20Mod.jar");
        assert_eq!(sha.category, "checksum");
        assert!(sha.can_repair);
        assert_eq!(sha.culprit_mod_or_file.as_deref(), Some("Better Mod.jar"));

        let missing = analyze_error("HTTP 404 Not Found: https://raw.githubusercontent.com/o/r/main/instances/a/pack/mods/x.jar");
        assert_eq!(missing.category, "not_found");
        assert_eq!(missing.culprit_mod_or_file.as_deref(), Some("x.jar"));

        assert_eq!(analyze_error("error sending request: dns error: failed to lookup address information").category, "dns");
        assert_eq!(analyze_error("invalid peer certificate: UnknownIssuer").category, "tls");
        assert_eq!(analyze_error("error decoding response body: connection reset").category, "download_interrupted");
        assert_eq!(analyze_error("error sending request (all mirrors unreachable): https://x").category, "offline");

        // Звичайні повідомлення без мережевих чи файлових ознак не «діагностуються».
        assert_eq!(analyze_error("Profile not found: steve").category, "generic");
        assert_eq!(analyze_error("Збірку 5 разів перевірено").category, "generic");
        let plain = analyze_error("Спершу вкажи нікнейм");
        assert_eq!(plain.category, "generic");
        assert_eq!(plain.summary.uk, "Спершу вкажи нікнейм");
    }

    #[test]
    fn report_text_is_localized() {
        let d = crash("java.lang.OutOfMemoryError: Java heap space");
        let uk = report_text(&d, false);
        assert!(uk.contains("Що сталося") && uk.contains("Як виправити") && uk.contains("1."));
        assert!(report_text(&d, true).contains("How to fix"));
    }

    #[test]
    fn finds_files_written_by_this_run() {
        let dir = std::env::temp_dir().join(format!("terrapolis-diag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crash-reports")).unwrap();
        let since = SystemTime::now() - std::time::Duration::from_secs(5);
        std::fs::write(dir.join("crash-reports").join("crash-2026-12-04_client.txt"), "java.lang.OutOfMemoryError: Java heap space").unwrap();
        std::fs::write(dir.join("hs_err_pid42.log"), "EXCEPTION_ACCESS_VIOLATION nvoglv64.dll").unwrap();
        let log = dir.join("game_output.log");
        std::fs::write(&log, "boot").unwrap();
        let ctx = gather(&dir, &log, since);
        assert_eq!(ctx.crash_report_name.as_deref(), Some("crash-2026-12-04_client.txt"));
        assert!(ctx.hs_err.contains("nvoglv64.dll"));
        // hs_err (драйвер) важливіший за наслідок у звіті.
        let d = analyze_crash(&CrashContext { exit_code: Some(1), ..ctx });
        assert_eq!(d.category, "gpu_driver");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
