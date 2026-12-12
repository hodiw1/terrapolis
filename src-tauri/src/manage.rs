//! Керування збіркою у стилі TLauncher, але нативно: одиночні світи (`saves/*/level.dat`) і їх
//! резервні копії, галерея скріншотів із кешем мініатюр, консоль гри (хвіст журналу процесу),
//! швидкі папки й безпечне очищення конфігів/кешу без видалення світів.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::custom::base64;
use crate::error::{fail, Result};
use crate::i18n::tr;
use crate::nbt::{self, Tag};

/// Підпапки, які можна відкрити кнопками «Швидкий доступ».
pub const QUICK_FOLDERS: [&str; 9] = [
    "mods",
    "config",
    "resourcepacks",
    "shaderpacks",
    "saves",
    "logs",
    "screenshots",
    "crash-reports",
    "backups",
];

const MAX_WORLDS: usize = 300;
const MAX_SHOTS: usize = 400;
const MAX_ICON: u64 = 256 * 1024;
const MAX_FULL_SHOT: u64 = 40 * 1024 * 1024;
const THUMB_W: u32 = 360;
const THUMB_H: u32 = 220;
/// Найбільший шматок журналу гри за один запит консолі.
const LOG_CHUNK: u64 = 512 * 1024;
/// Перше відкриття консолі: показуємо лише хвіст великого журналу.
const LOG_TAIL: u64 = 256 * 1024;

/// Ім'я теки/файлу всередині відомої папки: без шляхів, `..` і службових імен.
pub fn check_entry_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && !name.contains(['/', '\\', ':', '\0', '<', '>', '"', '|', '?', '*'])
        && name != "."
        && name != ".."
        && !name.ends_with([' ', '.'])
        && !crate::mods::is_reserved_name(name);
    if ok {
        Ok(())
    } else {
        fail(tr("Некоректне ім'я", "Invalid name"))
    }
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn dir_size(path: &Path, depth: usize) -> u64 {
    if depth > 32 {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            total += dir_size(&entry.path(), depth + 1);
        } else if let Ok(meta) = entry.metadata() {
            total += meta.len();
        }
    }
    total
}

// ───────────────────────────── світи ─────────────────────────────

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct WorldInfo {
    /// Ім'я теки в `saves/`.
    pub folder: String,
    /// Назва світу з `level.dat` (або ім'я теки).
    pub name: String,
    /// survival | creative | adventure | spectator | hardcore | ""
    pub game_mode: String,
    /// Мілісекунди Unix (0 — невідомо).
    pub last_played: i64,
    pub size_bytes: u64,
    /// Версія гри, у якій світ збережено востаннє.
    pub version: String,
    pub cheats: bool,
    /// `data:image/png;base64,…` з `icon.png` світу.
    pub icon: String,
    /// `level.dat` не прочитався — світ, імовірно, пошкоджений.
    pub broken: bool,
}

fn game_mode_name(mode: i64, hardcore: bool) -> &'static str {
    if hardcore {
        return "hardcore";
    }
    match mode {
        0 => "survival",
        1 => "creative",
        2 => "adventure",
        3 => "spectator",
        _ => "",
    }
}

/// Відомості про світ із вмісту `level.dat`.
pub fn parse_level(folder: &str, bytes: &[u8]) -> Result<WorldInfo> {
    let (_, root) = nbt::read_any(bytes)?;
    let data = root.get("Data").unwrap_or(&root);
    let hardcore = data.get("hardcore").and_then(Tag::as_i64).unwrap_or(0) != 0;
    let mode = data.get("GameType").and_then(Tag::as_i64).unwrap_or(-1);
    let name = data
        .get("LevelName")
        .and_then(Tag::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(folder);
    Ok(WorldInfo {
        folder: folder.to_string(),
        name: name.chars().take(80).collect(),
        game_mode: game_mode_name(mode, hardcore).to_string(),
        last_played: data.get("LastPlayed").and_then(Tag::as_i64).unwrap_or(0),
        version: data
            .get("Version")
            .and_then(|v| v.get("Name"))
            .and_then(Tag::as_str)
            .unwrap_or_default()
            .chars()
            .take(40)
            .collect(),
        cheats: data.get("allowCommands").and_then(Tag::as_i64).unwrap_or(0) != 0,
        ..WorldInfo::default()
    })
}

fn world_info(dir: &Path, folder: &str) -> WorldInfo {
    let level = dir.join("level.dat");
    let mut info = std::fs::read(&level)
        .ok()
        .and_then(|bytes| parse_level(folder, &bytes).ok())
        .unwrap_or_else(|| WorldInfo {
            folder: folder.to_string(),
            name: folder.to_string(),
            broken: true,
            ..WorldInfo::default()
        });
    if info.last_played == 0 {
        info.last_played = std::fs::metadata(&level).map(|m| mtime_ms(&m)).unwrap_or(0);
    }
    info.size_bytes = dir_size(dir, 0);
    let icon = dir.join("icon.png");
    if std::fs::metadata(&icon).map(|m| m.len() <= MAX_ICON).unwrap_or(false) {
        if let Ok(bytes) = std::fs::read(&icon) {
            if bytes.starts_with(b"\x89PNG") {
                info.icon = format!("data:image/png;base64,{}", base64(&bytes));
            }
        }
    }
    info
}

/// Одиночні світи збірки — від останнього входу.
pub fn list_worlds(game_dir: &Path) -> Vec<WorldInfo> {
    let saves = game_dir.join("saves");
    let Ok(entries) = std::fs::read_dir(&saves) else {
        return Vec::new();
    };
    let mut out: Vec<WorldInfo> = entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter(|e| e.path().join("level.dat").is_file())
        .take(MAX_WORLDS)
        .map(|e| world_info(&e.path(), &e.file_name().to_string_lossy()))
        .collect();
    out.sort_by(|a, b| b.last_played.cmp(&a.last_played).then_with(|| a.name.cmp(&b.name)));
    out
}

pub fn world_dir(game_dir: &Path, folder: &str) -> Result<PathBuf> {
    check_entry_name(folder)?;
    let dir = game_dir.join("saves").join(folder);
    if !dir.join("level.dat").is_file() {
        return fail(tr("Світ не знайдено", "World not found"));
    }
    Ok(dir)
}

/// `2026-12-11_10-15-00` для імен файлів.
fn stamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    crate::social::iso_utc(secs).trim_end_matches('Z').replace('T', "_").replace(':', "-")
}

fn safe_file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') { c } else { '_' })
        .take(60)
        .collect();
    let stem = stem.trim().trim_matches('.').to_string();
    if stem.is_empty() {
        "world".to_string()
    } else {
        stem
    }
}

fn zip_dir(zip: &mut zip::ZipWriter<std::fs::File>, root: &Path, dir: &Path, prefix: &str, depth: usize) -> Result<usize> {
    use zip::write::SimpleFileOptions;
    if depth > 32 {
        return Ok(0);
    }
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    let mut count = 0;
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        let name = format!("{prefix}/{rel}");
        if kind.is_dir() {
            zip.add_directory(name + "/", options)?;
            count += zip_dir(zip, root, &path, prefix, depth + 1)?;
        } else {
            // session.lock гра тримає відкритим — він не потрібен для відновлення світу.
            if entry.file_name() == "session.lock" {
                continue;
            }
            let mut file = match std::fs::File::open(&path) {
                Ok(file) => file,
                Err(_) => continue,
            };
            zip.start_file(name, options)?;
            std::io::copy(&mut file, zip)?;
            count += 1;
        }
    }
    Ok(count)
}

#[derive(Serialize)]
pub struct BackupReport {
    pub path: String,
    pub files: usize,
    pub size_bytes: u64,
}

/// Резервна копія світу: `backups/<назва>_<дата>.zip` у папці збірки.
pub fn backup_world(game_dir: &Path, folder: &str) -> Result<BackupReport> {
    let dir = world_dir(game_dir, folder)?;
    let backups = game_dir.join("backups");
    std::fs::create_dir_all(&backups)?;
    let target = backups.join(format!("{}_{}.zip", safe_file_stem(folder), stamp()));
    let temp = target.with_extension("zip.tmp");
    let result = (|| -> Result<usize> {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&temp)?);
        let files = zip_dir(&mut zip, &dir, &dir, &safe_file_stem(folder), 0)?;
        zip.finish()?.flush()?;
        Ok(files)
    })();
    let files = match result {
        Ok(files) => files,
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            return Err(error);
        }
    };
    std::fs::rename(&temp, &target)?;
    Ok(BackupReport {
        size_bytes: std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0),
        path: target.to_string_lossy().to_string(),
        files,
    })
}

// ───────────────────────────── скріншоти ─────────────────────────────

#[derive(Serialize, Clone, Debug)]
pub struct Screenshot {
    pub name: String,
    pub size_bytes: u64,
    pub modified: i64,
}

fn is_image(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg")
}

pub fn list_screenshots(game_dir: &Path) -> Vec<Screenshot> {
    let Ok(entries) = std::fs::read_dir(game_dir.join("screenshots")) else {
        return Vec::new();
    };
    let mut out: Vec<Screenshot> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let meta = entry.metadata().ok()?;
            (meta.is_file() && is_image(&name)).then(|| Screenshot {
                size_bytes: meta.len(),
                modified: mtime_ms(&meta),
                name,
            })
        })
        .collect();
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.name.cmp(&a.name)));
    out.truncate(MAX_SHOTS);
    out
}

pub fn screenshot_path(game_dir: &Path, name: &str) -> Result<PathBuf> {
    check_entry_name(name)?;
    if !is_image(name) {
        return fail(tr("Це не зображення", "Not an image"));
    }
    let path = game_dir.join("screenshots").join(name);
    if !path.is_file() {
        return fail(tr("Скріншот не знайдено", "Screenshot not found"));
    }
    Ok(path)
}

/// Мініатюра JPEG із дискового кешу (`.launcher/thumbs/`): ключ — ім'я, розмір і час зміни.
pub fn screenshot_thumb(game_dir: &Path, name: &str) -> Result<String> {
    let path = screenshot_path(game_dir, name)?;
    let meta = std::fs::metadata(&path)?;
    let key = hex::encode(md5::compute(format!("{name}|{}|{}", meta.len(), mtime_ms(&meta))).0);
    let thumbs = game_dir.join(".launcher").join("thumbs");
    let cached = thumbs.join(format!("{key}.jpg"));
    if let Ok(bytes) = std::fs::read(&cached) {
        return Ok(format!("data:image/jpeg;base64,{}", base64(&bytes)));
    }
    let image = image::ImageReader::open(&path)?.with_guessed_format()?.decode()?;
    let small = image.thumbnail(THUMB_W, THUMB_H).to_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 82).encode_image(&small)?;
    if std::fs::create_dir_all(&thumbs).is_ok() {
        let _ = std::fs::write(&cached, &bytes);
    }
    Ok(format!("data:image/jpeg;base64,{}", base64(&bytes)))
}

/// Повне зображення для перегляду на весь екран і копіювання в буфер обміну.
pub fn screenshot_full(game_dir: &Path, name: &str) -> Result<String> {
    let path = screenshot_path(game_dir, name)?;
    if std::fs::metadata(&path)?.len() > MAX_FULL_SHOT {
        return fail(tr("Скріншот завеликий", "The screenshot is too large"));
    }
    let bytes = std::fs::read(&path)?;
    let mime = if bytes.starts_with(b"\x89PNG") { "image/png" } else { "image/jpeg" };
    Ok(format!("data:{mime};base64,{}", base64(&bytes)))
}

/// Мініатюри видалених чи змінених скріншотів більше не потрібні.
pub fn prune_thumbs(game_dir: &Path, keep: usize) {
    let thumbs = game_dir.join(".launcher").join("thumbs");
    let Ok(entries) = std::fs::read_dir(&thumbs) else { return };
    let mut files: Vec<(i64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| Some((mtime_ms(&e.metadata().ok()?), e.path())))
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(path);
    }
}

// ───────────────────────────── консоль гри ─────────────────────────────

#[derive(Serialize, Debug, Default, PartialEq)]
pub struct LogChunk {
    pub text: String,
    /// Звідки читати наступного разу.
    pub offset: u64,
    /// Журнал почався заново (новий запуск гри) — консоль очищається.
    pub reset: bool,
}

/// Новий шматок журналу гри від `offset` (None — хвіст файлу). Повертає лише цілі рядки,
/// тож багатобайтові символи UTF-8 не розриваються між запитами.
pub fn read_log(path: &Path, offset: Option<u64>) -> Result<LogChunk> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(LogChunk::default()),
        Err(error) => return Err(error.into()),
    };
    let size = file.metadata()?.len();
    let (mut start, reset) = match offset {
        Some(offset) if offset <= size => (offset, false),
        Some(_) => (0, true),
        None => (size.saturating_sub(LOG_TAIL), true),
    };
    let skip_partial = offset.is_none() && start > 0;
    let len = (size - start).min(LOG_CHUNK);
    file.seek(SeekFrom::Start(start))?;
    let mut buffer = vec![0u8; len as usize];
    file.read_exact(&mut buffer)?;
    let mut body: &[u8] = &buffer;
    if skip_partial {
        // Хвіст великого файлу починається з середини рядка — його відкидаємо.
        if let Some(cut) = body.iter().position(|b| *b == b'\n') {
            body = &body[cut + 1..];
            start += cut as u64 + 1;
        }
    }
    let end = match body.iter().rposition(|b| *b == b'\n') {
        Some(cut) => cut + 1,
        // Дуже довгий рядок без переносу заповнив увесь шматок — віддаємо як є.
        None if body.len() as u64 >= LOG_CHUNK => body.len(),
        None => 0,
    };
    Ok(LogChunk {
        text: String::from_utf8_lossy(&body[..end]).into_owned(),
        offset: start + end as u64,
        reset,
    })
}

// ───────────────────────────── очищення ─────────────────────────────

/// Кеш збірки: журнали, звіти про збої, кеші завантажувачів і модів, мініатюри.
const CACHE_DIRS: [&str; 8] = [
    "logs",
    "crash-reports",
    ".fabric",
    ".mixin.out",
    "debug",
    ".cache",
    "CustomSkinLoader/caches",
    ".launcher/thumbs",
];
/// Конфіги модів (гра створить стандартні під час наступного запуску).
const CONFIG_DIRS: [&str; 2] = ["config", "defaultconfigs"];
/// Налаштування гри (клавіші, графіка, звук).
const OPTION_FILES: [&str; 3] = ["options.txt", "optionsof.txt", "optionsshaders.txt"];

#[derive(Serialize, Default, Debug)]
pub struct CleanReport {
    pub removed: usize,
    pub freed_bytes: u64,
}

fn remove_path(path: &Path, report: &mut CleanReport) {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return };
    if meta.is_dir() {
        let size = dir_size(path, 0);
        if std::fs::remove_dir_all(path).is_ok() {
            report.removed += 1;
            report.freed_bytes += size;
        }
    } else if std::fs::remove_file(path).is_ok() {
        report.removed += 1;
        report.freed_bytes += meta.len();
    }
}

/// Безпечне очищення: світи, скріншоти, моди, паки й список серверів не чіпаються ніколи.
pub fn clean(game_dir: &Path, cache: bool, configs: bool, options: bool) -> CleanReport {
    let mut report = CleanReport::default();
    if cache {
        for dir in CACHE_DIRS {
            remove_path(&game_dir.join(dir), &mut report);
        }
        if let Ok(entries) = std::fs::read_dir(game_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if name.starts_with("hs_err_pid") && name.ends_with(".log") {
                    remove_path(&entry.path(), &mut report);
                }
            }
        }
    }
    if configs {
        for dir in CONFIG_DIRS {
            remove_path(&game_dir.join(dir), &mut report);
        }
    }
    if options {
        for file in OPTION_FILES {
            remove_path(&game_dir.join(file), &mut report);
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tp-manage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn level_dat(name: &str, mode: i32, hardcore: bool) -> Vec<u8> {
        let data = Tag::Compound(vec![
            ("LevelName".into(), Tag::String(name.into())),
            ("GameType".into(), Tag::Int(mode)),
            ("hardcore".into(), Tag::Byte(hardcore as i8)),
            ("LastPlayed".into(), Tag::Long(1_765_000_000_000)),
            ("allowCommands".into(), Tag::Byte(1)),
            ("Version".into(), Tag::Compound(vec![("Name".into(), Tag::String("1.21.1".into()))])),
        ]);
        nbt::write_gzip("", &Tag::Compound(vec![("Data".into(), data)])).unwrap()
    }

    #[test]
    fn level_dat_is_parsed() {
        let info = parse_level("New World", &level_dat("Мій світ", 1, false)).unwrap();
        assert_eq!(info.name, "Мій світ");
        assert_eq!(info.game_mode, "creative");
        assert_eq!(info.version, "1.21.1");
        assert!(info.cheats);
        assert_eq!(info.last_played, 1_765_000_000_000);
        assert_eq!(parse_level("x", &level_dat("", 0, true)).unwrap().game_mode, "hardcore");
        assert_eq!(parse_level("folder", &level_dat(" ", 0, false)).unwrap().name, "folder");
    }

    #[test]
    fn worlds_backup_and_clean() {
        let game = temp_dir("worlds");
        let world = game.join("saves").join("World 1");
        std::fs::create_dir_all(world.join("region")).unwrap();
        std::fs::write(world.join("level.dat"), level_dat("Survival", 0, false)).unwrap();
        std::fs::write(world.join("region").join("r.0.0.mca"), vec![7u8; 4096]).unwrap();
        std::fs::write(world.join("session.lock"), b"x").unwrap();
        std::fs::create_dir_all(game.join("saves").join("not a world")).unwrap();

        let worlds = list_worlds(&game);
        assert_eq!(worlds.len(), 1);
        assert_eq!(worlds[0].folder, "World 1");
        assert!(worlds[0].size_bytes >= 4096);

        assert!(world_dir(&game, "..").is_err());
        assert!(world_dir(&game, "not a world").is_err());
        let report = backup_world(&game, "World 1").unwrap();
        assert_eq!(report.files, 2, "level.dat + region, без session.lock");
        let archive = zip::ZipArchive::new(std::fs::File::open(&report.path).unwrap()).unwrap();
        assert!(archive.file_names().any(|n| n == "World 1/region/r.0.0.mca"));

        // Очищення кешу й конфігів не чіпає світи, скріншоти, моди й сервери.
        for dir in ["logs", "config", "mods", "screenshots", ".fabric"] {
            std::fs::create_dir_all(game.join(dir)).unwrap();
            std::fs::write(game.join(dir).join("f"), b"1").unwrap();
        }
        std::fs::write(game.join("options.txt"), b"lang:uk_ua").unwrap();
        std::fs::write(game.join("servers.dat"), b"x").unwrap();
        std::fs::write(game.join("hs_err_pid42.log"), b"x").unwrap();
        let cleaned = clean(&game, true, true, false);
        assert!(cleaned.removed >= 4);
        for gone in ["logs", "config", ".fabric", "hs_err_pid42.log"] {
            assert!(!game.join(gone).exists(), "{gone}");
        }
        for kept in ["saves", "mods", "screenshots", "servers.dat", "options.txt", "backups"] {
            assert!(game.join(kept).exists(), "{kept}");
        }
        clean(&game, false, false, true);
        assert!(!game.join("options.txt").exists());
        let _ = std::fs::remove_dir_all(&game);
    }

    #[test]
    fn log_tail_returns_whole_lines() {
        let dir = temp_dir("log");
        let log = dir.join("game_output.log");
        assert_eq!(read_log(&log, Some(0)).unwrap(), LogChunk::default());
        std::fs::write(&log, "[10:00:00] [main/INFO]: Привіт\n[10:00:01] [main/WARN]: half").unwrap();
        let first = read_log(&log, Some(0)).unwrap();
        assert_eq!(first.text, "[10:00:00] [main/INFO]: Привіт\n");
        // Незавершений рядок дочитується наступного разу.
        let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        file.write_all(b"-line\n").unwrap();
        drop(file);
        let second = read_log(&log, Some(first.offset)).unwrap();
        assert_eq!(second.text, "[10:00:01] [main/WARN]: half-line\n");
        assert!(!second.reset);
        // Новий запуск переписав журнал — консоль починає спочатку.
        std::fs::write(&log, "new\n").unwrap();
        let third = read_log(&log, Some(second.offset)).unwrap();
        assert!(third.reset);
        assert_eq!(third.text, "new\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entry_names() {
        assert!(check_entry_name("2026-12-11_10.15.00.png").is_ok());
        for bad in ["", "..", "a/b", "a\\b", "C:x", "nul.png", "x."] {
            assert!(check_entry_name(bad).is_err(), "{bad}");
        }
    }
}
