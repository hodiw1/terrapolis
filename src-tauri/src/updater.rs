//! Оновлення лаунчера: інформація про реліз (версія, дата, повний опис змін) з
//! [`UPDATE_MIRRORS`](crate::constants::UPDATE_MIRRORS) і окреме встановлення.
//!
//! Два режими:
//! - **встановлена версія** (поруч з .exe лежить `uninstall.exe` NSIS-інсталятора) —
//!   завантажуємо `terrapolis-installer.exe` (або `*-setup.exe`) у тимчасову папку й запускаємо його звичайним викликом;
//!   інсталятор сам замінює файли й перезапускає лаунчер (`/R`);
//! - **портативна версія** — завантажуємо новий .exe поруч і міняємо файли перейменуванням
//!   (без .bat / PowerShell-скриптів).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use semver::Version;
use serde::Serialize;
use serde_json::Value;
use tauri::AppHandle;

use crate::error::{fail, Context, Result};
use crate::events::{status, Progress};
use crate::i18n::tr;
use crate::mirrors::{self, Request};
use crate::t;
use crate::util::{download_file, Checksum};

const MAX_NOTES: usize = 40_000;

/// Те, що бачить гравець у сповіщенні та вікні «Що нового».
#[derive(Serialize, Clone, Debug, Default)]
pub struct ReleaseInfo {
    /// Версія без префікса `v`: "0.3.0".
    pub version: String,
    pub tag: String,
    pub name: String,
    /// Дата релізу (ISO 8601), може бути порожньою.
    pub date: String,
    /// Повний опис змін (Markdown з GitHub Releases або `notes` з update.json).
    pub notes: String,
    /// Посилання на портативний `terrapolis-portable.exe` (оригінальне; дзеркала підставляються під час завантаження).
    pub url: String,
    pub size: u64,
    pub sha256: String,
    /// Посилання на NSIS-інсталятор `terrapolis-installer.exe` (для встановленої версії), може бути порожнім.
    pub setup_url: String,
    pub setup_size: u64,
    pub setup_sha256: String,
    /// Звідки отримано інформацію (для діагностики).
    pub source: String,
    /// Обов'язкове оновлення: `"required": true` в update.json або маркер `[required]` /
    /// `<!-- required -->` в описі релізу (сам маркер із `notes` прибрано).
    pub required: bool,
}

/// Маркери обов'язкового оновлення в описі релізу (без урахування регістру).
const REQUIRED_MARKERS: [&str; 2] = ["[required]", "<!-- required -->"];

/// Шукає маркери обов'язкового оновлення й повертає (`required`, текст без маркерів).
/// Порожні рядки, що лишилися на місці маркера, стискаються.
pub fn take_required_marker(notes: &str) -> (bool, String) {
    let mut text = notes.to_string();
    let mut found = false;
    for marker in REQUIRED_MARKERS {
        // ASCII-нижній регістр зберігає байтові позиції, тож різати оригінал безпечно.
        while let Some(at) = text.to_ascii_lowercase().find(marker) {
            found = true;
            text.replace_range(at..at + marker.len(), "");
        }
    }
    if !found {
        return (false, notes.to_string());
    }
    let mut out: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim_end) {
        if line.trim().is_empty() && out.last().map_or(true, |last| last.trim().is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|line| line.trim().is_empty()) {
        out.pop();
    }
    (true, out.join("\n"))
}

pub enum UpdateOutcome {
    UpToDate,
    Restarting,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Тимчасова папка для завантаженого інсталятора оновлення.
pub fn setup_dir() -> PathBuf {
    std::env::temp_dir().join("terrapolis-update")
}

/// Лаунчер встановлено NSIS-інсталятором (Tauri кладе `uninstall.exe` поруч із головним .exe).
fn is_installed(exe: &Path) -> bool {
    exe.parent()
        .map(|dir| dir.join("uninstall.exe").is_file())
        .unwrap_or(false)
}

fn exe_sibling(exe: &Path, suffix: &str) -> PathBuf {
    let stem = exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("launcher");
    exe.with_file_name(format!("{stem}.{suffix}.exe"))
}

pub fn cleanup_old_executable() {
    std::thread::spawn(|| {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let old = exe_sibling(&exe, "old");
        for _ in 0..20 {
            if !old.exists() || std::fs::remove_file(&old).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        // Інсталятор попереднього оновлення вже відпрацював — прибираємо його з %TEMP%.
        let setup = setup_dir();
        if setup.is_dir() {
            let _ = std::fs::remove_dir_all(setup);
        }
    });
}

pub fn parse_version(raw: &str) -> Option<Version> {
    let cleaned = raw
        .trim()
        .trim_start_matches(|c: char| c == 'v' || c == 'V');
    if let Ok(version) = Version::parse(cleaned) {
        return Some(version);
    }
    match cleaned.matches('.').count() {
        0 => Version::parse(&format!("{cleaned}.0.0")).ok(),
        1 => Version::parse(&format!("{cleaned}.0")).ok(),
        _ => None,
    }
}

fn clean_version(raw: &str) -> String {
    raw.trim()
        .trim_start_matches(|c: char| c == 'v' || c == 'V')
        .to_string()
}

fn clip(text: &str) -> String {
    text.trim().chars().take(MAX_NOTES).collect()
}

fn text_of(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .find(|text| !text.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Імена файлів у GitHub Release (їх задає `.github/workflows/release.yml`).
const INSTALLER_ASSET: &str = "terrapolis-installer.exe";
const PORTABLE_ASSET: &str = "terrapolis-portable.exe";

/// Пріоритет файлу як інсталятора (менше — краще): `terrapolis-installer.exe`,
/// потім стандартна назва NSIS від Tauri (`Terrapolis_0.4.0_x64-setup.exe`) для сумісності.
fn installer_rank(name: &str) -> Option<u8> {
    let name = name.trim().to_lowercase();
    if name == INSTALLER_ASSET {
        Some(0)
    } else if name.ends_with("-setup.exe") || name.ends_with("_setup.exe") {
        Some(1)
    } else {
        None
    }
}

/// Пріоритет файлу як портативного .exe: `terrapolis-portable.exe`, потім старі назви
/// `Terrapolis.exe` і `launcher.exe` (релізи до переходу на інсталятор).
fn portable_rank(name: &str) -> Option<u8> {
    match name.trim().to_lowercase().as_str() {
        PORTABLE_ASSET => Some(0),
        "terrapolis.exe" => Some(1),
        "launcher.exe" => Some(2),
        _ => None,
    }
}

/// Файл уже повністю прикріплено до релізу: є посилання, ненульовий розмір і (якщо GitHub
/// вказав стан) завантаження завершено — поки CI ще вивантажує файл, його `state` = `open`.
fn asset_ready(asset: &Value) -> bool {
    let url = asset["browser_download_url"].as_str().unwrap_or("");
    url.starts_with("https://")
        && asset["size"].as_u64().unwrap_or(0) > 0
        && asset.get("state").and_then(Value::as_str).map_or(true, |state| state == "uploaded")
}

/// (url, size, sha256) готового файлу релізу з найкращим пріоритетом; файли, які CI ще
/// не дозавантажив, не враховуються.
fn github_asset(value: &Value, rank: fn(&str) -> Option<u8>) -> (String, u64, String) {
    let asset = value
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|assets| {
            assets
                .iter()
                .filter(|asset| asset_ready(asset))
                .filter_map(|asset| rank(asset["name"].as_str().unwrap_or("")).map(|r| (r, asset)))
                .min_by_key(|(r, _)| *r)
                .map(|(_, asset)| asset)
        });
    match asset {
        Some(asset) => (
            asset["browser_download_url"].as_str().unwrap_or("").to_string(),
            asset["size"].as_u64().unwrap_or(0),
            asset["digest"]
                .as_str()
                .and_then(|digest| digest.strip_prefix("sha256:"))
                .unwrap_or("")
                .to_lowercase(),
        ),
        None => (String::new(), 0, String::new()),
    }
}

/// Формат GitHub Releases API (`/releases/latest`).
fn from_github(value: &Value) -> Option<ReleaseInfo> {
    let tag = value.get("tag_name")?.as_str()?.trim().to_string();
    if value.get("draft").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let (url, size, sha256) = github_asset(value, portable_rank);
    let (setup_url, setup_size, setup_sha256) = github_asset(value, installer_rank);
    Some(ReleaseInfo {
        version: clean_version(&tag),
        tag,
        name: text_of(value, &["name"]),
        date: text_of(value, &["published_at", "created_at"]),
        notes: String::new(),
        url,
        size,
        sha256,
        setup_url,
        setup_size,
        setup_sha256,
        source: String::new(),
        required: false,
    })
    .map(|mut info| {
        let (required, notes) = take_required_marker(&text_of(value, &["body"]));
        info.required = required;
        info.notes = clip(&notes);
        info
    })
}

/// Власний формат `update.json` для дзеркал:
/// `{"version": "0.3.0", "date": "...", "notes": "...", "url": "https://...exe", "sha256": "...", "size": 123,
///   "setup_url": "https://...-setup.exe", "setup_sha256": "...", "setup_size": 123}`.
fn from_update_json(value: &Value) -> Option<ReleaseInfo> {
    let version = clean_version(value.get("version")?.as_str()?);
    let tag = text_of(value, &["tag"]);
    Some(ReleaseInfo {
        tag: if tag.is_empty() {
            format!("v{version}")
        } else {
            tag
        },
        version,
        name: text_of(value, &["name", "title"]),
        date: text_of(value, &["date", "published_at", "pub_date"]),
        notes: String::new(),
        url: text_of(value, &["url", "portable_url", "download_url"]),
        size: value.get("size").and_then(Value::as_u64).unwrap_or(0),
        sha256: text_of(value, &["sha256"]).to_lowercase(),
        setup_url: text_of(value, &["setup_url", "installer_url"]),
        setup_size: value.get("setup_size").and_then(Value::as_u64).unwrap_or(0),
        setup_sha256: text_of(value, &["setup_sha256"]).to_lowercase(),
        source: String::new(),
        required: false,
    })
    .map(|mut info| {
        let (marked, notes) = take_required_marker(&text_of(value, &["notes", "body", "changelog"]));
        info.required = marked || value.get("required").and_then(Value::as_bool) == Some(true);
        info.notes = clip(&notes);
        info
    })
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit())
}

fn parse_release(text: &str) -> std::result::Result<ReleaseInfo, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut info = from_github(&value)
        .or_else(|| from_update_json(&value))
        .ok_or_else(|| "unknown update format".to_string())?;
    if parse_version(&info.version).is_none() {
        return Err(format!("bad version: {}", info.version));
    }
    if !info.url.is_empty() && !info.url.starts_with("https://") {
        info.url.clear();
    }
    if !info.setup_url.is_empty() && !info.setup_url.starts_with("https://") {
        info.setup_url.clear();
    }
    if !is_sha256(&info.sha256) {
        info.sha256.clear();
    }
    if !is_sha256(&info.setup_sha256) {
        info.setup_sha256.clear();
    }
    Ok(info)
}

/// Остання версія лаунчера: перше джерело з UPDATE_MIRRORS, що відповіло коректно, а якщо
/// `api.github.com` вичерпав ліміт (403/429) і `update.json` немає — безлімітний запасний шлях
/// через переадресацію `github.com/<owner>/<repo>/releases/latest` ([`fetch_by_redirect`]).
/// `fresh = true` (кнопка «Синхронізувати») додає `?t=<час>`, щоб обійти кеш CDN дзеркал.
///
/// Це окремий контур: його помилка ніколи не впливає на дзеркала й стан збірок.
pub async fn fetch_latest(client: &Client, fresh: bool) -> Result<ReleaseInfo> {
    let urls = mirrors::update_candidates();
    let request = Request {
        timeout: Duration::from_secs(15),
        bust: fresh,
        accept: Some("application/vnd.github+json"),
    };
    let primary = if urls.is_empty() {
        Err(mirrors::FetchError::Other("no update sources".to_string()))
    } else {
        mirrors::fetch_list(client, &urls, &request, parse_release).await
    };
    match primary {
        Ok((mut info, source)) => {
            info.source = source;
            Ok(info)
        }
        Err(error) => match fetch_by_redirect(client).await {
            Some(info) => Ok(info),
            None => Err(error.into_plain("launcher update")),
        },
    }
}

const REDIRECT_TIMEOUT: Duration = Duration::from_secs(8);
const ASSET_TIMEOUT: Duration = Duration::from_secs(6);

/// Клієнт без автоматичних переадресацій: потрібен сам заголовок `Location`.
fn no_redirect_client() -> Option<&'static Client> {
    static CLIENT: std::sync::OnceLock<Option<Client>> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .user_agent(format!("{}/{}", crate::constants::LAUNCHER_NAME, current_version()))
                .connect_timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        })
        .as_ref()
}

/// `Location: https://github.com/o/r/releases/tag/v0.5.0` → `v0.5.0`.
fn tag_from_location(location: &str) -> Option<String> {
    let (_, rest) = location.split_once("/releases/tag/")?;
    let tag = rest.split(['?', '#', '/']).next()?.replace("%2B", "+").replace("%2b", "+");
    let ok = !tag.is_empty()
        && tag.len() <= 64
        && tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'));
    ok.then_some(tag)
}

/// Розмір файлу релізу (HEAD; сама переадресація на CDN GitHub лімітів API не має).
/// `None` — такого файлу в релізі немає.
async fn asset_size(client: &Client, url: &str) -> Option<u64> {
    let response = client.head(url).timeout(ASSET_TIMEOUT).send().await.ok()?;
    response
        .status()
        .is_success()
        .then(|| response.content_length().unwrap_or(0))
}

/// Безлімітний запасний шлях: тег останнього релізу з переадресації `releases/latest`,
/// файли — за іменами з `.github/workflows/release.yml`. Без опису змін і SHA-256
/// (перевіряється, що завантажено справжній .exe).
async fn fetch_by_redirect(client: &Client) -> Option<ReleaseInfo> {
    let owner = crate::constants::GITHUB_OWNER;
    let repo = crate::constants::GITHUB_REPO;
    let url = format!("https://github.com/{owner}/{repo}/releases/latest");
    let response = no_redirect_client()?
        .get(&url)
        .timeout(REDIRECT_TIMEOUT)
        .send()
        .await
        .ok()?;
    if !response.status().is_redirection() {
        return None;
    }
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)?
        .to_str()
        .ok()?
        .to_string();
    let tag = tag_from_location(&location)?;
    parse_version(&tag)?;
    let base = format!("https://github.com/{owner}/{repo}/releases/download/{tag}/");
    let portable_url = format!("{base}{PORTABLE_ASSET}");
    let setup_url = format!("{base}{INSTALLER_ASSET}");
    let (portable, setup) = futures_util::future::join(
        asset_size(client, &portable_url),
        asset_size(client, &setup_url),
    )
    .await;
    Some(ReleaseInfo {
        version: clean_version(&tag),
        name: tag.clone(),
        tag,
        url: if portable.is_some() { portable_url } else { String::new() },
        size: portable.unwrap_or(0),
        setup_url: if setup.is_some() { setup_url } else { String::new() },
        setup_size: setup.unwrap_or(0),
        source: url,
        ..ReleaseInfo::default()
    })
}

/// Оновлення доступне: версія новіша за поточну **і** до релізу вже прикріплено файл для цього
/// режиму лаунчера. Тег на GitHub з'являється раніше, ніж CI збере й вивантажить .exe, — доти
/// оновлення не показуємо (ні банера, ні вікна, ні автооновлення).
pub fn is_newer(info: &ReleaseInfo) -> bool {
    let installed = std::env::current_exe().map(|exe| is_installed(&exe)).unwrap_or(false);
    available_update(info, current_version(), installed).is_some()
}

/// Чиста перевірка для [`is_newer`]: `None` — оновлень поки немає (версія не новіша або
/// потрібного файлу ще немає в релізі).
fn available_update<'a>(info: &'a ReleaseInfo, current: &str, installed: bool) -> Option<&'a ReleaseInfo> {
    let newer = match (parse_version(&info.version), parse_version(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    };
    (newer && has_mode_asset(info, installed)).then_some(info)
}

/// Є файл для поточного режиму: інсталятор для встановленої версії (поруч `uninstall.exe`),
/// портативний .exe — для портативної. Для GitHub Releases незавершені файли відсіяно ще під час
/// розбору ([`asset_ready`]); для `update.json` достатньо непорожнього посилання.
fn has_mode_asset(info: &ReleaseInfo, installed: bool) -> bool {
    let url = if installed { &info.setup_url } else { &info.url };
    url.starts_with("https://")
}

fn is_pe_file(path: &Path) -> bool {
    std::fs::File::open(path)
        .and_then(|mut file| {
            let mut header = [0u8; 2];
            std::io::Read::read_exact(&mut file, &mut header)?;
            Ok(header)
        })
        .map(|header| &header == b"MZ")
        .unwrap_or(false)
}

/// Завантажує файл оновлення з прогресом у сповіщенні й перевіряє, що це справжній .exe.
async fn download_update(
    app: &AppHandle,
    client: &Client,
    url: &str,
    size: u64,
    sha256: &str,
    target: &Path,
) -> Result<()> {
    let checksum = if sha256.is_empty() {
        Checksum::None
    } else {
        Checksum::Sha256(sha256.to_string())
    };
    let file_name = url.rsplit('/').next().unwrap_or("launcher.exe").to_string();
    let progress = Arc::new(Progress::new(app, "launcher-update", size.max(1)));
    progress.set_file(&file_name);
    let reporter = progress.clone();
    download_file(client, url, target, &checksum, &move |n| reporter.add(n)).await?;
    progress.finish();

    if !is_pe_file(target) {
        let _ = std::fs::remove_file(target);
        return fail("завантажений файл оновлення не є виконуваним .exe");
    }
    Ok(())
}

/// Безпечна назва файлу інсталятора в %TEMP% (з URL беремо лише останню частину шляху).
fn setup_file_name(url: &str, version: &str) -> String {
    let last = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("");
    let clean: String = last
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if installer_rank(&clean).is_some() && !clean.starts_with('.') {
        clean
    } else {
        let version: String = version
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
            .collect();
        format!("Terrapolis_{version}_x64-setup.exe")
    }
}

/// Встановлює оновлення: інсталятором (встановлена версія) або заміною .exe (портативна).
pub async fn install(app: &AppHandle, client: &Client, info: &ReleaseInfo) -> Result<UpdateOutcome> {
    if !is_newer(info) {
        return Ok(UpdateOutcome::UpToDate);
    }
    let exe = std::env::current_exe().ctx("не вдалося визначити шлях до .exe")?;
    if is_installed(&exe) && !info.setup_url.is_empty() {
        return install_setup(app, client, info).await;
    }
    // Портативний режим. Встановленій копії реліз без інсталятора не пропонується взагалі
    // ([`is_newer`]), тож сюди вона потрапляє лише за явного виклику з таким релізом.
    if info.url.is_empty() {
        return fail(tr(
            "У релізі немає .exe файлу — завантаж оновлення вручну з GitHub",
            "The release has no .exe file — download the update manually from GitHub",
        ));
    }
    install_portable(app, client, info, &exe).await
}

/// Встановлена версія: `terrapolis-installer.exe` → %TEMP%\terrapolis-update\ → звичайний запуск інсталятора.
/// Активний .exe лаунчер не чіпає — файли замінює сам інсталятор після нашого виходу.
async fn install_setup(app: &AppHandle, client: &Client, info: &ReleaseInfo) -> Result<UpdateOutcome> {
    status(
        app,
        &t!(
            "Завантаження інсталятора оновлення {}…",
            "Downloading the update installer {}…",
            info.version
        ),
    );
    let dir = setup_dir();
    std::fs::create_dir_all(&dir).ctx("не вдалося створити тимчасову папку для оновлення")?;
    let setup = dir.join(setup_file_name(&info.setup_url, &info.version));
    download_update(
        app,
        client,
        &info.setup_url,
        info.setup_size,
        &info.setup_sha256,
        &setup,
    )
    .await?;

    status(
        app,
        tr("Запуск інсталятора оновлення…", "Starting the update installer…"),
    );
    // Прапорці NSIS-інсталятора Tauri: /P — пасивний режим (лише смуга прогресу),
    // /R — запустити лаунчер після встановлення, /UPDATE — режим оновлення.
    std::process::Command::new(&setup)
        .args(["/P", "/R", "/UPDATE"])
        .spawn()
        .ctx(tr(
            "не вдалося запустити інсталятор оновлення",
            "failed to start the update installer",
        ))?;
    app.exit(0);
    Ok(UpdateOutcome::Restarting)
}

/// Портативна версія: новий .exe поруч, заміна перейменуванням і перезапуск.
async fn install_portable(
    app: &AppHandle,
    client: &Client,
    info: &ReleaseInfo,
    exe: &Path,
) -> Result<UpdateOutcome> {
    status(
        app,
        &t!(
            "Завантаження оновлення лаунчера {}…",
            "Downloading launcher update {}…",
            info.version
        ),
    );

    let new_exe = exe_sibling(exe, "new");
    let old_exe = exe_sibling(exe, "old");
    download_update(app, client, &info.url, info.size, &info.sha256, &new_exe).await?;

    if old_exe.exists() {
        let _ = std::fs::remove_file(&old_exe);
    }
    std::fs::rename(exe, &old_exe).ctx("не вдалося перейменувати поточний .exe")?;
    if let Err(error) = std::fs::rename(&new_exe, exe) {
        let _ = std::fs::rename(&old_exe, exe);
        return fail(format!("не вдалося підкласти новий .exe: {error}"));
    }

    status(app, tr("Перезапуск лаунчера…", "Restarting launcher…"));
    std::process::Command::new(exe)
        .spawn()
        .ctx("не вдалося перезапустити лаунчер")?;
    app.exit(0);
    Ok(UpdateOutcome::Restarting)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_release() {
        let text = r###"{"tag_name":"v0.3.0","name":"Big one","body":"## New\n- a","published_at":"2026-11-20T10:00:00Z",
            "assets":[{"name":"launcher.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.3.0/launcher.exe","size":10,"digest":"sha256:ABCDEFabcdef0123456789abcdef0123456789abcdef0123456789abcdef0123"}]}"###;
        let info = parse_release(text).unwrap();
        assert_eq!(info.version, "0.3.0");
        assert_eq!(info.notes, "## New\n- a");
        assert_eq!(info.sha256.len(), 64);
        assert!(info.url.ends_with("launcher.exe"));
    }

    #[test]
    fn required_markers_in_release_body_are_detected_and_stripped() {
        let text = r###"{"tag_name":"v0.6.0","name":"Security","body":"[REQUIRED]\n\n## Fixes\n- token leak","assets":[]}"###;
        let info = parse_release(text).unwrap();
        assert!(info.required);
        assert_eq!(info.notes, "## Fixes\n- token leak");

        let text = r###"{"tag_name":"v0.6.0","body":"## Fixes\n- a\n\n<!-- Required -->","assets":[]}"###;
        let info = parse_release(text).unwrap();
        assert!(info.required);
        assert_eq!(info.notes, "## Fixes\n- a");

        let text = r###"{"tag_name":"v0.6.0","body":"## New\n- a","assets":[]}"###;
        assert!(!parse_release(text).unwrap().required);

        let (required, notes) = take_required_marker("Optional [requirement] note");
        assert!(!required);
        assert_eq!(notes, "Optional [requirement] note");
    }

    #[test]
    fn required_flag_in_update_json() {
        let text = r#"{"version":"0.6.0","required":true,"notes":"fixes","url":"https://mirror.example/l.exe"}"#;
        let info = parse_release(text).unwrap();
        assert!(info.required);
        assert_eq!(info.notes, "fixes");

        let text = r#"{"version":"0.6.0","required":false,"notes":"fixes <!-- required -->"}"#;
        let info = parse_release(text).unwrap();
        assert!(info.required);
        assert_eq!(info.notes, "fixes");

        let text = r#"{"version":"0.6.0","notes":"fixes"}"#;
        assert!(!parse_release(text).unwrap().required);
    }

    #[test]
    fn latest_tag_from_redirect_location() {
        assert_eq!(
            tag_from_location("https://github.com/hodiw1/terrapolis/releases/tag/v0.5.0").as_deref(),
            Some("v0.5.0")
        );
        assert_eq!(
            tag_from_location("https://github.com/o/r/releases/tag/v1.2.3%2Bbuild?x=1").as_deref(),
            Some("v1.2.3+build")
        );
        // Немає релізів — GitHub веде на сторінку списку без тегу.
        assert!(tag_from_location("https://github.com/o/r/releases").is_none());
        assert!(tag_from_location("https://github.com/o/r/releases/tag/<script>").is_none());
        assert!(parse_version("v0.5.0").is_some());
    }

    #[test]
    fn parses_update_json() {
        let text = r#"{"version":"0.4","notes":"fixes","url":"https://mirror.example/launcher.exe","date":"2026-12-01"}"#;
        let info = parse_release(text).unwrap();
        assert_eq!(info.version, "0.4");
        assert_eq!(info.tag, "v0.4");
        assert!(parse_release(r#"{"hello":"world"}"#).is_err());
    }

    #[test]
    fn picks_named_installer_and_portable_assets() {
        // Порядок файлів у релізі навмисно «незручний»: запасні назви стоять першими.
        let text = r###"{"tag_name":"v0.4.0","assets":[
            {"name":"Terrapolis_0.4.0_x64-setup.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.4.0/Terrapolis_0.4.0_x64-setup.exe","size":30},
            {"name":"launcher.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.4.0/launcher.exe","size":5},
            {"name":"terrapolis-installer.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.4.0/terrapolis-installer.exe","size":20},
            {"name":"terrapolis-portable.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.4.0/terrapolis-portable.exe","size":10}]}"###;
        let info = parse_release(text).unwrap();
        assert!(info.url.ends_with("/terrapolis-portable.exe"));
        assert_eq!(info.size, 10);
        assert!(info.setup_url.ends_with("/terrapolis-installer.exe"));
        assert_eq!(info.setup_size, 20);
        assert_eq!(
            setup_file_name(&info.setup_url, &info.version),
            "terrapolis-installer.exe"
        );
        // Інсталятор ніколи не вважається портативною версією і навпаки.
        assert_eq!(portable_rank("terrapolis-installer.exe"), None);
        assert_eq!(installer_rank("terrapolis-portable.exe"), None);
    }

    #[test]
    fn update_waits_until_ci_attaches_the_exe() {
        let release = |assets: &str| parse_release(&format!(r#"{{"tag_name":"v0.7.0","assets":[{assets}]}}"#)).unwrap();
        let sums = r#"{"name":"SHA256SUMS.txt","browser_download_url":"https://github.com/o/r/releases/download/v0.7.0/SHA256SUMS.txt","size":200,"state":"uploaded"}"#;
        let portable = r#"{"name":"terrapolis-portable.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.7.0/terrapolis-portable.exe","size":10,"state":"uploaded"}"#;
        let setup = r#"{"name":"terrapolis-installer.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.7.0/terrapolis-installer.exe","size":20,"state":"uploaded"}"#;
        let uploading = r#"{"name":"terrapolis-installer.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.7.0/terrapolis-installer.exe","size":20,"state":"open"}"#;
        let empty = r#"{"name":"terrapolis-portable.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.7.0/terrapolis-portable.exe","size":0}"#;

        // Тег уже є, а збірка в CI триває: файлів немає, лише SHA256SUMS або файл ще вивантажується.
        for assets in [String::new(), sums.to_string(), format!("{sums},{uploading},{empty}")] {
            let info = release(&assets);
            assert!(available_update(&info, "0.6.1", false).is_none(), "portable: {assets}");
            assert!(available_update(&info, "0.6.1", true).is_none(), "installed: {assets}");
        }

        // Портативний файл з'явився: портативна версія бачить оновлення, встановлена — ще ні.
        let info = release(&format!("{sums},{portable}"));
        assert_eq!(available_update(&info, "0.6.1", false).map(|i| i.version.as_str()), Some("0.7.0"));
        assert!(available_update(&info, "0.6.1", true).is_none());

        // Обидва файли готові — оновлення бачать обидва режими, але не ті, хто вже на 0.7.0.
        let info = release(&format!("{sums},{portable},{setup}"));
        assert!(available_update(&info, "0.6.1", false).is_some());
        assert!(available_update(&info, "0.6.1", true).is_some());
        assert!(available_update(&info, "0.7.0", true).is_none());
    }

    #[test]
    fn update_json_needs_a_download_url_for_the_mode() {
        let info = parse_release(r#"{"version":"0.7.0","url":"https://mirror.example/terrapolis-portable.exe"}"#).unwrap();
        assert!(available_update(&info, "0.6.1", false).is_some());
        assert!(available_update(&info, "0.6.1", true).is_none());
        let info = parse_release(r#"{"version":"0.7.0","installer_url":"https://mirror.example/terrapolis-installer.exe","url":""}"#).unwrap();
        assert!(available_update(&info, "0.6.1", true).is_some());
        assert!(available_update(&info, "0.6.1", false).is_none());
    }

    #[test]
    fn falls_back_to_legacy_asset_names() {
        let text = r###"{"tag_name":"v0.4.0","assets":[
            {"name":"launcher.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.4.0/launcher.exe","size":5},
            {"name":"Terrapolis.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.4.0/Terrapolis.exe","size":10},
            {"name":"Terrapolis_0.4.0_x64-setup.exe","browser_download_url":"https://github.com/o/r/releases/download/v0.4.0/Terrapolis_0.4.0_x64-setup.exe","size":20}]}"###;
        let info = parse_release(text).unwrap();
        assert!(info.url.ends_with("/Terrapolis.exe"));
        assert!(info.setup_url.ends_with("-setup.exe"));
        assert_eq!(
            setup_file_name(&info.setup_url, &info.version),
            "Terrapolis_0.4.0_x64-setup.exe"
        );
        assert_eq!(
            setup_file_name("https://x.example/dl?id=1", "0.4.0"),
            "Terrapolis_0.4.0_x64-setup.exe"
        );
    }
}
