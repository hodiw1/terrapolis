//! Миттєві скіни при вході у світ.
//!
//! CustomSkinLoader (CSL) за замовчуванням по черзі опитує багато серверів уже після входу у
//! світ. Перед стартом гри лаунчер:
//! 1. генерує/оновлює `CustomSkinLoader/CustomSkinLoader.json` у папці збірки (саме там CSL
//!    шукає конфіг): локальний кеш `LocalSkin` першим, далі лише швидкі джерела (Ely.by,
//!    LittleSkin, Mojang), більший пул потоків, коротші таймаути й локальний кеш профілів;
//! 2. кладе скін активного ніка в `LocalSkin/skins/<нік>.png` — CSL бере його з диска
//!    в першу ж секунду, без мережі;
//! 3. у фоні (не блокуючи запуск) підтягує скіни друзів, які зараз у грі, у дисковий кеш
//!    текстур лаунчера (`<root>/skin-cache/`) і в `LocalSkin` збірки.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use reqwest::Client;
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Manager, State};

use crate::commands::{load_ctx, png_size};
use crate::config::{validate_nickname, Config, Profile};
use crate::error::Result;
use crate::paths::Paths;
use crate::state::AppState;

pub const CSL_DIR: &str = "CustomSkinLoader";
const CSL_FILE: &str = "CustomSkinLoader.json";
/// Список скінів друзів, які лаунчер поклав у `LocalSkin` (щоб прибирати застарілі).
const PREFETCH_LIST: &str = ".terrapolis-prefetched.json";
const MAX_SKIN_BYTES: usize = 1024 * 1024;
/// Скін у кеші лаунчера вважається свіжим стільки часу.
const FRESH: Duration = Duration::from_secs(12 * 3600);
/// «Скіна немає» пам'ятаємо коротше — гравець міг щойно його завантажити.
const MISSING_TTL: Duration = Duration::from_secs(3 * 3600);
const FETCH_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_FRIENDS: usize = 16;

/// Ely.by віддає PNG скіна за ніком напряму (без ліцензії Mojang).
const ELY_SKIN_URL: &str = "https://skinsystem.ely.by/skins/";

/// Джерела CSL у порядку пріоритету: диск → найшвидші сервери.
pub fn fast_loadlist() -> Vec<Value> {
    vec![
        json!({
            "name": "LocalSkin",
            "type": "Legacy",
            "checkPNG": false,
            "skin": "LocalSkin/skins/{USERNAME}.png",
            "model": "auto",
            "cape": "LocalSkin/capes/{USERNAME}.png",
            "elytra": "LocalSkin/elytras/{USERNAME}.png"
        }),
        json!({ "name": "ElyBy", "type": "ElyByAPI", "root": "https://skinsystem.ely.by/textures/" }),
        json!({ "name": "LittleSkin", "type": "CustomSkinAPI", "root": "https://littleskin.cn/csl/" }),
        json!({
            "name": "Mojang",
            "type": "MojangAPI",
            "apiRoot": "https://api.mojang.com/",
            "sessionRoot": "https://sessionserver.mojang.com/"
        }),
    ]
}

/// Пул потоків CSL: паралельне завантаження скінів, але без перевантаження слабких ПК.
pub fn optimal_threads() -> u64 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u64)
        .unwrap_or(4)
        .clamp(4, 8)
}

/// Оптимізований конфіг CSL. Наявний конфіг гравця не викидається: його власні джерела
/// лишаються в списку (після швидких), а невідомі поля — як були.
pub fn optimized_config(existing: Option<&Value>) -> Value {
    let mut root: Map<String, Value> = existing.and_then(Value::as_object).cloned().unwrap_or_default();
    let ours = fast_loadlist();
    let our_names: Vec<String> = ours
        .iter()
        .filter_map(|entry| entry["name"].as_str().map(str::to_lowercase))
        .collect();
    let mut loadlist = ours;
    if let Some(Value::Array(old)) = root.get("loadlist") {
        for entry in old {
            let name = entry.get("name").and_then(Value::as_str).unwrap_or_default().to_lowercase();
            if entry.is_object() && !name.is_empty() && !our_names.contains(&name) {
                loadlist.push(entry.clone());
            }
        }
    }
    root.insert("loadlist".into(), Value::Array(loadlist));
    root.insert("enableDynamicSkull".into(), json!(true));
    root.insert("enableTransparentSkin".into(), json!(true));
    root.insert("enableLocalProfileCache".into(), json!(true));
    root.insert("forceLoadAllTextures".into(), json!(true));
    root.insert("threadPoolSize".into(), json!(optimal_threads()));
    root.insert("retryTime".into(), json!(1));
    // Поля таймаутів є в новіших CSL; старіші версії невідомі поля просто ігнорують.
    root.insert("httpConnectTimeout".into(), json!(3000));
    root.insert("httpReadTimeout".into(), json!(5000));
    Value::Object(root)
}

/// Скін — справжній PNG 64×64 або 64×32: підпис, розмір із заголовка і повне декодування.
pub fn is_skin_png(bytes: &[u8]) -> bool {
    matches!(png_size(bytes), Some((64, 64 | 32))) && decodes_as_png(bytes)
}

/// Скін, уже збережений у профілі. Старі версії лаунчера приймали й HD (128×128 / 128×64) —
/// такі файли лишаються робочими, але нові завантажуються лише у стандартному розмірі.
pub fn is_saved_skin(bytes: &[u8]) -> bool {
    is_skin_png(bytes) || (matches!(png_size(bytes), Some((128, 128 | 64))) && decodes_as_png(bytes))
}

/// Розмір перевірено за заголовком ДО декодування, а декодер додатково обмежено
/// пам'яттю, тож маленький файл не розгорнеться в гігабайти.
fn decodes_as_png(bytes: &[u8]) -> bool {
    if bytes.len() > MAX_SKIN_BYTES {
        return false;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(128);
    limits.max_image_height = Some(128);
    limits.max_alloc = Some(4 * 1024 * 1024);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    reader.limits(limits);
    reader.decode().is_ok()
}

/// Тіло відповіді не більше за `MAX_SKIN_BYTES` (Content-Length може бракувати або брехати).
async fn read_limited(mut response: reqwest::Response) -> Option<Vec<u8>> {
    if response.content_length().is_some_and(|len| len > MAX_SKIN_BYTES as u64) {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > MAX_SKIN_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

async fn saved_skin(path: &Path) -> Option<Vec<u8>> {
    let size = tokio::fs::metadata(path).await.ok()?.len();
    if size > MAX_SKIN_BYTES as u64 {
        return None;
    }
    tokio::fs::read(path).await.ok().filter(|bytes| is_saved_skin(bytes))
}

/// Збережений скін профілю; пошкоджений чи підмінений файл — як відсутній.
pub async fn profile_skin(paths: &Paths, profile_id: &str) -> Option<Vec<u8>> {
    saved_skin(&paths.skin_file(profile_id)).await
}

/// У збірці є увімкнений CustomSkinLoader.
pub fn has_skin_mod(game_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(game_dir.join("mods")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        name.ends_with(".jar") && name.replace(['-', '_', ' '], "").contains("customskinloader")
    })
}

fn local_skins(game_dir: &Path) -> PathBuf {
    game_dir.join(CSL_DIR).join("LocalSkin").join("skins")
}

/// Пише конфіг CSL, якщо його ще немає (завжди) або якщо ввімкнено оптимізацію (злиття з
/// наявним). Повертає `true`, якщо файл змінено. Пошкоджений JSON гравця не перезаписується.
pub fn write_config(game_dir: &Path, optimize: bool) -> Result<bool> {
    let dir = game_dir.join(CSL_DIR);
    let file = dir.join(CSL_FILE);
    let existing = match std::fs::read_to_string(&file) {
        Ok(text) => {
            if !optimize {
                return Ok(false);
            }
            match serde_json::from_str::<Value>(&text) {
                Ok(value) if value.is_object() => Some(value),
                _ => return Ok(false),
            }
        }
        Err(_) => None,
    };
    let next = optimized_config(existing.as_ref());
    if existing.as_ref() == Some(&next) {
        return Ok(false);
    }
    std::fs::create_dir_all(&dir)?;
    let temp = dir.join(format!("{CSL_FILE}.tmp"));
    std::fs::write(&temp, serde_json::to_vec_pretty(&next)?)?;
    std::fs::rename(&temp, &file)?;
    Ok(true)
}

fn cache_dir(paths: &Paths) -> PathBuf {
    paths.root.join("skin-cache")
}

fn cache_file(paths: &Paths, nickname: &str) -> PathBuf {
    cache_dir(paths).join(format!("{}.png", nickname.to_ascii_lowercase()))
}

fn missing_marker(paths: &Paths, nickname: &str) -> PathBuf {
    cache_dir(paths).join(format!("{}.none", nickname.to_ascii_lowercase()))
}

fn age(path: &Path) -> Option<Duration> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(SystemTime::now().duration_since(modified).unwrap_or_default())
}

/// Скін активного ніка: у `LocalSkin` збірки (CSL бере його з диска миттєво) і в кеш текстур
/// лаунчера. Без власного скіна файл прибирається — тоді CSL шукає нік на серверах.
pub async fn place_own_skin(paths: &Paths, game_dir: &Path, profile: &Profile) {
    let target_dir = local_skins(game_dir);
    let target = target_dir.join(format!("{}.png", profile.nickname));
    let skin = if profile.has_skin { profile_skin(paths, &profile.id).await } else { None };
    if let Some(bytes) = skin {
        if tokio::fs::create_dir_all(&target_dir).await.is_ok() {
            let _ = tokio::fs::write(&target, &bytes).await;
        }
        if tokio::fs::create_dir_all(cache_dir(paths)).await.is_ok() {
            let _ = tokio::fs::write(cache_file(paths, &profile.nickname), &bytes).await;
            let _ = tokio::fs::remove_file(missing_marker(paths, &profile.nickname)).await;
        }
    } else if target.is_file() {
        let _ = tokio::fs::remove_file(&target).await;
    }
}

/// Підготовка скінів перед запуском: конфіг CSL (якщо мод є у збірці) і власний скін.
pub async fn prepare(paths: &Paths, game_dir: &Path, profile: &Profile, optimize: bool) {
    let dir = game_dir.to_path_buf();
    let has_mod = tokio::task::spawn_blocking({
        let dir = dir.clone();
        move || has_skin_mod(&dir)
    })
    .await
    .unwrap_or(false);
    if has_mod {
        let result = tokio::task::spawn_blocking(move || write_config(&dir, optimize)).await;
        if let Ok(Err(error)) = result {
            eprintln!("CustomSkinLoader config: {}", error.0);
        }
    }
    place_own_skin(paths, game_dir, profile).await;
}

/// Скін за ніком: скін власного профілю → свіжий кеш лаунчера → Ely.by. Мережеві збої не є
/// помилкою: тоді повертається застарілий кеш (якщо є) або `None`.
pub async fn cached_skin(client: &Client, paths: &Paths, config: &Config, nickname: &str) -> Option<Vec<u8>> {
    validate_nickname(nickname).ok()?;
    if let Some(profile) = config
        .profiles
        .iter()
        .find(|p| p.has_skin && p.nickname.eq_ignore_ascii_case(nickname))
    {
        if let Some(bytes) = profile_skin(paths, &profile.id).await {
            return Some(bytes);
        }
    }
    let file = cache_file(paths, nickname);
    let stale = saved_skin(&file).await;
    if stale.is_some() && age(&file).is_some_and(|a| a < FRESH) {
        return stale;
    }
    let marker = missing_marker(paths, nickname);
    if stale.is_none() && age(&marker).is_some_and(|a| a < MISSING_TTL) {
        return None;
    }
    let response = client
        .get(format!("{ELY_SKIN_URL}{nickname}.png"))
        .timeout(FETCH_TIMEOUT)
        .send()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(_) => return stale,
    };
    let status = response.status();
    if status.is_success() {
        if let Some(bytes) = read_limited(response).await {
            if is_skin_png(&bytes) {
                let _ = tokio::fs::create_dir_all(cache_dir(paths)).await;
                let _ = tokio::fs::write(&file, &bytes).await;
                let _ = tokio::fs::remove_file(&marker).await;
                return Some(bytes);
            }
        }
        return stale;
    }
    if status.as_u16() == 404 || status.as_u16() == 204 {
        let _ = tokio::fs::create_dir_all(cache_dir(paths)).await;
        let _ = tokio::fs::write(&marker, b"").await;
        let _ = tokio::fs::remove_file(&file).await;
        return None;
    }
    stale
}

/// Ніки друзів, які зараз у грі (з `social_snapshot`).
pub fn playing_friends(snapshot: &Value, own: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for friend in snapshot.get("friends").and_then(Value::as_array).into_iter().flatten() {
        if friend.get("status").and_then(Value::as_str) != Some("playing") {
            continue;
        }
        let Some(nick) = friend.get("character").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if validate_nickname(nick).is_err()
            || nick.eq_ignore_ascii_case(own)
            || out.iter().any(|n| n.eq_ignore_ascii_case(nick))
        {
            continue;
        }
        out.push(nick.to_string());
        if out.len() >= MAX_FRIENDS {
            break;
        }
    }
    out
}

/// Кладе скіни друзів у `LocalSkin` збірки й прибирає ті, що лаунчер поклав раніше для
/// друзів, яких зараз немає (власний нік не чіпається ніколи).
pub fn apply_prefetched(game_dir: &Path, own: &str, skins: &[(String, Vec<u8>)]) -> Result<()> {
    let dir = local_skins(game_dir);
    std::fs::create_dir_all(&dir)?;
    let list = dir.join(PREFETCH_LIST);
    let previous: Vec<String> = std::fs::read_to_string(&list)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let current: Vec<String> = skins.iter().map(|(nick, _)| nick.clone()).collect();
    for old in previous {
        if validate_nickname(&old).is_ok()
            && !old.eq_ignore_ascii_case(own)
            && !current.iter().any(|n| n.eq_ignore_ascii_case(&old))
        {
            let _ = std::fs::remove_file(dir.join(format!("{old}.png")));
        }
    }
    for (nick, bytes) in skins {
        if !nick.eq_ignore_ascii_case(own) {
            std::fs::write(dir.join(format!("{nick}.png")), bytes)?;
        }
    }
    std::fs::write(&list, serde_json::to_vec(&current)?)?;
    Ok(())
}

/// Фоновий pre-warm скінів друзів (запуск гри не чекає на нього).
pub fn spawn_prewarm(app: &AppHandle, game_dir: PathBuf, own: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Ok((config, paths)) = load_ctx(&app).await else { return };
        let Some(auth) = config.online_account() else { return };
        let state = app.state::<AppState>();
        let client = state.client.clone();
        let Ok(snapshot) = crate::social::rpc_as(&client, &auth, "social_snapshot", json!({})).await else {
            return;
        };
        let friends = playing_friends(&snapshot, &own);
        let jobs = friends.iter().map(|nick| {
            let (client, paths, config) = (&client, &paths, &config);
            async move { cached_skin(client, paths, config, nick).await.map(|bytes| (nick.clone(), bytes)) }
        });
        let skins: Vec<(String, Vec<u8>)> = futures_util::future::join_all(jobs).await.into_iter().flatten().collect();
        let _ = tokio::task::spawn_blocking(move || apply_prefetched(&game_dir, &own, &skins)).await;
    });
}

/// Скін гравця за ніком для інтерфейсу (голови друзів, прев'ю): кеш текстур лаунчера.
#[tauri::command]
pub async fn nickname_skin(app: AppHandle, state: State<'_, AppState>, nickname: String) -> Result<Option<Vec<u8>>> {
    let (config, paths) = load_ctx(&app).await?;
    Ok(cached_skin(&state.client, &paths, &config, nickname.trim()).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tp-skins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(w, h, image::Rgba([90, 120, 200, 255]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn fresh_config_puts_local_cache_and_fast_sources_first() {
        let config = optimized_config(None);
        let names: Vec<&str> = config["loadlist"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["LocalSkin", "ElyBy", "LittleSkin", "Mojang"]);
        assert_eq!(config["enableDynamicSkull"], json!(true));
        assert_eq!(config["enableTransparentSkin"], json!(true));
        assert_eq!(config["enableLocalProfileCache"], json!(true));
        assert!(config["threadPoolSize"].as_u64().unwrap() >= 4);
        assert!(config["httpConnectTimeout"].as_u64().unwrap() <= 3000);
    }

    #[test]
    fn existing_config_keeps_player_sources_and_fields() {
        let existing = json!({
            "version": "14.20",
            "enableCape": false,
            "threadPoolSize": 1,
            "loadlist": [
                {"name": "Mojang", "type": "MojangAPI"},
                {"name": "MyServer", "type": "CustomSkinAPI", "root": "https://skins.example.org/csl/"},
                {"name": "GlitchlessGames", "type": "GlitchlessAPI"}
            ]
        });
        let merged = optimized_config(Some(&existing));
        let names: Vec<&str> = merged["loadlist"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["LocalSkin", "ElyBy", "LittleSkin", "Mojang", "MyServer", "GlitchlessGames"]);
        assert_eq!(merged["version"], json!("14.20"));
        assert_eq!(merged["enableCape"], json!(false));
        assert!(merged["threadPoolSize"].as_u64().unwrap() >= 4);
        // Повторне злиття нічого не змінює.
        assert_eq!(optimized_config(Some(&merged)), merged);
    }

    #[test]
    fn config_file_is_written_only_when_allowed() {
        let game = temp_dir("csl");
        // Немає конфігу → пишемо завжди (навіть без оптимізації).
        assert!(write_config(&game, false).unwrap());
        let file = game.join(CSL_DIR).join(CSL_FILE);
        assert!(file.is_file());
        // Уже оптимізований → без змін.
        assert!(!write_config(&game, true).unwrap());
        // Власний конфіг гравця + оптимізацію вимкнено → не чіпаємо.
        std::fs::write(&file, r#"{"loadlist":[],"threadPoolSize":2}"#).unwrap();
        assert!(!write_config(&game, false).unwrap());
        assert!(std::fs::read_to_string(&file).unwrap().contains("\"threadPoolSize\":2"));
        // Пошкоджений JSON не перезаписуємо навіть з оптимізацією.
        std::fs::write(&file, "{ broken").unwrap();
        assert!(!write_config(&game, true).unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ broken");
        let _ = std::fs::remove_dir_all(&game);
    }

    #[test]
    fn skin_mod_detection_and_png_check() {
        let game = temp_dir("mod");
        assert!(!has_skin_mod(&game));
        std::fs::create_dir_all(game.join("mods")).unwrap();
        std::fs::write(game.join("mods").join("CustomSkinLoader_Fabric-14.20.jar"), b"").unwrap();
        assert!(has_skin_mod(&game));
        assert!(is_skin_png(&png(64, 64)) && is_skin_png(&png(64, 32)));
        for (w, h) in [(32, 32), (64, 128), (32, 64), (128, 128), (128, 64), (2048, 2048)] {
            assert!(!is_skin_png(&png(w, h)), "{w}x{h}");
        }
        // Старий HD-скін профілю лишається робочим, але новий такий не завантажити.
        assert!(is_saved_skin(&png(128, 128)) && is_saved_skin(&png(64, 64)) && !is_saved_skin(&png(256, 256)));
        assert!(!is_skin_png(b"not a png"));
        // Правильний заголовок без даних, обрізаний файл і розмір, підмінений у заголовку.
        let good = png(64, 64);
        assert!(!is_skin_png(&good[..33]) && !is_skin_png(&good[..good.len() / 2]));
        let mut lying = png(512, 512);
        lying[16..24].copy_from_slice(&[0, 0, 0, 64, 0, 0, 0, 64]);
        assert!(!is_skin_png(&lying));
        let mut huge = good;
        huge.resize(MAX_SKIN_BYTES + 1, 0);
        assert!(!is_skin_png(&huge));
        let _ = std::fs::remove_dir_all(&game);
    }

    #[test]
    fn friends_are_prefetched_and_stale_ones_removed() {
        let snapshot = json!({"friends": [
            {"status": "playing", "character": "Alex_UA"},
            {"status": "online", "character": ""},
            {"status": "playing", "character": "Steve"},
            {"status": "playing", "character": "steve"},
            {"status": "playing", "character": "bad nick!"},
            {"status": "playing", "character": "Me"}
        ]});
        assert_eq!(playing_friends(&snapshot, "me"), ["Alex_UA", "Steve"]);
        assert!(playing_friends(&Value::Null, "me").is_empty());

        let game = temp_dir("prefetch");
        let dir = local_skins(&game);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Me.png"), png(64, 64)).unwrap();
        apply_prefetched(&game, "Me", &[("Alex_UA".into(), png(64, 64)), ("Steve".into(), png(64, 64))]).unwrap();
        assert!(dir.join("Alex_UA.png").is_file() && dir.join("Steve.png").is_file());
        // Steve вийшов з гри — його скін прибрано, власний скін лишився.
        apply_prefetched(&game, "Me", &[("Alex_UA".into(), png(64, 64))]).unwrap();
        assert!(!dir.join("Steve.png").exists());
        assert!(dir.join("Alex_UA.png").is_file() && dir.join("Me.png").is_file());
        let _ = std::fs::remove_dir_all(&game);
    }

    #[tokio::test]
    async fn own_skin_goes_to_local_skin_and_launcher_cache() {
        let root = temp_dir("own");
        let paths = Paths::build(root.clone(), root.clone());
        let game = root.join("instances").join("pack");
        let profile = Profile { id: "p1".into(), nickname: "Steve_UA".into(), has_skin: true };
        std::fs::create_dir_all(paths.skins()).unwrap();
        std::fs::write(paths.skin_file("p1"), png(64, 64)).unwrap();
        place_own_skin(&paths, &game, &profile).await;
        assert!(local_skins(&game).join("Steve_UA.png").is_file());
        assert!(cache_file(&paths, "Steve_UA").is_file());
        // Скін скинули — у збірці файла більше немає (CSL шукатиме нік на серверах).
        place_own_skin(&paths, &game, &Profile { has_skin: false, ..profile }).await;
        assert!(!local_skins(&game).join("Steve_UA.png").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
