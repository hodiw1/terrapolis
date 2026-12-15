//! Horizon (Minecraft: Rust Edition) — нативний клієнт <https://github.com/horizon-rust/horizon>.
//!
//! Це окремий .exe, а не завантажувач поверх Java-клієнта: Terrapolis качає архів релізу в
//! `instances/<id>/horizon/`, звіряє SHA-256 і запускає `horizon-client.exe` без JVM, classpath
//! і клієнтського .jar від Mojang.
//!
//! Самих ресурсів гри (текстури, звуки, таблиці) в релізі немає: їх робить `horizon-prepare.exe`
//! з оригінальних файлів Minecraft. Terrapolis завантажує ці файли з серверів Mojang (так само, як
//! для звичайних збірок), запускає підготовку й тримає результат у `runtime/horizon-<версія>/` —
//! один на всі збірки Horizon. Параметри обох програм — docs/api/launch.md у репозиторії Horizon.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

use crate::constants::{
    HORIZON_CLIENT_EXE, HORIZON_GITHUB_OWNER, HORIZON_GITHUB_REPO, HORIZON_JAVA_MAJOR, HORIZON_MINECRAFT_VERSION,
    HORIZON_NIGHTLY_TAG, HORIZON_PREPARE_EXE, HORIZON_WINDOWS_ASSET,
};
use crate::custom::LoaderVersion;
use crate::error::{fail, AppError, Context, Result};
use crate::events::{phase, status, step, Progress, ProgressPayload};
use crate::i18n::tr;
use crate::java;
use crate::launch;
use crate::manifest::{is_safe_token, Manifest};
use crate::minecraft;
use crate::mirrors::{self, FetchError};
use crate::paths::Paths;
use crate::t;
use crate::util::{
    download_file, extract_zip, has_zip_signature, hash_file, hide_window, noop, verify_file_async, Checksum,
};
use crate::version::{DownloadRef, VersionJson};

/// Ідентифікатор завантажувача в custom.json і manifest.json.
pub const LOADER: &str = "horizon";

/// Список релізів змінюється рідко (клієнт виходить під рухомим тегом `nightly`), а відповідь API
/// велика — тримаємо її на диску пів доби.
const CACHE_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// Клієнтські релізи лежать упереміш з релізами лаунчера й SDK, тож однієї сторінки замало.
const PAGES: u32 = 5;
const PAGE_SIZE: usize = 100;
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// Скільки `horizon-prepare` може мовчати, перш ніж вважаємо його завислим: окремий етап на
/// слабкому ПК триває хвилинами.
const PREPARE_SILENCE: Duration = Duration::from_secs(30 * 60);

pub fn is_horizon(loader: &str) -> bool {
    loader.trim().eq_ignore_ascii_case(LOADER)
}

/// Пояснення для звичайних (Java) модів у збірці Horizon.
pub fn java_mod_text() -> &'static str {
    tr(
        "Цей мод створено для Minecraft: Java Edition (Fabric, Forge, NeoForge або Quilt) — у збірці Horizon (Rust) він не працюватиме. Моди саме для Horizon шукай на playhorizon.dev/mods.",
        "This mod is made for Minecraft: Java Edition (Fabric, Forge, NeoForge or Quilt) — it won't work in a Horizon (Rust) modpack. Look for Horizon's own mods at playhorizon.dev/mods.",
    )
}

// ───────────────────────────── релізи ─────────────────────────────

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    /// `sha256:<hex>` — GitHub рахує його сам для кожного файлу.
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Release {
    tag: String,
    prerelease: bool,
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// Лише релізи з клієнтом під Windows (без `launcher@…`, `sdk-…`, `mod-index-…`): спершу
/// `nightly`, далі решта в порядку GitHub — від новіших.
fn client_releases(list: Vec<ApiRelease>) -> Vec<Release> {
    let mut out: Vec<Release> = Vec::new();
    for release in list {
        let client = release.assets.iter().any(|asset| asset.name == HORIZON_WINDOWS_ASSET);
        if release.draft || !client || !is_safe_token(&release.tag_name) {
            continue;
        }
        if !out.iter().any(|known| known.tag == release.tag_name) {
            out.push(Release { tag: release.tag_name, prerelease: release.prerelease });
        }
    }
    out.sort_by_key(|release| release.tag != HORIZON_NIGHTLY_TAG);
    out
}

async fn fetch_releases(client: &Client) -> Result<Vec<Release>> {
    let pages = futures_util::future::try_join_all((1..=PAGES).map(|page| async move {
        let url = format!(
            "https://api.github.com/repos/{HORIZON_GITHUB_OWNER}/{HORIZON_GITHUB_REPO}/releases?per_page={PAGE_SIZE}&page={page}"
        );
        mirrors::get_json::<Vec<ApiRelease>>(client, &url, false)
            .await
            .map_err(|error| error.into_plain(&url))
    }))
    .await?;
    let list = client_releases(pages.into_iter().flatten().collect());
    if list.is_empty() {
        return fail("Horizon: no client releases");
    }
    Ok(list)
}

async fn read_cache(path: &Path, fresh: bool) -> Option<Vec<Release>> {
    if fresh {
        let modified = tokio::fs::metadata(path).await.ok()?.modified().ok()?;
        if SystemTime::now().duration_since(modified).ok()? >= CACHE_TTL {
            return None;
        }
    }
    let list: Vec<Release> = serde_json::from_str(&tokio::fs::read_to_string(path).await.ok()?).ok()?;
    (!list.is_empty()).then_some(list)
}

/// Свіжий кеш → GitHub (з дзеркалами) → застарілий кеш → `nightly`, який існує завжди.
async fn releases(client: &Client, cache: Option<&Path>) -> Vec<Release> {
    if let Some(path) = cache {
        if let Some(list) = read_cache(path, true).await {
            return list;
        }
    }
    if !mirrors::api_limited() {
        match fetch_releases(client).await {
            Ok(list) => {
                if let Some(path) = cache {
                    if let Some(parent) = path.parent() {
                        let _ = tokio::fs::create_dir_all(parent).await;
                    }
                    if let Ok(text) = serde_json::to_string(&list) {
                        let _ = tokio::fs::write(path, text).await;
                    }
                }
                return list;
            }
            Err(error) => eprintln!("horizon releases: {}", error.0),
        }
    }
    if let Some(path) = cache {
        if let Some(list) = read_cache(path, false).await {
            return list;
        }
    }
    vec![Release { tag: HORIZON_NIGHTLY_TAG.to_string(), prerelease: true }]
}

/// «Версія завантажувача» для Horizon — теги релізів. Клієнт підтримує одну версію Minecraft,
/// для решти список порожній.
pub async fn loader_versions(client: &Client, paths: Option<&Paths>, mc: &str) -> Vec<LoaderVersion> {
    if mc.trim() != HORIZON_MINECRAFT_VERSION {
        return Vec::new();
    }
    let cache = paths.map(|paths| paths.projects_cache().join("horizon-releases.json"));
    releases(client, cache.as_deref())
        .await
        .into_iter()
        .map(|release| LoaderVersion {
            stable: !release.prerelease,
            // Розробники позначили пронумеровані релізи застарілими: актуальний клієнт — nightly.
            recommended: release.tag == HORIZON_NIGHTLY_TAG,
            id: release.tag,
        })
        .collect()
}

// ───────────────────────────── встановлення ─────────────────────────────

/// Встановлений клієнт Horizon, готовий до запуску.
#[derive(Clone, Debug)]
pub struct Installed {
    /// `instances/<id>/horizon` — увесь вміст архіву (exe, dll і таблиці мають лежати разом).
    pub dir: PathBuf,
    pub exe: PathBuf,
    pub tag: String,
    pub mc: String,
    /// Підготовлені ресурси гри ([`ensure_resources`]).
    pub resources: PathBuf,
}

/// Що саме розпаковано: `.launcher/horizon.json`.
#[derive(Serialize, Deserialize, Default)]
struct Stamp {
    tag: String,
    sha256: String,
}

fn release_file(tag: &str, name: &str) -> String {
    format!("https://github.com/{HORIZON_GITHUB_OWNER}/{HORIZON_GITHUB_REPO}/releases/download/{tag}/{name}")
}

/// Рядок `<sha256>  <файл>` із SHA256SUMS.
fn sum_for(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && is_sha256(hash)).then(|| hash.to_ascii_lowercase())
    })
}

/// SHA-256 архіву: з SHA256SUMS релізу, а якщо такого файлу немає (найстаріші релізи) — з GitHub API.
/// Помилка мережі не означає «суми немає»: неперевірений .exe не встановлюємо.
async fn checksum(client: &Client, tag: &str) -> Result<Checksum> {
    let url = release_file(tag, "SHA256SUMS");
    let sums = mirrors::fetch_list(client, &mirrors::content_candidates(&url), &mirrors::Request::default(), |text| {
        sum_for(text, HORIZON_WINDOWS_ASSET).ok_or_else(|| format!("no checksum for {HORIZON_WINDOWS_ASSET}"))
    })
    .await;
    match sums {
        Ok((hash, _)) => return Ok(Checksum::Sha256(hash)),
        Err(FetchError::NotFound) => {}
        Err(error) => return Err(error.into_plain(&url)),
    }
    let url = format!("https://api.github.com/repos/{HORIZON_GITHUB_OWNER}/{HORIZON_GITHUB_REPO}/releases/tags/{tag}");
    let release: ApiRelease = match mirrors::get_json(client, &url, false).await {
        Ok(release) => release,
        Err(FetchError::NotFound) => {
            return fail(t!(
                "Реліз Horizon «{}» більше недоступний на GitHub — обери іншу версію",
                "The Horizon release \"{}\" is no longer available on GitHub — choose another version",
                tag
            ))
        }
        Err(error) => return Err(error.into_plain(&url)),
    };
    Ok(release
        .assets
        .into_iter()
        .find(|asset| asset.name == HORIZON_WINDOWS_ASSET)
        .and_then(|asset| asset.digest)
        .and_then(|digest| digest.strip_prefix("sha256:").map(str::to_ascii_lowercase))
        .filter(|hash| is_sha256(hash))
        .map(Checksum::Sha256)
        .unwrap_or(Checksum::None))
}

/// Розмір архіву для смуги прогресу (0 — невідомо).
async fn archive_size(client: &Client, url: &str) -> u64 {
    let Some(first) = mirrors::download_candidates(url).into_iter().next() else {
        return 0;
    };
    let Ok(response) = client.head(&first).timeout(Duration::from_secs(10)).send().await else {
        return 0;
    };
    response
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .filter(|_| response.status().is_success())
        .unwrap_or(0)
}

/// Антивірус може на мить утримувати щойно розпакований .exe — перейменування повторюємо.
fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last = std::fs::rename(from, to);
    for _ in 0..20 {
        if last.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
        last = std::fs::rename(from, to);
    }
    last
}

/// Розпаковує архів поруч і лише потім міняє місцями зі старим клієнтом: збій не лишає
/// збірку без робочої версії.
fn unpack(archive: &Path, dir: &Path, meta: &Path) -> Result<()> {
    if !has_zip_signature(archive) {
        return fail("Horizon: not a zip archive");
    }
    let (staging, old) = (meta.join("horizon-new"), meta.join("horizon-old"));
    for leftover in [&staging, &old] {
        if leftover.exists() {
            std::fs::remove_dir_all(leftover)?;
        }
    }
    let extracted = extract_zip(archive, &staging, &[]).and_then(|()| {
        // У релізі все лежить в одній теці `horizon-windows-x64/`.
        [staging.join(HORIZON_WINDOWS_ASSET.trim_end_matches(".zip")), staging.clone()]
            .into_iter()
            .find(|root| root.join(HORIZON_CLIENT_EXE).is_file())
            .ctx(tr("В архіві Horizon немає horizon-client.exe", "The Horizon archive has no horizon-client.exe"))
    });
    let root = match extracted {
        Ok(root) => root,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    // Ресурси, які гравець підготував сам через horizon-prepare, переживають оновлення клієнта.
    let own = Path::new(".local");
    let had_client = dir.exists();
    if had_client {
        rename_retry(dir, &old)?;
    }
    if let Err(error) = rename_retry(&root, dir) {
        if had_client {
            let _ = rename_retry(&old, dir);
        }
        return Err(error.into());
    }
    if old.join(own).is_dir() && !dir.join(own).exists() {
        let _ = std::fs::rename(old.join(own), dir.join(own));
    }
    let _ = std::fs::remove_dir_all(&old);
    let _ = std::fs::remove_dir_all(&staging);
    Ok(())
}

async fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&tokio::fs::read_to_string(path).await.ok()?).ok()
}

/// Завантажує клієнт у збірку, якщо його ще немає, і готує для нього спільні ресурси гри.
/// `deep` («Полагодити») — ставить архів наново (пошкоджені файли відновлюються, а `nightly`
/// оновлюється до останньої збірки) і так само наново робить ресурси.
pub async fn prepare(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    manifest: &Manifest,
    game_dir: &Path,
    deep: bool,
) -> Result<Installed> {
    let tag = manifest.loader.version.trim().to_string();
    if !is_safe_token(&tag) {
        return fail(tr("Обери версію завантажувача", "Choose a loader version"));
    }
    let dir = game_dir.join(LOADER);
    let exe = dir.join(HORIZON_CLIENT_EXE);
    let meta = game_dir.join(".launcher");
    let stamp_path = meta.join("horizon.json");

    step(app, "loader");
    status(app, &t!("Перевірка Horizon {}…", "Checking Horizon {}…", tag));
    let stamp: Stamp = read_json(&stamp_path).await.unwrap_or_default();
    if deep || stamp.tag != tag || !exe.is_file() {
        let url = release_file(&tag, HORIZON_WINDOWS_ASSET);
        let (sum, size) = tokio::join!(checksum(client, &tag), archive_size(client, &url));
        let sum = sum?;
        phase(app, "downloading");
        status(app, &t!("Завантаження Horizon {}…", "Downloading Horizon {}…", tag));
        let archive = paths.cache.join(LOADER).join(format!("{tag}-{HORIZON_WINDOWS_ASSET}"));
        if let Some(parent) = archive.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::create_dir_all(&meta).await?;
        let progress = Progress::new(app, LOADER, size);
        progress.set_file(HORIZON_WINDOWS_ASSET);
        download_file(client, &url, &archive, &sum, &|bytes| progress.add(bytes)).await?;
        progress.finish();

        phase(app, "preparing");
        status(app, tr("Розпакування Horizon…", "Unpacking Horizon…"));
        let _ = tokio::fs::remove_file(&stamp_path).await;
        let (from, to, work) = (archive.clone(), dir.clone(), meta.clone());
        let unpacked = tokio::task::spawn_blocking(move || unpack(&from, &to, &work)).await?;
        let _ = tokio::fs::remove_file(&archive).await;
        unpacked?;
        let stamp = Stamp { tag: tag.clone(), sha256: sum.expected().unwrap_or_default().to_string() };
        tokio::fs::write(&stamp_path, serde_json::to_string_pretty(&stamp)?).await?;
    }

    // Під яку версію Minecraft зібрано саме цей клієнт (ресурси лежать у теці з її номером).
    let mc = read_json::<Value>(&dir.join("research-lock.json"))
        .await
        .and_then(|lock| lock["minecraft"]["version"].as_str().map(str::to_string))
        .filter(|version| is_safe_token(version))
        .unwrap_or_else(|| manifest.minecraft_version.trim().to_string());
    let mut game = Installed { dir, exe, tag, mc, resources: PathBuf::new() };
    game.resources = ensure_resources(app, client, paths, &game, deep).await?;
    Ok(game)
}

// ───────────────────────────── ресурси гри ─────────────────────────────

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// Теки даних офіційного Horizon Launcher: змінна середовища, перенесена гравцем, типова.
fn launcher_homes() -> Vec<PathBuf> {
    let config = env_path("APPDATA");
    let mut out: Vec<PathBuf> = env_path("HORIZON_LAUNCHER_HOME").into_iter().collect();
    let location = env_path("HORIZON_LAUNCHER_LOCATION_FILE")
        .or_else(|| config.as_ref().map(|dir| dir.join("horizon-launcher-location").join("location.json")));
    let moved: Option<Value> = location
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok());
    if let Some(moved) = moved {
        for key in ["launcher", "build"] {
            out.extend(moved["roots"][key].as_str().map(PathBuf::from));
        }
    }
    out.extend(config.map(|dir| dir.join("horizon-launcher")));
    out.dedup();
    out
}

/// Підготовка завершена: маніфест читається, а жодна таблиця не порожня (обірвана підготовка).
fn is_prepared(resources: &Path) -> bool {
    let manifest = std::fs::read_to_string(resources.join("horizon-resources.json")).unwrap_or_default();
    if serde_json::from_str::<Value>(&manifest).is_err() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(resources) else {
        return false;
    };
    entries.flatten().all(|entry| {
        entry.path().extension().is_none_or(|ext| ext != "json") || entry.metadata().is_ok_and(|meta| meta.len() > 0)
    })
}

/// Готові ресурси для Minecraft `mc`: у самій збірці, далі — версії офіційного лаунчера
/// (той самий тег першим, решта — від найновіших).
fn prepared_resources(homes: &[PathBuf], own: &Path, tag: &str, mc: &str) -> Vec<PathBuf> {
    let inside = |root: &Path| root.join(".local").join("horizon-client").join(mc);
    let mut found: Vec<(bool, SystemTime, PathBuf)> = Vec::new();
    for home in homes {
        let Ok(versions) = std::fs::read_dir(home.join("versions")) else {
            continue;
        };
        for version in versions.flatten() {
            let resources = inside(&version.path());
            if is_prepared(&resources) {
                let time = std::fs::metadata(resources.join("horizon-resources.json"))
                    .and_then(|meta| meta.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                found.push((version.file_name().to_string_lossy() == tag, time, resources));
            }
        }
    }
    found.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    let mut out: Vec<PathBuf> = Some(inside(own)).filter(|dir| is_prepared(dir)).into_iter().collect();
    out.extend(found.into_iter().map(|(_, _, path)| path));
    out.dedup();
    out
}

/// Пронумеровані релізи (`v0.2.x`, `v2026.x`) старіші за Launch API: інші параметри запуску й
/// інша підготовка ресурсів.
fn is_legacy(tag: &str) -> bool {
    tag.starts_with('v')
}

/// Чи підходять ресурси саме цьому клієнту: `horizon-prepare --check` (Java не запускає, нічого
/// не завантажує). Відмовою вважаємо лише код 1; якщо перевірка не відбулася — вирішує сама гра.
async fn fits(game: &Installed, resources: &Path) -> bool {
    let program = game.dir.join(HORIZON_PREPARE_EXE);
    if is_legacy(&game.tag) || !program.is_file() {
        return true;
    }
    let mut command = Command::new(&program);
    command
        .arg("--check")
        .arg("--root")
        .arg(&game.dir)
        .arg("--output")
        .arg(resources)
        .current_dir(&game.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    hide_window(&mut command);
    match tokio::time::timeout(CHECK_TIMEOUT, command.status()).await {
        Ok(Ok(exit)) => exit.code() != Some(1),
        _ => true,
    }
}

/// Ресурси вже зробила [`prepare`]; перед самим стартом лише переконуємося, що вони на місці.
pub async fn find_resources(app: &AppHandle, game: &Installed) -> Result<PathBuf> {
    if !is_prepared(&game.resources) {
        return Err(not_prepared(
            &game.mc,
            &t!("у теці {} немає готових ресурсів", "there are no ready resources in {}", game.resources.display()),
        ));
    }
    status(app, tr("Ресурси Horizon готові", "Horizon resources are ready"));
    Ok(game.resources.clone())
}

/// Ресурси для цього клієнта: спільний кеш → готові ресурси офіційного лаунчера чи самої збірки →
/// автоматична підготовка в спільний кеш.
async fn ensure_resources(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    game: &Installed,
    deep: bool,
) -> Result<PathBuf> {
    status(app, tr("Перевірка ресурсів Horizon…", "Checking Horizon resources…"));
    let shared = paths.horizon_resources(&game.mc);
    let legacy = is_legacy(&game.tag);
    // «Полагодити» переробляє власний кеш, а чужі ресурси (офіційного лаунчера) лише перевіряє.
    if !deep || legacy || !shared.exists() {
        let (cache, own, tag, mc) = (shared.clone(), game.dir.clone(), game.tag.clone(), game.mc.clone());
        let ready = tokio::task::spawn_blocking(move || {
            let mut ready: Vec<PathBuf> =
                Some(cache).filter(|dir| !legacy && is_prepared(dir)).into_iter().collect();
            ready.extend(prepared_resources(&launcher_homes(), &own, &tag, &mc));
            ready
        })
        .await?;
        for resources in ready {
            if fits(game, &resources).await {
                return Ok(resources);
            }
        }
    }
    if legacy {
        return fail(t!(
            "Старий реліз Horizon «{}» не вміє готувати ресурси автоматично. Створи збірку з версією завантажувача «{}».",
            "The old Horizon release \"{}\" can't prepare resources automatically. Create a modpack with the loader version \"{}\".",
            game.tag,
            HORIZON_NIGHTLY_TAG
        ));
    }
    build_resources(app, client, paths, game, &shared, deep).await?;
    Ok(shared)
}

/// Помилка підготовки: що саме сталося і що робити далі.
fn not_prepared(mc: &str, cause: &str) -> AppError {
    AppError(t!(
        "Не вдалося підготувати ресурси Minecraft {} для Horizon: {}. Натисни «Полагодити», щоб повторити підготовку.",
        "Couldn't prepare the Minecraft {} resources for Horizon: {}. Press \"Repair\" to run the preparation again.",
        mc,
        cause.trim().trim_end_matches('.')
    ))
}

/// Причина збою завантаження простими словами. Помилки диска й прав лишаємо дослівно: для них
/// інтерфейс має власні поради, а «Полагодити» там не допоможе.
fn download_cause(what: &str, error: &AppError) -> String {
    let low = error.0.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| low.contains(needle));
    let cause = if has(&["контрольна сума", "mismatch"]) {
        tr("файл прийшов пошкодженим", "the file arrived damaged")
    } else if has(&["http 4", "http 5"]) {
        tr("сервер завантажень відхилив запит", "the download server refused the request")
    } else if has(&[
        "error sending request",
        "error decoding response",
        "timed out",
        "timeout",
        "dns error",
        "connection",
        "connect error",
        "unreachable",
    ]) {
        tr(
            "сервер завантажень не відповідає або зв'язок обірвався — перевір інтернет",
            "the download server isn't responding or the link dropped — check your internet",
        )
    } else {
        error.0.as_str()
    };
    eprintln!("horizon: {what}: {}", error.0);
    t!("не завантажено {} — {}", "{} wasn't downloaded — {}", what, cause)
}

/// `research-lock.json` клієнта: які саме файли Minecraft він приймає.
#[derive(Deserialize, Default)]
struct Lock {
    #[serde(default)]
    minecraft: Pins,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Pins {
    manifest_sha1: String,
    accepted_manifest_sha1: Vec<String>,
    java_major: Option<u32>,
}

impl Pins {
    fn accepts(&self, sha1: &str) -> bool {
        self.manifest_sha1.is_empty()
            || self.manifest_sha1.eq_ignore_ascii_case(sha1)
            || self.accepted_manifest_sha1.iter().any(|known| known.eq_ignore_ascii_case(sha1))
    }
}

/// Файли, з яких `horizon-prepare` робить ресурси.
struct Inputs {
    version_json: PathBuf,
    client_jar: PathBuf,
    server_jar: PathBuf,
    libraries: PathBuf,
    assets: PathBuf,
    java_home: PathBuf,
}

/// JSON версії, який цей клієнт приймає. Mojang час від часу перевидає його (інші переклади), і
/// старіша збірка Horizon новий файл відхиляє — тоді беремо той, що закріплений у ній.
async fn pinned_version(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    mc: &str,
    pins: &Pins,
) -> Result<(PathBuf, VersionJson)> {
    let version = minecraft::load_vanilla(app, client, paths, mc).await?;
    let path = paths.version_json(mc);
    let file = path.clone();
    let sha1 = tokio::task::spawn_blocking(move || hash_file(&file, &Checksum::Sha1(String::new())))
        .await??
        .unwrap_or_default();
    if pins.accepts(&sha1) {
        return Ok((path, version));
    }
    let path = paths.cache.join(LOADER).join(format!("{mc}.json"));
    let sum = Checksum::Sha1(pins.manifest_sha1.clone());
    if !verify_file_async(path.clone(), sum.clone()).await {
        let url = format!("https://piston-meta.mojang.com/v1/packages/{}/{mc}.json", pins.manifest_sha1);
        download_file(client, &url, &path, &sum, &noop).await?;
    }
    let version = serde_json::from_str(&tokio::fs::read_to_string(&path).await?)?;
    Ok((path, version))
}

/// Серверний .jar тієї самої версії: з нього `horizon-prepare` бере дані світу й блоків.
async fn server_jar(app: &AppHandle, client: &Client, paths: &Paths, mc: &str, version_json: &Path) -> Result<PathBuf> {
    let json: Value = serde_json::from_str(&tokio::fs::read_to_string(version_json).await?)?;
    let server: DownloadRef = serde_json::from_value(json["downloads"]["server"].clone())?;
    let jar = paths.cache.join(LOADER).join(format!("server-{mc}.jar"));
    let sum = Checksum::Sha1(server.sha1);
    if !verify_file_async(jar.clone(), sum.clone()).await {
        status(app, &t!("Завантаження сервера Minecraft {}…", "Downloading Minecraft {} server…", mc));
        let progress = Progress::new(app, "client", server.size);
        progress.set_file("server.jar");
        download_file(client, &server.url, &jar, &sum, &|bytes| progress.add(bytes)).await?;
        progress.finish();
    }
    Ok(jar)
}

/// Завантажує все, що потрібно для підготовки; готове (зокрема від звичайних збірок) не качає.
async fn download_inputs(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    game: &Installed,
    deep: bool,
) -> Result<Inputs> {
    let mc = game.mc.as_str();
    let wrap = |what: &'static str| move |error: AppError| not_prepared(mc, &download_cause(what, &error));
    let pins = read_json::<Lock>(&game.dir.join("research-lock.json")).await.unwrap_or_default().minecraft;

    let (version_json, version) =
        pinned_version(app, client, paths, mc, &pins).await.map_err(wrap(tr("опис версії", "version metadata")))?;
    let client_jar =
        minecraft::ensure_client_jar(app, client, paths, &version, mc, deep).await.map_err(wrap("client.jar"))?;
    let server_jar = server_jar(app, client, paths, mc, &version_json).await.map_err(wrap("server.jar"))?;
    let scratch = paths.cache.join(LOADER);
    minecraft::install_libraries(app, client, paths, &version, &scratch.join("natives"), deep)
        .await
        .map_err(wrap(tr("бібліотеки гри", "game libraries")))?;
    minecraft::install_assets(app, client, paths, &version, &scratch, deep)
        .await
        .map_err(wrap(tr("ресурси гри", "game assets")))?;
    let java = java::ensure_java(app, client, paths, pins.java_major.unwrap_or(HORIZON_JAVA_MAJOR))
        .await
        .map_err(wrap("Java"))?;
    // …/java-25/bin/java.exe → …/java-25
    let java_home = java.ancestors().nth(2).map(Path::to_path_buf).unwrap_or_default();
    Ok(Inputs {
        version_json,
        client_jar,
        server_jar,
        libraries: paths.libraries(),
        assets: paths.assets(),
        java_home,
    })
}

/// Параметри `horizon-prepare.exe`: `--complete` додає звуки й перевіряє, що нічого не бракує.
fn prepare_args(root: &Path, output: &Path, inputs: &Inputs) -> Vec<String> {
    let mut args = vec!["--prepare".to_string()];
    for (option, path) in [
        ("--server-jar", inputs.server_jar.as_path()),
        ("--version-json", &inputs.version_json),
        ("--client-jar", &inputs.client_jar),
        ("--libraries-dir", &inputs.libraries),
        ("--assets-dir", &inputs.assets),
        ("--java-home", &inputs.java_home),
        ("--root", root),
        ("--output", output),
    ] {
        args.extend([option.to_string(), path.to_string_lossy().to_string()]);
    }
    args.extend(["--complete", "--progress", "json"].map(str::to_string));
    args
}

/// Рядок `--progress json`.
#[derive(Debug, PartialEq)]
enum Report {
    Message(String),
    Percent(f64),
    Error(String),
}

fn parse_report(line: &str) -> Option<Report> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let text = |key: &str| value[key].as_str().map(str::to_string);
    if let Some(error) = text("error") {
        return Some(Report::Error(error));
    }
    if let Some(fraction) = value["fraction"].as_f64() {
        return Some(Report::Percent((fraction * 100.0).clamp(0.0, 100.0)));
    }
    text("message").map(Report::Message)
}

/// Чому підготовка не вдалася, якщо сама програма не сказала цього в stdout: рядок `error: …`
/// зі stderr (після нього може йти довідка), інакше останній рядок, інакше код виходу.
fn exit_cause(stderr: &str, code: Option<i32>) -> String {
    let mut lines = stderr.lines().map(str::trim).filter(|line| !line.is_empty());
    lines
        .clone()
        .find_map(|line| line.split_once("error: ").map(|(_, cause)| cause.to_string()))
        .or_else(|| lines.next_back().map(str::to_string))
        .unwrap_or_else(|| {
            let code = code.map_or_else(|| "?".to_string(), |code| code.to_string());
            t!("horizon-prepare.exe завершився з кодом {}", "horizon-prepare.exe exited with code {}", code)
        })
}

/// Завантажує файли гри й запускає `horizon-prepare.exe` зі збірки; результат — у `output`.
async fn build_resources(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    game: &Installed,
    output: &Path,
    deep: bool,
) -> Result<()> {
    let program = game.dir.join(HORIZON_PREPARE_EXE);
    if !program.is_file() {
        return Err(not_prepared(
            &game.mc,
            tr("у теці клієнта немає horizon-prepare.exe", "horizon-prepare.exe is missing from the client folder"),
        ));
    }
    phase(app, "downloading");
    let inputs = download_inputs(app, client, paths, game, deep).await?;

    phase(app, "preparing");
    status(
        app,
        &t!(
            "Підготовка ресурсів Minecraft {} для Horizon — перший раз це кілька хвилин…",
            "Preparing Minecraft {} resources for Horizon — the first time takes a few minutes…",
            game.mc
        ),
    );
    if deep && output.exists() {
        tokio::fs::remove_dir_all(output).await?;
    }
    let mut command = Command::new(&program);
    command
        .args(prepare_args(&game.dir, output, &inputs))
        // Java з JAVA_HOME програма пробує першою — хай це буде та сама, а не чужа системна.
        .env("JAVA_HOME", &inputs.java_home)
        .current_dir(&game.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    hide_window(&mut command);
    run_prepare(app, command).await.map_err(|cause| not_prepared(&game.mc, &cause))
}

/// Виконує підготовку, показуючи її поступ; помилка — причина словами самої програми.
async fn run_prepare(app: &AppHandle, mut command: Command) -> std::result::Result<(), String> {
    let mut child = command
        .spawn()
        .map_err(|error| t!("horizon-prepare.exe не запустився: {}", "horizon-prepare.exe didn't start: {}", error))?;
    let pid = child.id();
    // stderr читаємо паралельно: заповнений канал зупинив би програму.
    let stderr = child.stderr.take();
    let stderr = tokio::spawn(async move {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = stderr {
            let _ = pipe.read_to_end(&mut bytes).await;
        }
        String::from_utf8_lossy(&bytes).into_owned()
    });

    let (mut percent, mut message, mut failure) = (0.0, String::new(), None);
    let mut stdout = child.stdout.take().map(BufReader::new);
    let mut line = Vec::new();
    while let Some(pipe) = stdout.as_mut() {
        line.clear();
        match tokio::time::timeout(PREPARE_SILENCE, pipe.read_until(b'\n', &mut line)).await {
            Ok(Ok(read)) if read > 0 => {}
            Ok(_) => break,
            Err(_) => {
                // Разом з дочірніми Java, інакше вони далі писали б у спільний кеш.
                if let Some(pid) = pid {
                    let _ = launch::kill_tree(pid).await;
                }
                return Err(tr("horizon-prepare.exe завис", "horizon-prepare.exe froze").to_string());
            }
        }
        match parse_report(&String::from_utf8_lossy(&line)) {
            Some(Report::Percent(value)) => percent = value,
            Some(Report::Message(text)) => message = text,
            Some(Report::Error(text)) => failure = Some(text),
            None => continue,
        }
        // Без лічильника файлів: є лише частка виконаного.
        let payload =
            ProgressPayload { stage: "prepare".into(), percent, file: message.clone(), current: 0, total: 0 };
        let _ = app.emit("sync-progress", payload);
    }
    let exit = child.wait().await.map_err(|error| error.to_string())?;
    if exit.success() {
        return Ok(());
    }
    let stderr = stderr.await.unwrap_or_default();
    eprintln!("horizon-prepare: {exit}\n{stderr}");
    Err(failure.unwrap_or_else(|| exit_cause(&stderr, exit.code())))
}

// ───────────────────────────── запуск ─────────────────────────────

/// Параметри `horizon-client.exe`. Жодних параметрів JVM; нік — лише через середовище.
pub fn launch_args(tag: &str, resources: &Path, game_dir: &Path, server: Option<&(String, u16)>) -> Vec<String> {
    let text = |path: &Path| path.to_string_lossy().to_string();
    let mut args = vec!["--resources".to_string(), text(resources)];
    if !is_legacy(tag) {
        args.extend(["--game-dir".to_string(), text(game_dir), "--home".to_string(), text(game_dir)]);
    }
    if let Some((host, port)) = server {
        let host = if host.contains(':') { format!("[{host}]") } else { host.clone() };
        let option = if is_legacy(tag) { "--server" } else { "--quickPlayMultiplayer" };
        args.extend([option.to_string(), format!("{host}:{port}")]);
    }
    args
}

/// Команда запуску: exe зі збірки, робоча папка — сама збірка (світи, options.txt, логи).
pub fn command(game: &Installed, game_dir: &Path, nickname: &str, server: Option<&(String, u16)>) -> Command {
    let mut command = Command::new(&game.exe);
    command
        .args(launch_args(&game.tag, &game.resources, game_dir, server))
        .env("HORIZON_PLAYER_NAME", nickname)
        .env("HORIZON_HOME", game_dir)
        .current_dir(game_dir);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("terrapolis-horizon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn prepared(root: &Path, mc: &str) -> PathBuf {
        let dir = root.join(".local").join("horizon-client").join(mc);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("horizon-resources.json"), r#"{"minecraft":"26.3"}"#).unwrap();
        dir
    }

    #[test]
    fn only_client_releases_are_listed() {
        let list: Vec<ApiRelease> = serde_json::from_str(
            r#"[
              {"tag_name":"launcher@1.2.3","assets":[{"name":"horizon-launcher-windows-x64.exe"}]},
              {"tag_name":"v0.2.97","assets":[{"name":"horizon-windows-x64.zip","digest":null}]},
              {"tag_name":"sdk-abc","assets":[]},
              {"tag_name":"nightly","prerelease":true,"assets":[{"name":"horizon-windows-x64.zip"}]},
              {"tag_name":"../evil","assets":[{"name":"horizon-windows-x64.zip"}]},
              {"tag_name":"v9","draft":true,"assets":[{"name":"horizon-windows-x64.zip"}]}
            ]"#,
        )
        .unwrap();
        let tags: Vec<String> = client_releases(list).into_iter().map(|r| r.tag).collect();
        assert_eq!(tags, ["nightly", "v0.2.97"]);
    }

    #[test]
    fn checksum_file_is_parsed_by_exact_name() {
        let (a, b) = ("a".repeat(64), "B".repeat(64));
        let text = format!("{a}  horizon-windows-arm64.zip\r\n{b} *horizon-windows-x64.zip\n");
        assert_eq!(sum_for(&text, HORIZON_WINDOWS_ASSET), Some("b".repeat(64)));
        assert_eq!(sum_for("<html>", HORIZON_WINDOWS_ASSET), None);
        assert_eq!(sum_for("123  horizon-windows-x64.zip", HORIZON_WINDOWS_ASSET), None);
    }

    /// Запуск іде напряму в horizon-client.exe: ні Java, ні параметрів JVM, ні .jar.
    #[test]
    fn launch_is_native_without_java() {
        let game_dir = Path::new("D:\\instances\\my-1");
        let game = Installed {
            dir: game_dir.join("horizon"),
            exe: game_dir.join("horizon").join(HORIZON_CLIENT_EXE),
            tag: "nightly".into(),
            mc: "26.3".into(),
            resources: PathBuf::from("R"),
        };
        let command = command(&game, game_dir, "Player", Some(&("mc.example.org".to_string(), 25565)));
        let command = command.as_std();
        assert!(command.get_program().to_string_lossy().ends_with(HORIZON_CLIENT_EXE));
        assert_eq!(command.get_current_dir(), Some(game_dir));
        let args: Vec<String> = command.get_args().map(|a| a.to_string_lossy().to_string()).collect();
        assert_eq!(args[..2], ["--resources", "R"]);
        assert_eq!(args[args.len() - 2..], ["--quickPlayMultiplayer", "mc.example.org:25565"]);
        assert!(args.iter().all(|a| !a.starts_with("-X") && !a.starts_with("-D") && a != "-cp" && !a.ends_with(".jar")));
        assert!(command
            .get_envs()
            .any(|(key, value)| key == "HORIZON_PLAYER_NAME" && value.is_some_and(|v| v == "Player")));
    }

    #[test]
    fn numbered_releases_get_only_options_they_know() {
        let args = launch_args("v0.2.47", Path::new("R"), Path::new("G"), Some(&("::1".to_string(), 25570)));
        assert_eq!(args, ["--resources", "R", "--server", "[::1]:25570"]);
    }

    #[test]
    fn resources_come_from_the_same_version_first() {
        let home = scratch("resources");
        let own = home.join("own");
        let other = prepared(&home.join("versions").join("v0.2.97"), "26.3");
        let same = prepared(&home.join("versions").join("nightly"), "26.3");
        prepared(&home.join("versions").join("old"), "26.2");
        // Обірвана підготовка: порожня таблиця.
        let broken = prepared(&home.join("versions").join("broken"), "26.3");
        std::fs::write(broken.join("blocks.json"), "").unwrap();

        let homes = [home.clone()];
        assert_eq!(prepared_resources(&homes, &own, "nightly", "26.3"), [same.clone(), other.clone()]);
        let mine = prepared(&own, "26.3");
        assert_eq!(prepared_resources(&homes, &own, "nightly", "26.3"), [mine, same, other]);
        assert!(prepared_resources(&homes, &own, "nightly", "27.0").is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn unpack_replaces_client_and_keeps_own_resources() {
        use std::io::Write;
        let root = scratch("unpack");
        let (dir, meta, archive) = (root.join("horizon"), root.join(".launcher"), root.join("a.zip"));
        std::fs::create_dir_all(&meta).unwrap();
        let resources = prepared(&dir, "26.3");
        std::fs::write(dir.join("stale.dll"), "old").unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("horizon-windows-x64/horizon-client.exe", options).unwrap();
        zip.write_all(b"MZ").unwrap();
        zip.finish().unwrap();

        unpack(&archive, &dir, &meta).unwrap();
        assert!(dir.join(HORIZON_CLIENT_EXE).is_file());
        assert!(!dir.join("stale.dll").exists());
        assert!(is_prepared(&resources));
        assert!(!meta.join("horizon-new").exists() && !meta.join("horizon-old").exists());

        // Чужий файл замість архіву не чіпає робочий клієнт.
        std::fs::write(&archive, "<html>").unwrap();
        assert!(unpack(&archive, &dir, &meta).is_err());
        assert!(dir.join(HORIZON_CLIENT_EXE).is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Точний командний рядок — за docs/api/launch-guide.md Horizon.
    #[test]
    fn prepare_gets_every_input_and_the_shared_cache() {
        let paths = Paths::build(PathBuf::from("R"), PathBuf::from("D"));
        let output = paths.horizon_resources("26.3");
        assert_eq!(output, Path::new("D").join("runtime").join("horizon-26.3"));
        let inputs = Inputs {
            version_json: "v.json".into(),
            client_jar: "c.jar".into(),
            server_jar: "s.jar".into(),
            libraries: "libs".into(),
            assets: "assets".into(),
            java_home: "java-25".into(),
        };
        let args = prepare_args(Path::new("client"), Path::new("out"), &inputs);
        assert_eq!(
            args.join(" "),
            "--prepare --server-jar s.jar --version-json v.json --client-jar c.jar --libraries-dir libs \
             --assets-dir assets --java-home java-25 --root client --output out --complete --progress json"
        );
    }

    #[test]
    fn progress_lines_are_parsed() {
        assert_eq!(parse_report("{\"fraction\": 0.425}\r\n"), Some(Report::Percent(42.5)));
        assert_eq!(parse_report(r#"{"message": "Imported"}"#), Some(Report::Message("Imported".into())));
        assert_eq!(parse_report(r#"{"error": "No Java"}"#), Some(Report::Error("No Java".into())));
        assert_eq!(parse_report("plain text"), None);
        assert_eq!(exit_cause("horizon-prepare: error: unrecognized argument: --x\n\nUsage: …", Some(2)), "unrecognized argument: --x");
        assert_eq!(exit_cause("first\nlast\n", Some(1)), "last");
        assert!(exit_cause("", Some(101)).contains("101"));
    }

    /// Перевиданий Mojang JSON, якого збірка не знає, не приймаємо.
    #[test]
    fn only_known_version_files_are_accepted() {
        let lock: Lock = serde_json::from_str(
            r#"{"minecraft":{"version":"26.3","manifest_sha1":"aa","accepted_manifest_sha1":["bb"],"java_major":25}}"#,
        )
        .unwrap();
        assert!(lock.minecraft.accepts("AA") && lock.minecraft.accepts("bb") && !lock.minecraft.accepts("cc"));
        assert_eq!(lock.minecraft.java_major, Some(25));
        assert!(Pins::default().accepts("cc"));
    }

    /// Текст із причиною й «Полагодити» доходить до гравця, а не замінюється загальною порадою.
    #[test]
    fn errors_name_the_cause_and_repair() {
        for raw in [
            "не вдалося завантажити https://x/server.jar: error sending request for url (https://x/server.jar)",
            "не вдалося завантажити https://x/server.jar: HTTP 404 Not Found: https://x/server.jar",
            "не вдалося завантажити https://x/server.jar: контрольна сума не збігається (SHA-256 mismatch): https://x",
            "timed out: no response in 4000 ms: https://x",
        ] {
            let error = not_prepared("26.3", &download_cause("server.jar", &AppError(raw.into())));
            assert!(error.0.contains("server.jar") && error.0.contains("Полагодити") && !error.0.contains("https"), "{}", error.0);
            assert_eq!(error.diagnose().category, "generic", "{}", error.0);
        }
        let disk = download_cause("client.jar", &AppError("There is not enough space (os error 112)".into()));
        assert_eq!(not_prepared("26.3", &disk).diagnose().category, "disk_full");
    }
}
