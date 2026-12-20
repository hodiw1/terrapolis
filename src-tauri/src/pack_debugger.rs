//! Pre-launch дебагер цілісності збірки проєкту.
//!
//! Працює лише для збірок прив'язаного проєкту (є manifest.json проєкту); власні збірки
//! гравця не чіпає. Звіряє `instances/<id>/mods/` і `resourcepacks/` з маніфестом:
//! * відсутні моди — докачує (з дзеркалами);
//! * пошкоджені (SHA-256 не збігається) — завантажує заново поверх битого файлу;
//! * зайві файли — `.jar` / `.jar.disabled` у mods/ і `.zip` / `.zip.disabled` / папки в
//!   resourcepacks/, яких немає в маніфесті:
//!   - залишки старої версії збірки (їх колись записав сам лаунчер) прибираються завжди;
//!   - додані гравцем — лише за його рішенням: «Виправити» переносить їх у карантин
//!     `.launcher/removed-mods/` (звідки їх можна повернути), а «Я знаю, що роблю»
//!     (`allow_extra_mods` у state.json збірки) залишає їх на місці при кожному запуску.
//!
//!   Мовчки файли гравця не видаляються: перед запуском лаунчер спершу питає (див. [`gate`]).
//!
//! SHA-256 кешується за (розмір, час зміни), тож повторна перевірка перед кожним запуском
//! займає частку секунди.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use futures_util::{stream, StreamExt};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::error::Result;
use crate::events::{status, step, Progress};
use crate::i18n::{is_en, tr};
use crate::instance;
use crate::manifest::{is_mod_path, safe_relative, Manifest, ManifestFile};
use crate::paths::Paths;
use crate::t;
use crate::util::{download_file, sha256_file, Checksum};

/// Куди переносяться зайві моди (відносно папки збірки); ресурс-паки — у `resourcepacks/` всередині.
pub const QUARANTINE: &str = ".launcher/removed-mods";
const CACHE_FILE: &str = "hash-cache.json";

#[derive(Serialize, Clone, Debug, Default)]
pub struct DebugReport {
    /// Скільки модів перелічено в маніфесті.
    pub checked: usize,
    /// Скільки з них на місці й з правильним SHA-256.
    pub ok: usize,
    pub missing: Vec<String>,
    pub corrupt: Vec<String>,
    /// Зайве, яке дебагер прибирав (або не зміг прибрати).
    pub extra: Vec<String>,
    /// Відсутні моди, які вдалося докачати.
    pub downloaded: Vec<String>,
    /// Пошкоджені моди, замінені свіжою копією.
    pub replaced: Vec<String>,
    /// Зайві моди й ресурс-паки, прибрані з mods/ та resourcepacks/ (у карантин).
    pub removed: Vec<String>,
    /// Власні моди й ресурс-паки гравця, залишені на місці («Я знаю, що роблю»).
    pub kept: Vec<String>,
    /// Моди збірки, які гравець вимкнув (`.jar.disabled`) — їх не докачуємо.
    pub disabled: Vec<String>,
    /// Що виправити не вдалося (немає мережі, файл зайнятий тощо).
    pub failed: Vec<String>,
    /// Перевірка без мережі: лише звіт і карантин, без завантажень.
    pub offline: bool,
    pub quarantine: String,
    pub pack_version: String,
    /// Готовий підсумок для панелі прогресу («видалено 2 зайві файли, докачано 1 відсутній мод»).
    pub summary: String,
}

impl DebugReport {
    /// Дебагеру не довелося нічого виправляти (залишені за дозволом гравця файли — не проблема).
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty() && self.corrupt.is_empty() && self.extra.is_empty()
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct CachedHash {
    size: u64,
    modified: u64,
    sha256: String,
}

type HashCache = HashMap<String, CachedHash>;

#[derive(Clone, Copy, PartialEq)]
enum Health {
    Ok,
    Missing,
    Corrupt,
}

fn plural(n: usize, uk: [&str; 3], en: [&str; 2]) -> String {
    if is_en() {
        return format!("{n} {}", if n == 1 { en[0] } else { en[1] });
    }
    let (m10, m100) = (n % 10, n % 100);
    let form = if m10 == 1 && m100 != 11 {
        0
    } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
        1
    } else {
        2
    };
    format!("{n} {}", uk[form])
}

fn display_name(path: &str) -> String {
    path.strip_prefix("mods/").unwrap_or(path).to_string()
}

fn modified_micros(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

fn cache_path(paths: &Paths, id: &str) -> PathBuf {
    paths.instance_meta(id).join(CACHE_FILE)
}

async fn load_cache(paths: &Paths, id: &str) -> HashCache {
    match tokio::fs::read_to_string(cache_path(paths, id)).await {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => HashCache::new(),
    }
}

async fn save_cache(paths: &Paths, id: &str, cache: &HashCache) {
    let path = cache_path(paths, id);
    if let Some(parent) = path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if let Ok(text) = serde_json::to_string(cache) {
        let _ = tokio::fs::write(path, text).await;
    }
}

fn is_mod_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".jar") || name.ends_with(".jar.disabled")
}

fn is_pack_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".zip") || name.ends_with(".zip.disabled")
}

/// Усі .jar і .jar.disabled у mods/ (з підпапками) → (відносний шлях через "/", повний шлях).
fn scan_jars(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut stack = vec![root.join("mods")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                // Службові папки завантажувачів (.connector, memory_repo) — не моди гравця.
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if !name.starts_with('.') && name != "memory_repo" {
                    stack.push(path);
                }
                continue;
            }
            if !kind.is_file() || !is_mod_file(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            let relative = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("/");
            out.push((relative, path));
        }
    }
    out.sort();
    out
}

/// Верхній рівень resourcepacks/: `.zip`, `.zip.disabled` і папки-паки → (відносний шлях, повний).
fn scan_packs(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root.join("resourcepacks")) else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().to_string();
        let candidate = if kind.is_dir() {
            !name.starts_with('.')
        } else {
            kind.is_file() && is_pack_file(&name)
        };
        if candidate {
            out.push((format!("resourcepacks/{name}"), entry.path()));
        }
    }
    out.sort();
    out
}

/// Файли поза маніфестом проєкту, знайдені в mods/ та resourcepacks/.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct ExtrasScan {
    /// Моди гравця (`mods/…jar`, `mods/…jar.disabled`) — відносні шляхи.
    pub extra_mods: Vec<String>,
    /// Ресурс-паки гравця (`resourcepacks/…zip`, `.zip.disabled`, папки).
    pub extra_resourcepacks: Vec<String>,
    /// Залишки старої версії збірки, які колись записав сам лаунчер: прибираються завжди.
    #[serde(skip)]
    pub stale: Vec<String>,
}

impl ExtrasScan {
    /// Є власні файли гравця (а не лише залишки старої версії збірки).
    pub fn has_user_extras(&self) -> bool {
        !self.extra_mods.is_empty() || !self.extra_resourcepacks.is_empty()
    }

    fn user_extras(&self) -> impl Iterator<Item = &String> {
        self.extra_mods.iter().chain(self.extra_resourcepacks.iter())
    }

    /// Усе, що прибере «Відновити стандартну збірку»: (моди, ресурс-паки).
    pub fn everything(&self) -> (Vec<String>, Vec<String>) {
        let mut mods = self.extra_mods.clone();
        let mut packs = self.extra_resourcepacks.clone();
        for path in &self.stale {
            if path.starts_with("resourcepacks/") {
                packs.push(path.clone());
            } else {
                mods.push(path.clone());
            }
        }
        mods.sort_by_key(|p| p.to_lowercase());
        packs.sort_by_key(|p| p.to_lowercase());
        (mods, packs)
    }
}

/// Шлях (файл або папка) збігається з файлом маніфесту чи містить його.
fn covers(set: &HashSet<String>, relative: &str) -> bool {
    let key = relative.to_lowercase();
    let prefix = format!("{key}/");
    set.contains(&key) || set.iter().any(|path| path.starts_with(&prefix))
}

/// Звіряє mods/ та resourcepacks/ збірки з маніфестом. `owned` — файли, які лаунчер сам записав
/// на диск (`state.files` до синхронізації): зайве з цього списку — залишок старої версії збірки.
pub fn scan_extras(root: &Path, manifest: &Manifest, owned: &HashMap<String, String>) -> ExtrasScan {
    let mut scan = ExtrasScan::default();
    // Horizon (Rust) не завантажує .jar-модів — у mods/ і resourcepacks/ нічого не звіряємо.
    if crate::horizon::is_horizon(&manifest.loader.kind) {
        return scan;
    }
    let listed: HashSet<String> = manifest.files.iter().map(|f| f.path.to_lowercase()).collect();
    let owned: HashSet<String> = owned.keys().map(|p| p.to_lowercase()).collect();
    for (relative, _) in scan_jars(root) {
        let key = relative.to_lowercase();
        if listed.contains(&key) {
            continue;
        }
        if owned.contains(&key) {
            scan.stale.push(relative);
        } else {
            scan.extra_mods.push(relative);
        }
    }
    for (relative, _) in scan_packs(root) {
        if covers(&listed, &relative) {
            continue;
        }
        if covers(&owned, &relative) {
            scan.stale.push(relative);
        } else {
            scan.extra_resourcepacks.push(relative);
        }
    }
    scan
}

/// Рішення гравця у вікні «Знайдено сторонні файли».
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ExtrasChoice {
    /// «Я знаю, що роблю»: дозволити й запам'ятати для цієї збірки.
    Allow,
    /// «Виправити (прибрати зайве)»: повернути збірку до еталонного стану.
    Fix,
}

impl ExtrasChoice {
    pub fn parse(value: Option<&str>) -> Option<Self> {
        match value.map(str::trim) {
            Some("allow") => Some(Self::Allow),
            Some("fix") => Some(Self::Fix),
            _ => None,
        }
    }
}

/// Що робити із зайвими файлами гравця.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ExtrasPolicy {
    /// Перенести в карантин (еталонна збірка).
    Remove,
    /// Залишити на місці (дозволена модифікація).
    Keep,
}

/// Результат pre-launch перевірки зайвого.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Gate {
    Proceed(ExtrasPolicy),
    /// Зупинити запуск до старту JVM і спитати гравця.
    Ask,
}

/// `allowed` — збережений `allow_extra_mods` збірки; `choice` — відповідь гравця у вікні (якщо є).
pub fn gate(allowed: bool, choice: Option<ExtrasChoice>, scan: &ExtrasScan) -> Gate {
    if allowed {
        return Gate::Proceed(ExtrasPolicy::Keep);
    }
    match choice {
        Some(ExtrasChoice::Allow) => Gate::Proceed(ExtrasPolicy::Keep),
        Some(ExtrasChoice::Fix) => Gate::Proceed(ExtrasPolicy::Remove),
        None if scan.has_user_extras() => Gate::Ask,
        // Власних файлів немає: прибираються хіба що залишки старої версії збірки.
        None => Gate::Proceed(ExtrasPolicy::Remove),
    }
}

/// Підсумок застосування політики до зайвого.
#[derive(Default, Debug)]
pub struct ExtrasOutcome {
    pub removed: Vec<String>,
    pub kept: Vec<String>,
    pub failed: Vec<String>,
}

/// Залишки старої версії — завжди в карантин; файли гравця — за політикою.
pub fn apply_extras(root: &Path, meta_dir: &Path, scan: &ExtrasScan, policy: ExtrasPolicy) -> ExtrasOutcome {
    let mut out = ExtrasOutcome::default();
    let mut doomed: Vec<&String> = scan.stale.iter().collect();
    match policy {
        ExtrasPolicy::Remove => doomed.extend(scan.user_extras()),
        ExtrasPolicy::Keep => out.kept.extend(scan.user_extras().map(|p| display_name(p))),
    }
    for relative in doomed {
        let name = display_name(relative);
        let moved = safe_relative(relative)
            .map(|r| quarantine(meta_dir, relative, &root.join(r)).is_ok())
            .unwrap_or(false);
        if moved {
            out.removed.push(name);
        } else {
            out.failed.push(name);
        }
    }
    out
}

fn disabled_twin(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".disabled");
    PathBuf::from(name)
}

/// Мод маніфесту вимкнено гравцем: на диску лише `<шлях>.disabled`, а самого .jar немає.
pub fn is_disabled_by_player(path: &Path) -> bool {
    !path.exists() && disabled_twin(path).is_file()
}

/// Моди маніфесту, які гравець вимкнув (шляхи в нижньому регістрі).
pub fn disabled_by_player(root: &Path, manifest: &Manifest) -> HashSet<String> {
    manifest
        .files
        .iter()
        .filter(|f| is_mod_path(&f.path))
        .filter(|f| safe_relative(&f.path).map(|r| is_disabled_by_player(&root.join(r))).unwrap_or(false))
        .map(|f| f.path.to_lowercase())
        .collect()
}

/// Стан одного мода з маніфесту; SHA-256 береться з кешу, якщо файл не змінювався.
fn check_file(path: &Path, file: &ManifestFile, cache: &Mutex<HashCache>) -> Health {
    let Ok(meta) = std::fs::metadata(path) else {
        return Health::Missing;
    };
    if !meta.is_file() {
        return Health::Missing;
    }
    let size = meta.len();
    if file.size > 0 && size != file.size {
        return Health::Corrupt;
    }
    let modified = modified_micros(&meta);
    let key = file.path.to_lowercase();
    let cached = cache.lock().ok().and_then(|c| c.get(&key).cloned());
    let sha = match cached {
        Some(entry) if entry.size == size && entry.modified == modified && modified != 0 => entry.sha256,
        _ => match sha256_file(path) {
            Ok(hash) => {
                if let Ok(mut c) = cache.lock() {
                    c.insert(
                        key,
                        CachedHash {
                            size,
                            modified,
                            sha256: hash.clone(),
                        },
                    );
                }
                hash
            }
            Err(_) => return Health::Corrupt,
        },
    };
    if sha.eq_ignore_ascii_case(&file.sha256) {
        Health::Ok
    } else {
        Health::Corrupt
    }
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Переносить зайвий мод / ресурс-пак у карантин (якщо не вийшло — видаляє).
/// Ресурс-паки лягають окремо: `.launcher/removed-mods/resourcepacks/`.
fn quarantine(meta_dir: &Path, relative: &str, path: &Path) -> std::io::Result<()> {
    let base = meta_dir.join("removed-mods");
    let (target_dir, name) = match relative.strip_prefix("resourcepacks/") {
        Some(rest) => (base.join("resourcepacks"), rest.replace('/', "_")),
        None => (base, relative.trim_start_matches("mods/").replace('/', "_")),
    };
    std::fs::create_dir_all(&target_dir)?;
    let target = target_dir.join(name);
    if target.exists() {
        let _ = remove_any(&target);
    }
    match std::fs::rename(path, &target) {
        Ok(()) => Ok(()),
        Err(_) => remove_any(path),
    }
}

fn summary(report: &DebugReport) -> String {
    let lead = tr("Дебагер збірки", "Pack debugger");
    let kept = (!report.kept.is_empty()).then(|| {
        t!(
            "залишено {} гравця",
            "kept {} of yours",
            plural(
                report.kept.len(),
                ["власний файл", "власні файли", "власних файлів"],
                ["custom file", "custom files"]
            )
        )
    });
    if report.is_clean() && report.disabled.is_empty() {
        let base = t!(
            "{}: перевірено {} — проблем не знайдено",
            "{}: checked {} — no problems found",
            lead,
            plural(report.checked, ["мод", "моди", "модів"], ["mod", "mods"])
        );
        return match kept {
            Some(kept) => format!("{base}; {kept}"),
            None => base,
        };
    }
    let mut parts: Vec<String> = Vec::new();
    if !report.removed.is_empty() {
        parts.push(t!(
            "видалено {}",
            "removed {}",
            plural(
                report.removed.len(),
                ["зайвий файл", "зайві файли", "зайвих файлів"],
                ["extra file", "extra files"]
            )
        ));
    }
    if !report.downloaded.is_empty() {
        parts.push(t!(
            "докачано {}",
            "downloaded {}",
            plural(
                report.downloaded.len(),
                ["відсутній мод", "відсутні моди", "відсутніх модів"],
                ["missing mod", "missing mods"]
            )
        ));
    }
    if !report.replaced.is_empty() {
        parts.push(t!(
            "замінено {}",
            "replaced {}",
            plural(
                report.replaced.len(),
                ["пошкоджений мод", "пошкоджені моди", "пошкоджених модів"],
                ["damaged mod", "damaged mods"]
            )
        ));
    }
    if !report.disabled.is_empty() {
        parts.push(t!(
            "пропущено {} (вимкнено гравцем)",
            "skipped {} (disabled by you)",
            plural(report.disabled.len(), ["мод", "моди", "модів"], ["mod", "mods"])
        ));
    }
    if !report.failed.is_empty() {
        let what = plural(report.failed.len(), ["файл", "файли", "файлів"], ["file", "files"]);
        parts.push(if report.offline {
            t!(
                "не виправлено {} (немає мережі)",
                "{} not fixed (offline)",
                what
            )
        } else {
            t!("не вдалося виправити {}", "couldn't fix {}", what)
        });
    }
    parts.extend(kept);
    format!("{lead}: {}", parts.join(", "))
}

/// Параметри pre-launch перевірки.
pub struct RunOptions<'a> {
    /// Без мережі: лише звіт і карантин, без завантажень.
    pub offline: bool,
    /// Що робити з власними модами й ресурс-паками гравця.
    pub policy: ExtrasPolicy,
    /// Файли, які лаунчер записав сам (`state.files` до синхронізації) — щоб відрізнити
    /// залишки старої версії збірки від доданого гравцем.
    pub owned: &'a HashMap<String, String>,
}

/// Перевіряє й виправляє mods/ та resourcepacks/ збірки за маніфестом. `offline` — без
/// завантажень (відсутні/пошкоджені лише потрапляють у звіт). Зайве прибирається за
/// `options.policy`; з `ExtrasPolicy::Keep` моди збірки, які гравець вимкнув, не докачуються.
pub async fn run(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    id: &str,
    manifest: &Manifest,
    options: RunOptions<'_>,
) -> Result<DebugReport> {
    let RunOptions { offline, policy, owned } = options;
    // Horizon (Rust) не завантажує .jar-модів і не має Java-залежностей — звіряти в mods/ нічого.
    if crate::horizon::is_horizon(&manifest.loader.kind) {
        return Ok(DebugReport {
            offline,
            quarantine: QUARANTINE.to_string(),
            pack_version: manifest.version.clone(),
            ..DebugReport::default()
        });
    }
    step(app, "debug");
    status(
        app,
        tr(
            "Дебагер збірки: звіряю mods/ і resourcepacks/ з manifest.json…",
            "Pack debugger: comparing mods/ and resourcepacks/ with manifest.json…",
        ),
    );
    let root = paths.instance_dir(id);
    let meta_dir = paths.instance_meta(id);
    tokio::fs::create_dir_all(root.join("mods")).await?;

    let mut expected: Vec<(ManifestFile, PathBuf)> = Vec::new();
    for file in manifest.files.iter().filter(|f| is_mod_path(&f.path)) {
        if let Ok(relative) = safe_relative(&file.path) {
            expected.push((file.clone(), root.join(relative)));
        }
    }

    let mut report = DebugReport {
        checked: expected.len(),
        offline,
        quarantine: QUARANTINE.to_string(),
        pack_version: manifest.version.clone(),
        ..DebugReport::default()
    };

    // 1. Зайві моди й ресурс-паки; моди збірки, які гравець вимкнув (лише в дозволеному режимі).
    let (scan_root, scan_manifest, scan_owned) = (root.clone(), manifest.clone(), owned.clone());
    let keep_disabled = policy == ExtrasPolicy::Keep;
    let (scan, disabled) = tokio::task::spawn_blocking(move || {
        let disabled = if keep_disabled {
            disabled_by_player(&scan_root, &scan_manifest)
        } else {
            HashSet::new()
        };
        (scan_extras(&scan_root, &scan_manifest, &scan_owned), disabled)
    })
    .await?;

    // 2. Наявність і SHA-256 модів з маніфесту.
    let cache = Arc::new(Mutex::new(load_cache(paths, id).await));
    let progress = Arc::new(Progress::new(app, "debug", expected.len() as u64));
    let checked: Vec<(ManifestFile, PathBuf, Health)> = stream::iter(expected)
        .map(|(file, path)| {
            let cache = cache.clone();
            let progress = progress.clone();
            async move {
                progress.set_file(&display_name(&file.path));
                let probe_path = path.clone();
                let probe_file = file.clone();
                let health =
                    tokio::task::spawn_blocking(move || check_file(&probe_path, &probe_file, &cache))
                        .await
                        .unwrap_or(Health::Corrupt);
                progress.add(1);
                (file, path, health)
            }
        })
        .buffer_unordered(4)
        .collect()
        .await;
    progress.finish();

    // 3. Зайве: залишки старої версії — у карантин; файли гравця — за рішенням гравця.
    let (apply_root, apply_meta) = (root.clone(), meta_dir.clone());
    let outcome =
        tokio::task::spawn_blocking(move || apply_extras(&apply_root, &apply_meta, &scan, policy)).await?;
    report.extra.extend(outcome.removed.iter().chain(outcome.failed.iter()).cloned());
    report.removed = outcome.removed;
    report.kept = outcome.kept;
    report.failed.extend(outcome.failed);

    // 4. Відсутні й пошкоджені — завантажити (вимкнені гравцем — пропустити).
    let mut todo: Vec<(ManifestFile, PathBuf, Health)> = Vec::new();
    for (file, path, health) in checked {
        match health {
            Health::Ok => report.ok += 1,
            Health::Missing if disabled.contains(&file.path.to_lowercase()) => {
                report.disabled.push(display_name(&file.path));
            }
            Health::Missing => {
                report.missing.push(display_name(&file.path));
                todo.push((file, path, health));
            }
            Health::Corrupt => {
                report.corrupt.push(display_name(&file.path));
                todo.push((file, path, health));
            }
        }
    }

    let mut fixed: Vec<(String, String)> = Vec::new();
    if !todo.is_empty() {
        if offline {
            report
                .failed
                .extend(todo.iter().map(|(file, _, _)| display_name(&file.path)));
        } else {
            status(
                app,
                &t!(
                    "Дебагер збірки: докачування {}…",
                    "Pack debugger: downloading {}…",
                    plural(todo.len(), ["мода", "модів", "модів"], ["mod", "mods"])
                ),
            );
            let total: u64 = todo.iter().map(|(file, _, _)| file.size).sum();
            let bytes = Arc::new(Progress::new(app, "debug-download", total.max(1)));
            let results: Vec<(ManifestFile, Health, Result<()>)> = stream::iter(todo)
                .map(|(file, path, health)| {
                    let client = client.clone();
                    let bytes = bytes.clone();
                    async move {
                        bytes.set_file(&display_name(&file.path));
                        let reporter = bytes.clone();
                        // Пишемо поверх битого файлу лише після успішної перевірки SHA-256.
                        let result = download_file(
                            &client,
                            &file.url,
                            &path,
                            &Checksum::Sha256(file.sha256.clone()),
                            &move |n| reporter.add(n),
                        )
                        .await;
                        (file, health, result)
                    }
                })
                .buffer_unordered(4)
                .collect()
                .await;
            bytes.finish();
            for (file, health, result) in results {
                let name = display_name(&file.path);
                match result {
                    Ok(()) => {
                        fixed.push((file.path.clone(), file.sha256.to_lowercase()));
                        if health == Health::Missing {
                            report.downloaded.push(name);
                        } else {
                            report.replaced.push(name);
                        }
                    }
                    Err(_) => report.failed.push(name),
                }
            }
        }
    }

    // 5. Кеш хешів і стан збірки.
    let mut cache = cache.lock().map(|c| c.clone()).unwrap_or_default();
    cache.retain(|key, _| key.starts_with("mods/"));
    for (path, sha) in &fixed {
        if let Ok(relative) = safe_relative(path) {
            if let Ok(meta) = std::fs::metadata(root.join(relative)) {
                cache.insert(
                    path.to_lowercase(),
                    CachedHash {
                        size: meta.len(),
                        modified: modified_micros(&meta),
                        sha256: sha.clone(),
                    },
                );
            }
        }
    }
    save_cache(paths, id, &cache).await;
    if !fixed.is_empty() {
        let mut state = instance::load_state(paths, id).await;
        for (path, sha) in fixed {
            state.files.insert(path, sha);
        }
        instance::save_state(paths, id, &state).await?;
    }

    for list in [
        &mut report.missing,
        &mut report.corrupt,
        &mut report.extra,
        &mut report.downloaded,
        &mut report.replaced,
        &mut report.removed,
        &mut report.kept,
        &mut report.disabled,
        &mut report.failed,
    ] {
        list.sort_by_key(|name| name.to_lowercase());
    }
    report.summary = summary(&report);
    status(app, &report.summary);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::LoaderSpec;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("terrapolis-debugger-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(root: &Path, relative: &str, content: &[u8]) -> PathBuf {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    fn file(path: &str) -> ManifestFile {
        ManifestFile {
            path: path.into(),
            sha256: "0".repeat(64),
            size: 0,
            url: format!("https://example.invalid/{path}"),
        }
    }

    fn manifest(paths: &[&str]) -> Manifest {
        Manifest {
            name: "Pack".into(),
            version: "1.0".into(),
            minecraft_version: "1.20.1".into(),
            loader: LoaderSpec {
                kind: "fabric".into(),
                version: "0.15.0".into(),
            },
            java_major: None,
            recommended_ram_mb: None,
            author: String::new(),
            files: paths.iter().map(|p| file(p)).collect(),
            ..Manifest::default()
        }
    }

    /// Збірка проєкту з еталонними файлами, власними файлами гравця й залишком старої версії.
    fn modified_pack(name: &str) -> (PathBuf, Manifest, HashMap<String, String>) {
        let root = temp_root(name);
        let manifest = manifest(&["mods/base.jar", "mods/lib/core.jar", "resourcepacks/Pack.zip", "resourcepacks/Folder/pack.mcmeta"]);
        for path in ["mods/base.jar", "mods/lib/core.jar", "resourcepacks/Pack.zip", "resourcepacks/Folder/pack.mcmeta"] {
            write(&root, path, b"reference");
        }
        // Власне гравця.
        write(&root, "mods/my-minimap.jar", b"user");
        write(&root, "mods/old-optional.jar.disabled", b"user");
        write(&root, "resourcepacks/Faithful.zip", b"user");
        write(&root, "resourcepacks/Faithful-old.zip.disabled", b"user");
        write(&root, "resourcepacks/MyFolderPack/pack.mcmeta", b"user");
        // Не моди й не паки — не чіпаємо.
        write(&root, "mods/readme.txt", b"txt");
        write(&root, "resourcepacks/notes.txt", b"txt");
        write(&root, "mods/.connector/cache.jar", b"service");
        // Особисте гравця.
        write(&root, "saves/World/level.dat", b"world");
        write(&root, "screenshots/shot.png", b"png");
        write(&root, "options.txt", b"options");
        // Залишок старої версії збірки (лаунчер сам записав його колись).
        write(&root, "mods/removed-in-1.1.jar", b"old");
        let owned: HashMap<String, String> = ["mods/base.jar", "mods/removed-in-1.1.jar"]
            .iter()
            .map(|p| (p.to_string(), "0".repeat(64)))
            .collect();
        (root, manifest, owned)
    }

    fn personal_untouched(root: &Path) {
        for path in ["saves/World/level.dat", "screenshots/shot.png", "options.txt"] {
            assert!(root.join(path).is_file(), "{path} must stay");
        }
    }

    #[test]
    fn scan_finds_only_user_extras_and_stale_leftovers() {
        let (root, manifest, owned) = modified_pack("scan");
        let scan = scan_extras(&root, &manifest, &owned);
        assert_eq!(scan.extra_mods, ["mods/my-minimap.jar", "mods/old-optional.jar.disabled"]);
        assert_eq!(
            scan.extra_resourcepacks,
            ["resourcepacks/Faithful-old.zip.disabled", "resourcepacks/Faithful.zip", "resourcepacks/MyFolderPack"]
        );
        assert_eq!(scan.stale, ["mods/removed-in-1.1.jar"]);
        assert!(scan.has_user_extras());
        let (mods, packs) = scan.everything();
        assert_eq!(mods.len(), 3);
        assert_eq!(packs.len(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn first_launch_asks_instead_of_deleting() {
        let (root, manifest, owned) = modified_pack("ask");
        let scan = scan_extras(&root, &manifest, &owned);
        // allow_extra_mods == false і гравець ще не відповідав — запуск зупиняється, нічого не видалено.
        assert_eq!(gate(false, None, &scan), Gate::Ask);
        assert!(root.join("mods/my-minimap.jar").is_file());
        // Без власних файлів (лише залишки старої версії) — питати нема про що.
        let clean = ExtrasScan {
            stale: vec!["mods/x.jar".into()],
            ..ExtrasScan::default()
        };
        assert_eq!(gate(false, None, &clean), Gate::Proceed(ExtrasPolicy::Remove));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn allowed_pack_keeps_user_files_but_drops_stale() {
        let (root, manifest, owned) = modified_pack("allow");
        let meta = root.join(".launcher");
        let scan = scan_extras(&root, &manifest, &owned);
        // «Я знаю, що роблю» (і кожен наступний запуск з allow_extra_mods == true).
        assert_eq!(gate(false, Some(ExtrasChoice::Allow), &scan), Gate::Proceed(ExtrasPolicy::Keep));
        assert_eq!(gate(true, None, &scan), Gate::Proceed(ExtrasPolicy::Keep));
        assert_eq!(gate(true, Some(ExtrasChoice::Fix), &scan), Gate::Proceed(ExtrasPolicy::Keep));

        let outcome = apply_extras(&root, &meta, &scan, ExtrasPolicy::Keep);
        assert_eq!(outcome.kept.len(), 5);
        assert_eq!(outcome.removed, ["removed-in-1.1.jar"]);
        assert!(outcome.failed.is_empty());
        for path in ["mods/my-minimap.jar", "mods/old-optional.jar.disabled", "resourcepacks/Faithful.zip", "resourcepacks/MyFolderPack/pack.mcmeta"] {
            assert!(root.join(path).is_file(), "{path} must be kept");
        }
        assert!(!root.join("mods/removed-in-1.1.jar").exists());
        assert!(root.join("mods/base.jar").is_file());
        personal_untouched(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fix_and_restore_return_the_reference_pack() {
        let (root, manifest, owned) = modified_pack("fix");
        let meta = root.join(".launcher");
        let scan = scan_extras(&root, &manifest, &owned);
        assert_eq!(gate(false, Some(ExtrasChoice::Fix), &scan), Gate::Proceed(ExtrasPolicy::Remove));

        let outcome = apply_extras(&root, &meta, &scan, ExtrasPolicy::Remove);
        assert_eq!(outcome.removed.len(), 6);
        assert!(outcome.failed.is_empty());
        // Еталонні файли, не-моди й особисте гравця — на місці.
        for path in ["mods/base.jar", "mods/lib/core.jar", "resourcepacks/Pack.zip", "resourcepacks/Folder/pack.mcmeta", "mods/readme.txt", "resourcepacks/notes.txt", "mods/.connector/cache.jar"] {
            assert!(root.join(path).is_file(), "{path} must stay");
        }
        personal_untouched(&root);
        // Прибране — у карантині, звідки його можна повернути.
        assert!(meta.join("removed-mods/my-minimap.jar").is_file());
        assert!(meta.join("removed-mods/resourcepacks/Faithful.zip").is_file());
        assert!(meta.join("removed-mods/resourcepacks/MyFolderPack/pack.mcmeta").is_file());
        // Після відновлення збірка еталонна: повторна перевірка нічого не знаходить і запуск не питає.
        let after = scan_extras(&root, &manifest, &owned);
        assert_eq!(after, ExtrasScan::default());
        assert_eq!(gate(false, None, &after), Gate::Proceed(ExtrasPolicy::Remove));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn disabled_base_mod_is_respected() {
        let root = temp_root("disabled");
        let manifest = manifest(&["mods/base.jar", "mods/other.jar"]);
        write(&root, "mods/base.jar.disabled", b"reference");
        let disabled = disabled_by_player(&root, &manifest);
        assert!(disabled.contains("mods/base.jar"));
        assert!(!disabled.contains("mods/other.jar"), "просто відсутній мод — докачується");
        // Вимкнена копія мода збірки — модифікація (у звичайному режимі «Виправити» прибере її).
        let scan = scan_extras(&root, &manifest, &HashMap::new());
        assert_eq!(scan.extra_mods, ["mods/base.jar.disabled"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn choice_parsing() {
        assert_eq!(ExtrasChoice::parse(Some("allow")), Some(ExtrasChoice::Allow));
        assert_eq!(ExtrasChoice::parse(Some("fix")), Some(ExtrasChoice::Fix));
        assert_eq!(ExtrasChoice::parse(Some("whatever")), None);
        assert_eq!(ExtrasChoice::parse(None), None);
    }
}
