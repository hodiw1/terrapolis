mod merge;
mod settings;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path as FsPath, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Перший порт панелі; якщо зайнятий — наступні до `LAST_PORT`, далі будь-який вільний.
const FIRST_PORT: u16 = 8080;
const LAST_PORT: u16 = 8099;
/// Порт, на якому слухає панель (для перевірки Host / Origin).
static PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
/// Папка (у корені репозиторію, в .gitignore) для файлів понад 100 МБ, винесених у GitHub Releases.
const RELEASE_CACHE: &str = ".release-files";
/// Копії локальних manifest.json перед синхронізацією.
const BACKUP_DIR: &str = ".mb-backup";
/// Кореневі папки в pack/. `saves/` — стартові світи: лаунчер докачує лише відсутні файли
/// й ніколи не перезаписує світ гравця.
const MANAGED_DIRS: [&str; 5] = ["mods", "config", "resourcepacks", "shaderpacks", "saves"];
/// Службові файли світу, які не потрапляють у manifest.json і на GitHub.
const WORLD_JUNK: [&str; 2] = ["session.lock", "level.dat_old"];
const CATEGORIES: [&str; 3] = ["mods", "shaderpacks", "resourcepacks"];
const CONFIG_EXTENSIONS: [&str; 7] = ["toml", "json", "cfg", "properties", "yml", "yaml", "txt"];
const GITHUB_FILE_LIMIT: u64 = 100 * 1024 * 1024;
const CONFIG_SIZE_LIMIT: u64 = 5 * 1024 * 1024;

#[derive(Clone)]
struct RepoInfo {
    owner: String,
    repo: String,
    branch: String,
}

/// Знайдений репозиторій збірок і вибрана в ньому збірка.
#[derive(Clone)]
struct Repo {
    /// Корінь git-репозиторію: тут виконуються git-команди й лежить .admin-token.
    root: PathBuf,
    remote: RepoInfo,
    /// Репозиторій з instances/<id>/ (кілька збірок) чи одна збірка в корені.
    multi: bool,
    instance: Option<String>,
}

/// Те, з чим працюють обробники: репозиторій + папка вибраної збірки.
#[derive(Clone)]
struct Target {
    root: PathBuf,
    /// Папка збірки з pack/ і manifest.json: instances/<name>/ або сам корінь.
    base: PathBuf,
    instance: Option<String>,
    remote: RepoInfo,
}

struct AppState {
    /// `Err` — репозиторій не знайдено: панель працює й показує причину замість падіння.
    repo: std::sync::RwLock<Result<Repo, String>>,
    client: reqwest::Client,
    lock: tokio::sync::Mutex<()>,
}

impl AppState {
    fn repo(&self) -> Result<Repo, Failure> {
        match self.repo.read() {
            Ok(guard) => guard.clone().map_err(fail),
            Err(_) => Err(fail("внутрішня помилка стану")),
        }
    }

    /// Репозиторій з вибраною збіркою; без збірки (порожній instances/) — помилка з підказкою.
    fn target(&self) -> Result<Target, Failure> {
        let repo = self.repo()?;
        let base = match (&repo.instance, repo.multi) {
            (Some(name), _) => repo.root.join("instances").join(name),
            (None, false) => repo.root.clone(),
            (None, true) => return Err(fail("у репозиторії ще немає збірок — створи нову кнопкою «+ Нова збірка»")),
        };
        Ok(Target { root: repo.root, base, instance: repo.instance, remote: repo.remote })
    }

    fn set_repo(&self, repo: Repo) {
        if let Ok(mut guard) = self.repo.write() {
            *guard = Ok(repo);
        }
    }
}

type Shared = Arc<AppState>;
type Failure = (StatusCode, Json<Value>);
type ApiResult = Result<Json<Value>, Failure>;

fn fail(message: impl ToString) -> Failure {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": mask_secrets(&message.to_string()) })),
    )
}

/// Прибирає облікові дані з URL у тексті (`https://user:token@host` → `https://***@host`)
/// і токени GitHub (`ghp_…`, `github_pat_…`), щоб вони не потрапили в журнал панелі.
fn mask_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail.find(|c: char| c == '/' || c.is_whitespace()).unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(cred) => {
                out.push_str("***");
                rest = &tail[cred..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    let mut masked = String::with_capacity(out.len());
    for word in out.split_inclusive(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        let core = word.trim_end_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
        let secret = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"].iter().any(|p| core.starts_with(p) && core.len() > p.len() + 8);
        if secret {
            masked.push_str("***");
            masked.push_str(&word[core.len()..]);
        } else {
            masked.push_str(word);
        }
    }
    masked
}

#[derive(Serialize, Deserialize, Clone)]
struct Meta {
    name: String,
    version: String,
    minecraft_version: String,
    loader_type: String,
    loader_version: String,
    java_major: Option<u32>,
    recommended_ram_mb: Option<u32>,
    /// Автор збірки для бейджа «Автор» у лаунчері (необов'язково).
    #[serde(default)]
    author: String,
    /// Короткий опис збірки (необов'язково).
    #[serde(default)]
    description: String,
    /// Адреса сервера збірки `host[:port]` (необов'язково).
    #[serde(default)]
    server_address: String,
    /// Теги збірки для каталогу (необов'язково).
    #[serde(default)]
    tags: Vec<String>,
    /// Radmin VPN: сервер збірки доступний лише у віртуальній мережі (лаунчер перевіряє її перед «Грати»).
    #[serde(default)]
    vpn_required: bool,
    /// Назва мережі Radmin VPN (необов'язково).
    #[serde(default)]
    vpn_network_name: String,
    /// Пароль мережі Radmin VPN (необов'язково; потрапляє в публічний manifest.json).
    #[serde(default)]
    vpn_password: String,
    /// IP хоста в Radmin VPN, `26.x.x.x` (необов'язково).
    #[serde(default)]
    vpn_host_ip: String,
}

/// Найдовша назва / пароль мережі Radmin VPN.
const MAX_VPN_FIELD: usize = 64;

impl Meta {
    fn has_vpn(&self) -> bool {
        self.vpn_required || !self.vpn_network_name.trim().is_empty() || !self.vpn_password.trim().is_empty() || !self.vpn_host_ip.trim().is_empty()
    }

    /// Поля Radmin VPN для manifest.json / projects.json. `vpn_required: false` пишеться лише разом
    /// з іншими полями VPN (щоб перекрити `true` з instances.json); без VPN ключі прибираються.
    fn vpn_fields(&self) -> Vec<(&'static str, Value)> {
        let required = if self.vpn_required {
            json!(true)
        } else if self.has_vpn() {
            json!(false)
        } else {
            Value::Null
        };
        vec![
            ("vpn_required", required),
            ("vpn_network_name", json!(self.vpn_network_name.trim())),
            ("vpn_password", json!(self.vpn_password.trim())),
            ("vpn_host_ip", json!(self.vpn_host_ip.trim())),
        ]
    }
}

/// Іконка автора — поруч із manifest.json (як icon.png і bg.png).
const AUTHOR_ICON: &str = "autor.png";
/// Фон збірки: лаунчер бере перший наявний із цього списку (як `FALLBACK_BACKGROUNDS`),
/// якщо немає нумерованої серії `1.png..N.png`.
const BACKGROUNDS: [&str; 5] = ["bg.png", "bg.jpg", "background.png", "background.jpg", "background.webp"];

/// Зображення збірки поруч із manifest.json.
struct MediaKind {
    /// Імена, які читаємо (перше наявне).
    names: &'static [&'static str],
    /// Ключ у `images` маніфесту та `projects.json`.
    key: &'static str,
    /// Лаунчер читає лише PNG (icon.png, autor.png): JPG і WebP конвертуються, сторона — до `max_side`.
    /// `None` — файл зберігається як є (фон: .png / .jpg / .webp).
    png_side: Option<u32>,
    limit: usize,
}

fn media_kind(kind: &str) -> Option<MediaKind> {
    match kind {
        "icon" => Some(MediaKind { names: &["icon.png"], key: "icon", png_side: Some(512), limit: 8 * 1024 * 1024 }),
        "author" => Some(MediaKind { names: &[AUTHOR_ICON], key: "author_icon", png_side: Some(256), limit: 8 * 1024 * 1024 }),
        "background" => Some(MediaKind { names: &BACKGROUNDS, key: "background", png_side: None, limit: 8 * 1024 * 1024 }),
        _ => None,
    }
}

/// Перекодовує зображення в PNG, зменшуючи до `side` пікселів по більшій стороні.
fn to_png(bytes: &[u8], side: u32) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(bytes).map_err(|e| format!("не вдалося прочитати зображення: {e}"))?;
    let image = if image.width() > side || image.height() > side {
        image.resize(side, side, image::imageops::FilterType::Lanczos3)
    } else {
        image
    };
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).map_err(|e| format!("не вдалося зберегти PNG: {e}"))?;
    Ok(out.into_inner())
}

/// Картинки збірки, що лежать поруч із manifest.json: ключ → https-посилання на GitHub.
fn images_on_disk(base: &FsPath, dir_url: &str) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    for kind in ["icon", "author", "background"] {
        let Some(media) = media_kind(kind) else { continue };
        if let Some(name) = media.names.iter().find(|name| base.join(name).is_file()) {
            out.insert(media.key.to_string(), json!(format!("{dir_url}/{}", encode_segment(name))));
        }
    }
    out
}

/// Тіло «Застосувати та опублікувати»: метадані + необов'язковий опис змін для коміту.
#[derive(Deserialize)]
struct PublishBody {
    #[serde(flatten)]
    meta: Meta,
    /// Опис змін для коміту (другий `-m`); окремо від `meta.description` — опису самої збірки.
    #[serde(default)]
    commit_message: String,
}

const COMMIT_TEXT_LIMIT: usize = 300;
const COMMIT_BODY_LINES: usize = 20;

/// Тіло коміту (другий `-m`): до 20 непорожніх рядків, кожен очищено як `commit_line`.
fn commit_body(text: &str) -> String {
    text.lines()
        .map(commit_line)
        .filter(|line| !line.is_empty())
        .take(COMMIT_BODY_LINES)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Рядок для коміту: без керівних символів і переносів, обрізаний. У git він іде окремим
/// значенням після `-m` (без оболонки), тож навіть `--amend` лишається просто текстом.
fn commit_line(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(COMMIT_TEXT_LIMIT)
        .collect()
}

/// `<Назва збірки> | v<версія>`; без назви — id інстанції (або репозиторію).
fn commit_subject(name: &str, fallback: &str, version: &str) -> String {
    let name = commit_line(name);
    let name = if name.is_empty() { commit_line(fallback) } else { name };
    format!("{name} | v{version}")
}

#[derive(Serialize, Deserialize)]
struct FileOut {
    path: String,
    sha256: String,
    #[serde(default)]
    size: u64,
    url: String,
}

#[derive(Deserialize)]
struct PreviousManifest {
    #[serde(default)]
    files: Vec<FileOut>,
}

#[derive(Deserialize)]
struct TokenBody {
    token: String,
}

#[derive(Deserialize)]
struct ConfigBody {
    path: String,
    content: String,
}

#[derive(Deserialize)]
struct ServerBody {
    name: String,
    ip: String,
}

enum Nbt {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    List(u8, Vec<Nbt>),
    Compound(Vec<(String, Nbt)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let data: &'a [u8] = self.data;
        let end = self
            .pos
            .checked_add(count)
            .filter(|end| *end <= data.len())
            .ok_or_else(|| "несподіваний кінець NBT".to_string())?;
        let slice = &data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let slice = self.take(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn length(&mut self) -> Result<usize, String> {
        let value = i32::from_be_bytes(self.array()?);
        Ok(if value < 0 { 0 } else { value as usize })
    }

    fn string(&mut self) -> Result<String, String> {
        let count = u16::from_be_bytes(self.array()?) as usize;
        Ok(decode_mutf8(self.take(count)?))
    }

    fn payload(&mut self, tag: u8) -> Result<Nbt, String> {
        Ok(match tag {
            1 => Nbt::Byte(self.take(1)?[0] as i8),
            2 => Nbt::Short(i16::from_be_bytes(self.array()?)),
            3 => Nbt::Int(i32::from_be_bytes(self.array()?)),
            4 => Nbt::Long(i64::from_be_bytes(self.array()?)),
            5 => Nbt::Float(f32::from_be_bytes(self.array()?)),
            6 => Nbt::Double(f64::from_be_bytes(self.array()?)),
            7 => {
                let count = self.length()?;
                let bytes = self.take(count)?;
                Nbt::ByteArray(bytes.iter().map(|b| *b as i8).collect())
            }
            8 => Nbt::String(self.string()?),
            9 => {
                let inner = self.take(1)?[0];
                let count = self.length()?;
                let mut items = Vec::new();
                for _ in 0..count {
                    items.push(self.payload(inner)?);
                }
                Nbt::List(inner, items)
            }
            10 => {
                let mut entries = Vec::new();
                loop {
                    let inner = self.take(1)?[0];
                    if inner == 0 {
                        break;
                    }
                    let name = self.string()?;
                    let value = self.payload(inner)?;
                    entries.push((name, value));
                }
                Nbt::Compound(entries)
            }
            11 => {
                let count = self.length()?;
                let mut items = Vec::new();
                for _ in 0..count {
                    items.push(i32::from_be_bytes(self.array()?));
                }
                Nbt::IntArray(items)
            }
            12 => {
                let count = self.length()?;
                let mut items = Vec::new();
                for _ in 0..count {
                    items.push(i64::from_be_bytes(self.array()?));
                }
                Nbt::LongArray(items)
            }
            other => return Err(format!("невідомий NBT-тег {other}")),
        })
    }
}

fn decode_mutf8(bytes: &[u8]) -> String {
    let mut units: Vec<u16> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            units.push(b as u16);
            i += 1;
        } else if b & 0xE0 == 0xC0 && i + 1 < bytes.len() {
            units.push((((b & 0x1F) as u16) << 6) | (bytes[i + 1] & 0x3F) as u16);
            i += 2;
        } else if b & 0xF0 == 0xE0 && i + 2 < bytes.len() {
            units.push(
                (((b & 0x0F) as u16) << 12)
                    | (((bytes[i + 1] & 0x3F) as u16) << 6)
                    | (bytes[i + 2] & 0x3F) as u16,
            );
            i += 3;
        } else {
            units.push(0xFFFD);
            i += 1;
        }
    }
    String::from_utf16_lossy(&units)
}

fn encode_mutf8(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in text.encode_utf16() {
        match unit {
            0x0001..=0x007F => out.push(unit as u8),
            0x0000 | 0x0080..=0x07FF => {
                out.push(0xC0 | (unit >> 6) as u8);
                out.push(0x80 | (unit & 0x3F) as u8);
            }
            _ => {
                out.push(0xE0 | (unit >> 12) as u8);
                out.push(0x80 | ((unit >> 6) & 0x3F) as u8);
                out.push(0x80 | (unit & 0x3F) as u8);
            }
        }
    }
    out
}

fn tag_id(value: &Nbt) -> u8 {
    match value {
        Nbt::Byte(_) => 1,
        Nbt::Short(_) => 2,
        Nbt::Int(_) => 3,
        Nbt::Long(_) => 4,
        Nbt::Float(_) => 5,
        Nbt::Double(_) => 6,
        Nbt::ByteArray(_) => 7,
        Nbt::String(_) => 8,
        Nbt::List(_, _) => 9,
        Nbt::Compound(_) => 10,
        Nbt::IntArray(_) => 11,
        Nbt::LongArray(_) => 12,
    }
}

fn write_string(out: &mut Vec<u8>, text: &str) {
    let bytes = encode_mutf8(text);
    let length = bytes.len().min(u16::MAX as usize);
    out.extend_from_slice(&(length as u16).to_be_bytes());
    out.extend_from_slice(&bytes[..length]);
}

fn write_payload(out: &mut Vec<u8>, value: &Nbt) {
    match value {
        Nbt::Byte(v) => out.push(*v as u8),
        Nbt::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
        Nbt::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
        Nbt::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
        Nbt::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
        Nbt::Double(v) => out.extend_from_slice(&v.to_be_bytes()),
        Nbt::ByteArray(items) => {
            out.extend_from_slice(&(items.len() as i32).to_be_bytes());
            out.extend(items.iter().map(|b| *b as u8));
        }
        Nbt::String(text) => write_string(out, text),
        Nbt::List(kind, items) => {
            out.push(*kind);
            out.extend_from_slice(&(items.len() as i32).to_be_bytes());
            for item in items {
                write_payload(out, item);
            }
        }
        Nbt::Compound(entries) => {
            for (name, item) in entries {
                out.push(tag_id(item));
                write_string(out, name);
                write_payload(out, item);
            }
            out.push(0);
        }
        Nbt::IntArray(items) => {
            out.extend_from_slice(&(items.len() as i32).to_be_bytes());
            for item in items {
                out.extend_from_slice(&item.to_be_bytes());
            }
        }
        Nbt::LongArray(items) => {
            out.extend_from_slice(&(items.len() as i32).to_be_bytes());
            for item in items {
                out.extend_from_slice(&item.to_be_bytes());
            }
        }
    }
}

fn encode_nbt(root_name: &str, root: &Nbt) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(tag_id(root));
    write_string(&mut out, root_name);
    write_payload(&mut out, root);
    out
}

fn parse_nbt(bytes: &[u8]) -> Result<(String, Nbt), String> {
    let mut reader = Reader { data: bytes, pos: 0 };
    let tag = reader.take(1)?[0];
    if tag != 10 {
        return Err(
            "файл не схожий на servers.dat (очікується NBT Compound без стиснення)".to_string(),
        );
    }
    let name = reader.string()?;
    let root = reader.payload(10)?;
    Ok((name, root))
}

fn servers_mut(root: &mut Nbt) -> Result<&mut Vec<Nbt>, String> {
    let Nbt::Compound(entries) = root else {
        return Err("кореневий тег не є Compound".to_string());
    };
    if !entries.iter().any(|(key, _)| key == "servers") {
        entries.push(("servers".to_string(), Nbt::List(10, Vec::new())));
    }
    for (key, value) in entries.iter_mut() {
        if key == "servers" {
            if let Nbt::List(kind, items) = value {
                if items.is_empty() {
                    *kind = 10;
                }
                return Ok(items);
            }
            return Err("тег servers не є списком".to_string());
        }
    }
    Err("тег servers не знайдено".to_string())
}

fn server_field(item: &Nbt, key: &str) -> String {
    if let Nbt::Compound(entries) = item {
        for (name, value) in entries {
            if name == key {
                if let Nbt::String(text) = value {
                    return text.clone();
                }
            }
        }
    }
    String::new()
}

fn servers_path(base: &FsPath) -> PathBuf {
    base.join("pack").join("servers.dat")
}

async fn load_servers(path: &FsPath) -> Result<(String, Nbt), String> {
    match tokio::fs::read(path).await {
        Ok(bytes) => parse_nbt(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok((String::new(), Nbt::Compound(Vec::new())))
        }
        Err(error) => Err(error.to_string()),
    }
}

async fn save_servers(path: &FsPath, root_name: &str, root: &Nbt) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| e.to_string())?;
    }
    tokio::fs::write(path, encode_nbt(root_name, root))
        .await
        .map_err(|e| e.to_string())
}

fn hide(command: &mut Command) {
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

async fn git(root: &FsPath, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide(&mut command);
    let output = command.output().await.map_err(git_missing)?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let text = format!("{}\n{}", stdout.trim(), stderr.trim())
        .trim()
        .to_string();
    if output.status.success() {
        Ok(text)
    } else if text.is_empty() {
        Err("git завершився з помилкою".to_string())
    } else {
        Err(text)
    }
}

fn git_missing(error: std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        "Git не знайдено — встанови Git for Windows (https://git-scm.com) і перезапусти manifest-builder".to_string()
    } else {
        format!("не вдалося запустити git: {error}")
    }
}

/// GitHub-токен автора — лише в налаштуваннях його профілю (див. `settings.rs`), не в репозиторії.
fn read_token() -> Option<String> {
    settings::token()
}

/// Лише stdout: попередження git у stderr не мають потрапити в URL чи шлях.
async fn git_stdout(dir: &FsPath, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(dir).stdin(Stdio::null());
    hide(&mut command);
    let output = command.output().await.map_err(git_missing)?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// `https://github.com/<owner>/<repo>[.git]` або `git@github.com:<owner>/<repo>[.git]`.
fn parse_github_url(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let path = match url.strip_prefix("git@github.com:") {
        Some(path) => path,
        None => {
            let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
            // У URL може бути user:token@ перед хостом.
            if host.rsplit('@').next() != Some("github.com") {
                return None;
            }
            path
        }
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (valid(owner) && valid(repo)).then(|| (owner.to_string(), repo.to_string()))
}

async fn detect_remote(root: &FsPath) -> Result<RepoInfo, String> {
    let url = git_stdout(root, &["remote", "get-url", "origin"])
        .await
        .map_err(|e| format!("не вдалося отримати URL origin: {e}"))?;
    // Сам URL не друкуємо: у ньому може бути токен.
    let (owner, repo) = parse_github_url(&url).ok_or_else(|| {
        "origin не схожий на репозиторій GitHub (https://github.com/<owner>/<repo> або git@github.com:<owner>/<repo>)"
            .to_string()
    })?;
    let branch = git_stdout(root, &["branch", "--show-current"])
        .await
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "main".to_string());
    Ok(RepoInfo {
        owner,
        repo,
        branch,
    })
}

async fn remote_op(root: &FsPath, remote: &RepoInfo, op: &str) -> Result<String, String> {
    let mut args: Vec<&str> = vec![op];
    if op == "pull" {
        args.push("--ff-only");
    }
    args.push("origin");
    args.push(&remote.branch);
    let first = match git(root, &args).await {
        Ok(text) => return Ok(text),
        Err(error) => error,
    };
    let Some(token) = read_token() else {
        return Err(first);
    };
    let url = format!(
        "https://x-access-token:{token}@github.com/{}/{}.git",
        remote.owner, remote.repo
    );
    let mut args: Vec<&str> = vec![op];
    if op == "pull" {
        args.push("--ff-only");
    }
    args.push(&url);
    args.push(&remote.branch);
    git(root, &args)
        .await
        .map_err(|error| error.replace(&token, "***"))
}

async fn github_login(client: &reqwest::Client, token: &str) -> Result<String, String> {
    let response = client
        .get("https://api.github.com/user")
        .header("Authorization", format!("Bearer {token}"))
        .header("User-Agent", "manifest-builder")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("немає зв'язку з GitHub: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("GitHub відхилив токен ({})", response.status()));
    }
    let value: Value = response.json().await.map_err(|e| e.to_string())?;
    value
        .get("login")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "у відповіді GitHub немає login".to_string())
}

fn is_ignored(name: &str) -> bool {
    let lower = name.to_lowercase();
    name.starts_with('.')
        || lower.ends_with(".part")
        || lower == "thumbs.db"
        || lower == "desktop.ini"
}

/// `saves/<світ>/.../session.lock` чи `level.dat_old` — тимчасові файли гри, їх не публікуємо.
fn is_world_junk(relative: &str) -> bool {
    relative.starts_with("saves/")
        && relative
            .rsplit('/')
            .next()
            .map(|name| WORLD_JUNK.iter().any(|junk| junk.eq_ignore_ascii_case(name)))
            .unwrap_or(false)
}

/// Те саме правило, що й у лаунчері (manifest::safe_relative): лише Normal-компоненти
/// (жодних `..`, `.`, абсолютних шляхів чи дисків) і лише дозволені кореневі папки.
fn is_allowed_path(relative: &str) -> bool {
    if relative == "servers.dat" {
        return true;
    }
    let parts: Vec<&str> = relative.split('/').collect();
    let clean = parts.iter().all(|part| is_clean_part(part));
    clean && parts.len() >= 2 && MANAGED_DIRS.contains(&parts[0])
}

fn walk(base: &FsPath) -> Result<Vec<(String, u64)>, String> {
    let mut out = Vec::new();
    if !base.is_dir() {
        return Ok(out);
    }
    let mut stack = vec![(base.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().to_string();
            if is_ignored(&name) {
                continue;
            }
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let file_type = entry.file_type().map_err(|e| e.to_string())?;
            if file_type.is_dir() {
                stack.push((entry.path(), relative));
            } else if file_type.is_file() {
                let size = entry.metadata().map_err(|e| e.to_string())?.len();
                out.push((relative, size));
            }
        }
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    Ok(out)
}

/// Компонент шляху, який файлова система прочитає саме так, як написано. Кінцеві крапки й
/// пробіли Windows відкидає (тож «.. » стає «..»), «:» — альтернативний потік.
fn is_clean_part(part: &str) -> bool {
    !part.is_empty()
        && !part.ends_with(['.', ' '])
        && !part.chars().any(|c| c.is_control() || matches!(c, '\\' | ':'))
}

fn safe_join(base: &FsPath, relative: &str) -> Result<PathBuf, Failure> {
    let mut out = base.to_path_buf();
    for part in relative.split('/') {
        if !is_clean_part(part) {
            return Err(fail("небезпечний шлях"));
        }
        out.push(part);
    }
    Ok(out)
}

fn category_dir(base: &FsPath, category: &str) -> Result<PathBuf, Failure> {
    if CATEGORIES.contains(&category) {
        Ok(base.join("pack").join(category))
    } else {
        Err(fail("невідома категорія"))
    }
}

fn is_config_file(name: &str) -> bool {
    let lower = name.to_lowercase();
    CONFIG_EXTENSIONS
        .iter()
        .any(|ext| lower.ends_with(&format!(".{ext}")))
}

fn config_path(base: &FsPath, relative: &str) -> Result<PathBuf, Failure> {
    if !is_config_file(relative) {
        return Err(fail("непідтримуваний тип файлу"));
    }
    safe_join(&base.join("pack").join("config"), relative)
}

fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn encode_path(path: &str) -> String {
    path.split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn hash_file(path: &FsPath) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("не вдалося відкрити {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 65536];
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// https-адреса папки збірки (де manifest.json) на GitHub.
fn raw_dir(remote: &RepoInfo, instance: Option<&str>) -> String {
    let root = format!(
        "https://raw.githubusercontent.com/{}/{}/{}",
        remote.owner,
        remote.repo,
        encode_path(&remote.branch)
    );
    match instance {
        Some(name) => format!("{root}/instances/{}", encode_segment(name)),
        None => root,
    }
}

fn raw_base(remote: &RepoInfo, instance: Option<&str>) -> String {
    format!("{}/pack", raw_dir(remote, instance))
}

fn loader_label(kind: &str, version: &str) -> String {
    let name = match kind {
        "forge" => "Forge",
        "neoforge" => "NeoForge",
        "fabric" => "Fabric",
        "quilt" => "Quilt",
        _ => "Vanilla",
    };
    if version.is_empty() || name == "Vanilla" {
        name.to_string()
    } else {
        format!("{name} {version}")
    }
}

fn image_url(images: &serde_json::Map<String, Value>, key: &str) -> String {
    images.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// Розбирає projects.json; BOM (його лишають PowerShell і Блокнот) пропускається.
fn parse_registry(text: &str) -> Result<Value, String> {
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str::<Value>(text).map_err(|e| format!("projects.json пошкоджений, виправ його: {e}"))
}

/// Новий вміст кореневого projects.json: запис збірки оновлено або додано (upsert за `id`).
/// Читає лише локальний файл — після синхронізації він збігається з GitHub, а інакше
/// `git push` однаково відмовить. Помилка зупиняє публікацію: реєстр не має відставати від маніфесту.
async fn build_registry(t: &Target, entry: &merge::RegistryEntry) -> Result<(String, &'static str), String> {
    let path = t.root.join("projects.json");
    let (current, source) = match tokio::fs::read_to_string(&path).await {
        Ok(text) => (Some(parse_registry(&text)?), "оновлено"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (None, "створено"),
        Err(error) => return Err(format!("не вдалося прочитати projects.json: {error}")),
    };
    let next = merge::upsert_project(current.as_ref(), &t.remote.repo, entry);
    let mut text = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok((text, source))
}

/// Записи поточного manifest.json на файли з GitHub Releases, яких немає в pack/.
fn release_entries(base: &FsPath) -> Result<Vec<FileOut>, String> {
    let text = match std::fs::read_to_string(base.join("manifest.json")) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("не вдалося прочитати manifest.json: {error}")),
    };
    // Пошкоджений маніфест не перезаписуємо — інакше релізні записи зникнуть.
    let previous: PreviousManifest = serde_json::from_str(&text)
        .map_err(|e| format!("поточний manifest.json пошкоджений, виправ його: {e}"))?;
    let pack = base.join("pack");
    Ok(previous
        .files
        .into_iter()
        .filter(|file| file.url.contains("/releases/download/") && !pack.join(&file.path).is_file())
        .collect())
}

fn scan_pack(base: &FsPath, raw_base: &str) -> Result<Vec<FileOut>, String> {
    let pack = base.join("pack");
    let found = walk(&pack)?;
    let released = release_entries(base)?;
    if found.is_empty() && released.is_empty() {
        return Err("папка pack порожня".to_string());
    }
    let mut files = Vec::with_capacity(found.len());
    for (relative, size) in found {
        if is_world_junk(&relative) {
            continue;
        }
        if !is_allowed_path(&relative) {
            return Err(format!("файл поза дозволеними місцями: pack/{relative}"));
        }
        if size >= GITHUB_FILE_LIMIT {
            return Err(format!(
                "pack/{relative} ({} МБ) більший за 100 МБ, GitHub його не прийме. Завантаж файл у GitHub Releases і вкажи посилання в менеджері модів (поле URL)",
                size / (1024 * 1024)
            ));
        }
        // Вимкнені моди (`.jar.disabled`) гравцям не роздаємо.
        if relative.to_lowercase().ends_with(".disabled") {
            continue;
        }
        let sha256 = hash_file(&pack.join(&relative))?;
        files.push(FileOut {
            url: format!("{raw_base}/{}", encode_path(&relative)),
            path: relative,
            sha256,
            size,
        });
    }
    files.extend(released);
    files.sort_by_key(|file| file.path.to_lowercase());
    Ok(files)
}

fn safe_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

fn validate_meta(meta: &Meta) -> Result<(), String> {
    if meta.name.trim().is_empty() || meta.name.chars().count() > 64 {
        return Err("назва збірки: від 1 до 64 символів".to_string());
    }
    if !safe_token(meta.minecraft_version.trim()) {
        return Err("некоректна версія Minecraft".to_string());
    }
    if !["vanilla", "fabric", "forge", "neoforge"].contains(&meta.loader_type.as_str()) {
        return Err("невідомий завантажувач".to_string());
    }
    let loader_version = meta.loader_version.trim();
    if meta.loader_type != "vanilla" && loader_version.is_empty() {
        return Err("вкажи версію завантажувача".to_string());
    }
    if !loader_version.is_empty() && !safe_token(loader_version) {
        return Err("некоректна версія завантажувача".to_string());
    }
    if let Some(java) = meta.java_major {
        if !(8..=40).contains(&java) {
            return Err("версія Java має бути від 8 до 40".to_string());
        }
    }
    if let Some(ram) = meta.recommended_ram_mb {
        if !(1024..=65536).contains(&ram) {
            return Err("RAM має бути від 1024 до 65536 МБ".to_string());
        }
    }
    if meta.author.chars().count() > 40 || meta.author.chars().any(char::is_control) {
        return Err("автор: до 40 символів, без переносів рядка".to_string());
    }
    let description = meta.description.trim();
    if description.chars().count() > 500 || description.chars().any(|c| c.is_control() && c != '\n') {
        return Err("опис: до 500 символів".to_string());
    }
    if !valid_server_address(meta.server_address.trim()) {
        return Err("адреса сервера: host або host:port (латиниця, цифри, . і -)".to_string());
    }
    for (label, value) in [("назва мережі Radmin VPN", &meta.vpn_network_name), ("пароль мережі Radmin VPN", &meta.vpn_password)] {
        if value.trim().chars().count() > MAX_VPN_FIELD || value.chars().any(char::is_control) {
            return Err(format!("{label}: до {MAX_VPN_FIELD} символів, без переносів рядка"));
        }
    }
    let host = meta.vpn_host_ip.trim();
    if !host.is_empty() && !host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| !ip.is_unspecified() && !ip.is_broadcast() && !ip.is_multicast()) {
        return Err("IP хоста Radmin VPN: IPv4-адреса, наприклад 26.123.45.67".to_string());
    }
    if meta.vpn_required && meta.vpn_network_name.trim().is_empty() {
        return Err("Radmin VPN: вкажи назву мережі, до якої мають приєднатися гравці".to_string());
    }
    if meta.tags.len() > 10 {
        return Err("теги: не більше 10".to_string());
    }
    for tag in &meta.tags {
        let tag = tag.trim();
        if tag.is_empty() || tag.chars().count() > 24 || tag.chars().any(|c| c.is_control() || c == ',') {
            return Err("тег: від 1 до 24 символів, без ком і переносів рядка".to_string());
        }
    }
    Ok(())
}

/// Теги без дублікатів і зайвих пробілів (порядок як у формі).
fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.trim().to_string();
        if !tag.is_empty() && !out.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
            out.push(tag);
        }
    }
    out
}

/// `play.example.net`, `1.2.3.4:25565` або порожньо.
fn valid_server_address(address: &str) -> bool {
    if address.is_empty() {
        return true;
    }
    if address.len() > 128 {
        return false;
    }
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (address, None),
    };
    let host_ok = !host.is_empty()
        && !host.starts_with(['.', '-'])
        && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    let port_ok = port.map_or(true, |p| p.parse::<u16>().is_ok_and(|n| n > 0));
    host_ok && port_ok
}

fn next_version(current: &str) -> String {
    let parts: Vec<&str> = current.trim().split('.').collect();
    if parts.len() == 3 {
        if let (Ok(major), Ok(minor), Ok(patch)) = (
            parts[0].parse::<u64>(),
            parts[1].parse::<u64>(),
            parts[2].parse::<u64>(),
        ) {
            return format!("{major}.{minor}.{}", patch + 1);
        }
    }
    "1.0.0".to_string()
}

async fn read_meta(base: &FsPath) -> Meta {
    let value = match tokio::fs::read_to_string(base.join("manifest.json")).await {
        Ok(text) => serde_json::from_str::<Value>(&text).unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    let text = |pointer: &str, fallback: &str| -> String {
        value
            .pointer(pointer)
            .and_then(|v| v.as_str())
            .unwrap_or(fallback)
            .to_string()
    };
    let number = |pointer: &str| -> Option<u32> {
        value
            .pointer(pointer)
            .and_then(|v| v.as_u64())
            .map(|n| n as u32)
    };
    Meta {
        name: text("/name", "FCL"),
        version: text("/version", ""),
        minecraft_version: text("/minecraft_version", "1.20.1"),
        loader_type: text("/loader/type", "fabric"),
        loader_version: text("/loader/version", ""),
        java_major: number("/java_major"),
        recommended_ram_mb: number("/recommended_ram_mb"),
        author: text("/author", ""),
        description: text("/description", ""),
        server_address: text("/server_address", ""),
        tags: value
            .get("tags")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default(),
        vpn_required: ["/vpn_required", "/vpnRequired"].iter().find_map(|p| value.pointer(p).and_then(Value::as_bool)).unwrap_or(false),
        vpn_network_name: either(&text("/vpn_network_name", ""), &text("/vpnNetworkName", "")),
        vpn_password: either(&text("/vpn_password", ""), &text("/vpnPassword", "")),
        vpn_host_ip: either(&text("/vpn_host_ip", ""), &text("/vpnHostIp", "")),
    }
}

/// Перше непорожнє значення (snake_case має перевагу над camelCase).
fn either(first: &str, second: &str) -> String {
    if first.trim().is_empty() { second } else { first }.to_string()
}

async fn read_manifest_value(base: &FsPath) -> Option<Value> {
    let text = tokio::fs::read_to_string(base.join("manifest.json")).await.ok()?;
    serde_json::from_str(&text).ok()
}

async fn write_json(path: &FsPath, value: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.part");
    tokio::fs::write(&temp, text).await.map_err(|e| e.to_string())?;
    tokio::fs::rename(&temp, path).await.map_err(|e| e.to_string())
}

/// Записує в manifest.json актуальні шляхи картинок (після завантаження чи видалення).
async fn sync_manifest_images(t: &Target) -> Result<(), String> {
    let Some(manifest) = read_manifest_value(&t.base).await else {
        return Ok(());
    };
    let images = images_on_disk(&t.base, &raw_dir(&t.remote, t.instance.as_deref()));
    let next = merge::apply_fields(Some(&manifest), vec![("images", Value::Object(images))]);
    if next != manifest {
        write_json(&t.base.join("manifest.json"), &next).await?;
    }
    Ok(())
}

/// Технічні дані (`files`: шляхи, SHA-256, розміри) зі сканування pack/; метадані не чіпаються.
async fn refresh_files(t: &Target) -> Result<bool, String> {
    let Some(manifest) = read_manifest_value(&t.base).await else {
        return Ok(false);
    };
    let (base, url) = (t.base.clone(), raw_base(&t.remote, t.instance.as_deref()));
    let Ok(Ok(files)) = tokio::task::spawn_blocking(move || scan_pack(&base, &url)).await else {
        return Ok(false);
    };
    let next = merge::with_files(&manifest, serde_json::to_value(files).map_err(|e| e.to_string())?);
    if next == manifest {
        return Ok(false);
    }
    write_json(&t.base.join("manifest.json"), &next).await?;
    Ok(true)
}

/// Host / Origin лише нашого локального порту: захист від DNS-rebinding і запитів з інших сайтів.
fn host_allowed(host: &str, port: u16) -> bool {
    host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
}

fn origin_allowed(origin: Option<&str>, port: u16) -> bool {
    match origin {
        None => true,
        Some(origin) => origin
            .strip_prefix("http://")
            .is_some_and(|host| host_allowed(host, port)),
    }
}

async fn guard(request: Request, next: Next) -> Response {
    let Some(port) = PORT.get().copied() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let host_ok = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| host_allowed(h, port));
    let origin = request.headers().get(header::ORIGIN).map(|v| v.to_str().unwrap_or("\u{0}"));
    if host_ok && origin_allowed(origin, port) {
        next.run(request).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

async fn index() -> Html<&'static str> {
    Html(include_str!("index.html"))
}

/// Короткі відомості про збірку з її manifest.json (для перемикача).
fn instance_summary(root: &FsPath, id: &str) -> Value {
    let manifest = std::fs::read_to_string(root.join("instances").join(id).join("manifest.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    let field = |key: &str| manifest.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    json!({
        "id": id,
        "name": field("name"),
        "version": field("version"),
        "minecraft_version": field("minecraft_version"),
        "loader": manifest.pointer("/loader/type").and_then(Value::as_str).unwrap_or(""),
    })
}

async fn info(State(state): State<Shared>) -> ApiResult {
    let repo = match state.repo.read().map(|guard| guard.clone()) {
        Ok(Ok(repo)) => repo,
        Ok(Err(error)) => {
            return Ok(Json(json!({
                "ok": false,
                "error": error,
                "version": env!("CARGO_PKG_VERSION"),
                "has_token": read_token().is_some(),
                "recent": settings::recent_repos().iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                "packs_dir": settings::packs_dir().display().to_string(),
            })))
        }
        Err(_) => return Err(fail("внутрішня помилка стану")),
    };
    let root = repo.root.clone();
    let instances: Vec<Value> = if repo.multi {
        tokio::task::spawn_blocking(move || {
            list_instances(&root)
                .unwrap_or_default()
                .iter()
                .map(|id| instance_summary(&root, id))
                .collect()
        })
        .await
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(Json(json!({
        "ok": true,
        "owner": repo.remote.owner,
        "repo": repo.remote.repo,
        "branch": repo.remote.branch,
        "root": repo.root.display().to_string(),
        "multi": repo.multi,
        "instance": repo.instance,
        "instances": instances,
        "version": env!("CARGO_PKG_VERSION"),
        "has_token": read_token().is_some(),
        "recent": settings::recent_repos().iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "packs_dir": settings::packs_dir().display().to_string(),
    })))
}

#[derive(Deserialize)]
struct ConnectBody {
    /// `owner/repo`, посилання на GitHub або лише назва (тоді власник — з токена).
    #[serde(default)]
    repo: String,
    /// Папка вже клонованого репозиторію на цьому ПК.
    #[serde(default)]
    path: String,
    #[serde(default)]
    token: String,
}

fn valid_repo_part(part: &str) -> bool {
    !part.is_empty() && part.len() <= 100 && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) && part != "." && part != ".."
}

/// `owner/repo` з того, що ввів автор.
fn parse_repo_input(input: &str, login: Option<&str>) -> Result<(String, String), String> {
    let input = input.trim();
    if let Some(found) = parse_github_url(input) {
        return Ok(found);
    }
    let input = input.trim_end_matches('/');
    let input = input.strip_suffix(".git").unwrap_or(input);
    let (owner, repo) = match input.split_once('/') {
        Some((owner, repo)) => (owner.to_string(), repo.to_string()),
        None => (
            login.ok_or("вкажи репозиторій як власник/назва, наприклад myname/terrapolis-myteam")?.to_string(),
            input.to_string(),
        ),
    };
    if valid_repo_part(&owner) && valid_repo_part(&repo) {
        Ok((owner, repo))
    } else {
        Err("некоректна назва репозиторію: очікується власник/назва (латиниця, цифри, -, _ і .)".to_string())
    }
}

/// Перевіряє доступ токена до репозиторію: `(owner, repo)` з правильним регістром.
async fn github_repo(client: &reqwest::Client, token: &str, owner: &str, repo: &str) -> Result<(String, String), String> {
    let response = client
        .get(format!("https://api.github.com/repos/{owner}/{repo}"))
        .header("Authorization", format!("Bearer {token}"))
        .header("User-Agent", "manifest-builder")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("немає зв'язку з GitHub: {e}"))?;
    if response.status() == StatusCode::NOT_FOUND {
        return Err(format!("репозиторій {owner}/{repo} не знайдено або токен не має до нього доступу"));
    }
    if !response.status().is_success() {
        return Err(format!("GitHub відповів {}", response.status()));
    }
    let value: Value = response.json().await.map_err(|e| e.to_string())?;
    if value.pointer("/permissions/push").and_then(Value::as_bool) == Some(false) {
        return Err(format!("токен не має права запису в {owner}/{repo} (потрібно Contents: Read and write)"));
    }
    let full = value.get("full_name").and_then(Value::as_str).unwrap_or_default();
    Ok(full
        .split_once('/')
        .map(|(o, r)| (o.to_string(), r.to_string()))
        .unwrap_or_else(|| (owner.to_string(), repo.to_string())))
}

/// Чи дивиться origin цієї папки на `owner/repo`.
async fn origin_is(dir: &FsPath, owner: &str, repo: &str) -> bool {
    match git_stdout(dir, &["remote", "get-url", "origin"]).await.ok().and_then(|url| parse_github_url(&url)) {
        Some((o, r)) => o.eq_ignore_ascii_case(owner) && r.eq_ignore_ascii_case(repo),
        None => false,
    }
}

/// Клонує `owner/repo` у `Документи\Terrapolis Packs` (або бере вже клонований).
async fn clone_repo(owner: &str, repo: &str, token: &str) -> Result<PathBuf, String> {
    let parent = settings::packs_dir();
    tokio::fs::create_dir_all(&parent).await.map_err(|e| format!("{}: {e}", parent.display()))?;
    for name in [repo.to_string(), format!("{owner}-{repo}")] {
        let dir = parent.join(&name);
        if dir.join(".git").exists() {
            if origin_is(&dir, owner, repo).await {
                return Ok(dir);
            }
            continue;
        }
        if dir.exists() {
            continue;
        }
        let url = format!("https://x-access-token:{token}@github.com/{owner}/{repo}.git");
        git(&parent, &["clone", &url, &name]).await.map_err(|e| mask_secrets(&e.replace(token, "***")))?;
        // Токен не лишається в .git/config: push/pull підставляють його з налаштувань.
        git(&dir, &["remote", "set-url", "origin", &format!("https://github.com/{owner}/{repo}.git")]).await?;
        return Ok(dir);
    }
    Err(format!("у {} вже є інші папки {repo} — вкажи шлях до потрібної вручну", parent.display()))
}

/// Підключає репозиторій збірок автора: за назвою (клонує) або за шляхом до наявної копії.
async fn connect(State(state): State<Shared>, Json(body): Json<ConnectBody>) -> ApiResult {
    let _guard = state.lock.lock().await;
    let token_in = body.token.trim();
    let mut login = None;
    if !token_in.is_empty() {
        if token_in.len() > 255 || token_in.chars().any(char::is_whitespace) {
            return Err(fail("токен порожній або містить пробіли"));
        }
        login = Some(github_login(&state.client, token_in).await.map_err(fail)?);
        settings::set_token(Some(token_in)).map_err(fail)?;
    }
    let root = if !body.path.trim().is_empty() {
        let dir = PathBuf::from(body.path.trim());
        if !dir.is_dir() {
            return Err(fail("папку не знайдено"));
        }
        find_root(&dir).await.map_err(fail)?
    } else {
        let token = read_token().ok_or_else(|| fail("спершу вкажи GitHub Token"))?;
        if login.is_none() {
            login = github_login(&state.client, &token).await.ok();
        }
        let (owner, repo) = parse_repo_input(&body.repo, login.as_deref()).map_err(fail)?;
        let (owner, repo) = github_repo(&state.client, &token, &owner, &repo).await.map_err(fail)?;
        clone_repo(&owner, &repo, &token).await.map_err(fail)?
    };
    // Порожній репозиторій стає проєктом із кількома збірками.
    if !root.join("instances").is_dir() && !root.join("pack").is_dir() {
        tokio::fs::create_dir_all(root.join("instances")).await.map_err(fail)?;
    }
    let remote = detect_remote(&root).await.map_err(fail)?;
    let (multi, instance) = pick_instance(&root, None).map_err(fail)?;
    if let Some(name) = &instance {
        for dir in MANAGED_DIRS {
            let _ = tokio::fs::create_dir_all(root.join("instances").join(name).join("pack").join(dir)).await;
        }
    }
    settings::migrate_legacy_token(&root);
    ensure_ignored(&root, settings::LEGACY_TOKEN).await;
    settings::remember_repo(&root);
    let shown = root.display().to_string();
    state.set_repo(Repo { root, remote: remote.clone(), multi, instance });
    Ok(Json(json!({ "root": shown, "owner": remote.owner, "repo": remote.repo })))
}

#[derive(Deserialize)]
struct SelectBody {
    id: String,
}

/// Перемикач збірок у шапці.
async fn select_instance(State(state): State<Shared>, Json(body): Json<SelectBody>) -> ApiResult {
    let _guard = state.lock.lock().await;
    let mut repo = state.repo()?;
    if !repo.multi {
        return Err(fail("у цьому репозиторії одна збірка"));
    }
    let root = repo.root.clone();
    let list = tokio::task::spawn_blocking(move || list_instances(&root))
        .await
        .map_err(fail)?
        .map_err(fail)?;
    if !list.contains(&body.id) {
        return Err(fail(format!("збірки «{}» немає в instances/", body.id)));
    }
    let base = repo.root.join("instances").join(&body.id);
    for dir in MANAGED_DIRS {
        let _ = tokio::fs::create_dir_all(base.join("pack").join(dir)).await;
    }
    repo.instance = Some(body.id.clone());
    state.set_repo(repo);
    Ok(Json(json!({ "instance": body.id })))
}

#[derive(Deserialize)]
struct CreateBody {
    id: String,
    #[serde(default)]
    name: String,
}

/// id нової збірки: як папка в instances/ і частина URL. Латиниця в нижньому регістрі, цифри, `-`, `_`.
fn valid_instance_id(id: &str) -> bool {
    const RESERVED: [&str; 6] = ["con", "prn", "aux", "nul", "com1", "lpt1"];
    let len_ok = (2..=40).contains(&id.len());
    let first_ok = id.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let chars_ok = id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'));
    len_ok && first_ok && chars_ok && !RESERVED.contains(&id)
}

/// «+ Нова збірка»: instances/<id>/ з pack/ і стартовим manifest.json; одразу стає вибраною.
async fn create_instance(State(state): State<Shared>, Json(body): Json<CreateBody>) -> ApiResult {
    let _guard = state.lock.lock().await;
    let mut repo = state.repo()?;
    let id = body.id.trim().to_lowercase();
    if !valid_instance_id(&id) {
        return Err(fail("id збірки: 2–40 символів, латиниця a–z, цифри, - і _ (з літери чи цифри)"));
    }
    let name = commit_line(&body.name);
    let name = if name.is_empty() { id.clone() } else { name.chars().take(64).collect() };
    let instances = repo.root.join("instances");
    if !repo.multi && repo.root.join("pack").is_dir() {
        return Err(fail("репозиторій містить одну збірку в корені (pack/) — нові збірки додаються лише в репозиторії з instances/"));
    }
    let base = instances.join(&id);
    if base.exists() {
        return Err(fail(format!("збірка «{id}» вже існує")));
    }
    for dir in MANAGED_DIRS {
        tokio::fs::create_dir_all(base.join("pack").join(dir)).await.map_err(fail)?;
    }
    let manifest = json!({
        "name": name,
        "version": "",
        "minecraft_version": "1.20.1",
        "loader": { "type": "forge", "version": "" },
        "files": [],
    });
    let text = serde_json::to_string_pretty(&manifest).map_err(fail)?;
    tokio::fs::write(base.join("manifest.json"), text).await.map_err(fail)?;
    repo.multi = true;
    repo.instance = Some(id.clone());
    state.set_repo(repo);
    Ok(Json(json!({ "instance": id })))
}

async fn auth_status(State(state): State<Shared>) -> ApiResult {
    let Some(token) = read_token() else {
        return Ok(Json(json!({ "logged_in": false })));
    };
    match github_login(&state.client, &token).await {
        Ok(login) => Ok(Json(json!({ "logged_in": true, "login": login }))),
        Err(error) => Ok(Json(json!({ "logged_in": false, "error": error }))),
    }
}

async fn auth_login(State(state): State<Shared>, Json(body): Json<TokenBody>) -> ApiResult {
    let token = body.token.trim().to_string();
    if token.is_empty() || token.chars().any(|c| c.is_whitespace()) {
        return Err(fail("токен порожній або містить пробіли"));
    }
    if token.len() > 255 {
        return Err(fail("задовгий токен"));
    }
    let login = github_login(&state.client, &token)
        .await
        .map_err(|e| fail(e))?;
    settings::set_token(Some(&token)).map_err(fail)?;
    Ok(Json(json!({ "login": login })))
}

async fn auth_logout(State(state): State<Shared>) -> ApiResult {
    settings::set_token(None).map_err(fail)?;
    if let Ok(repo) = state.repo() {
        let _ = tokio::fs::remove_file(repo.root.join(settings::LEGACY_TOKEN)).await;
    }
    Ok(Json(json!({ "ok": true })))
}

/// manifest.json усіх збірок репозиторію (відносні шляхи з `/`).
fn manifest_paths(root: &FsPath, multi: bool) -> Vec<String> {
    if !multi {
        return vec!["manifest.json".to_string()];
    }
    list_instances(root)
        .unwrap_or_default()
        .into_iter()
        .map(|id| format!("instances/{id}/manifest.json"))
        .collect()
}

/// Копія локального manifest.json перед синхронізацією (`.mb-backup/<час>/…`, у .gitignore).
fn backup_manifest(root: &FsPath, stamp: u128, relative: &str, text: &str) {
    let path = root.join(BACKUP_DIR).join(stamp.to_string()).join(relative);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, text);
    // Лишаємо 10 останніх копій.
    if let Ok(entries) = std::fs::read_dir(root.join(BACKUP_DIR)) {
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        let extra = dirs.len().saturating_sub(10);
        for old in dirs.into_iter().take(extra) {
            let _ = std::fs::remove_dir_all(old);
        }
    }
}

struct LocalManifest {
    relative: String,
    text: String,
    local: Value,
    head: Option<Value>,
}

/// Синхронізація з GitHub без втрати даних: локальні правки manifest.json відкладаються,
/// виконується `git pull`, потім метадані зливаються (заповнені поля зберігаються),
/// а технічні дані (`files`) перераховуються зі сканування pack/.
async fn sync(State(state): State<Shared>) -> ApiResult {
    let repo = state.repo()?;
    let _guard = state.lock.lock().await;
    ensure_ignored(&repo.root, &format!("{BACKUP_DIR}/")).await;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();

    let mut saved: Vec<LocalManifest> = Vec::new();
    for relative in manifest_paths(&repo.root, repo.multi) {
        let path = repo.root.join(&relative);
        let Ok(text) = tokio::fs::read_to_string(&path).await else { continue };
        // Пошкоджений файл не чіпаємо: git сам повідомить про конфлікт.
        let Ok(local) = serde_json::from_str::<Value>(&text) else { continue };
        let status = git_stdout(&repo.root, &["status", "--porcelain", "--", &relative]).await.unwrap_or_default();
        if status.trim().is_empty() {
            continue;
        }
        let head = git_stdout(&repo.root, &["show", &format!("HEAD:{relative}")])
            .await
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        backup_manifest(&repo.root, stamp, &relative, &text);
        // Відкладаємо локальну версію, щоб pull не зупинився на «local changes would be overwritten».
        let aside = if status.trim_start().starts_with("??") {
            tokio::fs::remove_file(&path).await.map_err(|e| e.to_string())
        } else {
            git(&repo.root, &["checkout", "--", &relative]).await.map(|_| ())
        };
        if let Err(error) = aside {
            for item in &saved {
                let _ = tokio::fs::write(repo.root.join(&item.relative), &item.text).await;
            }
            return Err(fail(format!("{relative}: {error}")));
        }
        saved.push(LocalManifest { relative, text, local, head });
    }

    let pulled = remote_op(&repo.root, &repo.remote, "pull").await;
    let mut preserved = Vec::new();
    for item in &saved {
        let path = repo.root.join(&item.relative);
        if pulled.is_err() {
            // pull не вдався — повертаємо все як було.
            let _ = tokio::fs::write(&path, &item.text).await;
            continue;
        }
        let remote = tokio::fs::read_to_string(&path)
            .await
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        if let Some(merged) = merge::merge_after_pull(item.head.as_ref(), Some(&item.local), remote.as_ref()) {
            if let Some(parent) = path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            write_json(&path, &merged).await.map_err(fail)?;
        }
        preserved.push(item.relative.clone());
    }
    let output = pulled.map_err(|e| fail(format!("git pull: {e}")))?;

    let files_updated = match state.target() {
        Ok(t) => refresh_files(&t).await.unwrap_or(false),
        Err(_) => false,
    };
    let message = if output.is_empty() { "Готово".to_string() } else { output };
    Ok(Json(json!({ "message": message, "preserved": preserved, "files_updated": files_updated })))
}

async fn get_meta(State(state): State<Shared>) -> ApiResult {
    let t = state.target()?;
    let meta = read_meta(&t.base).await;
    let mut value = json!(meta);
    value["has_author_icon"] = json!(t.base.join(AUTHOR_ICON).is_file());
    value["has_icon"] = json!(t.base.join("icon.png").is_file());
    value["background"] = json!(BACKGROUNDS.iter().find(|name| t.base.join(name).is_file()));
    value["frames"] = json!(count_frames(&t.base));
    value["images"] = json!(images_on_disk(&t.base, &raw_dir(&t.remote, t.instance.as_deref())));
    Ok(Json(value))
}

/// Скільки кадрів слайд-шоу `1.png..N.png` (вони мають пріоритет над фоном у лаунчері).
fn count_frames(base: &FsPath) -> usize {
    (1..=64).take_while(|n| base.join(format!("{n}.png")).is_file()).count()
}

fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Прев'ю icon.png / фону / autor.png.
async fn get_media(State(state): State<Shared>, Path(kind): Path<String>) -> Response {
    let (Ok(t), Some(media)) = (state.target(), media_kind(&kind)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    for name in media.names {
        if let Ok(bytes) = tokio::fs::read(t.base.join(name)).await {
            let mime = match name.rsplit('.').next() {
                Some("jpg") => "image/jpeg",
                Some("webp") => "image/webp",
                _ => "image/png",
            };
            return ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-store")], bytes).into_response();
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

/// Завантажує зображення (PNG, JPG або WebP) поруч із manifest.json і прописує його в маніфест.
/// Іконки лаунчер читає лише як PNG — JPG/WebP конвертуються. Для фону прибирає інші
/// запасні імена, інакше лаунчер показав би старий файл. Файл потрапляє в коміт під час публікації.
async fn upload_media(State(state): State<Shared>, Path(kind): Path<String>, mut multipart: Multipart) -> ApiResult {
    let t = state.target()?;
    let media = media_kind(&kind).ok_or_else(|| fail("невідомий тип зображення"))?;
    let field = multipart
        .next_field()
        .await
        .map_err(fail)?
        .ok_or_else(|| fail("файл не надіслано"))?;
    let bytes = field.bytes().await.map_err(fail)?;
    if bytes.len() > media.limit {
        return Err(fail(format!("файл завеликий (до {} КБ)", media.limit / 1024)));
    }
    let Some(format) = image_type(&bytes) else {
        return Err(fail("потрібен файл .png, .jpg або .webp"));
    };
    let (name, bytes) = match media.png_side {
        Some(side) => {
            let data = if format == "png" && bytes.len() <= 1024 * 1024 && image::load_from_memory(&bytes)
                .is_ok_and(|img| img.width() <= side && img.height() <= side)
            {
                bytes.to_vec()
            } else {
                to_png(&bytes, side).map_err(fail)?
            };
            (media.names[0], data)
        }
        None => {
            image::load_from_memory(&bytes).map_err(|e| fail(format!("пошкоджене зображення: {e}")))?;
            let name = match format {
                "png" => "background.png",
                "jpg" => "background.jpg",
                _ => "background.webp",
            };
            (name, bytes.to_vec())
        }
    };
    let _guard = state.lock.lock().await;
    let target = t.base.join(name);
    let temp = t.base.join(format!("{name}.part"));
    tokio::fs::write(&temp, &bytes).await.map_err(fail)?;
    tokio::fs::rename(&temp, &target).await.map_err(fail)?;
    for other in media.names.iter().filter(|other| **other != name) {
        let _ = tokio::fs::remove_file(t.base.join(other)).await;
    }
    sync_manifest_images(&t).await.map_err(fail)?;
    let url = format!("{}/{}", raw_dir(&t.remote, t.instance.as_deref()), encode_segment(name));
    Ok(Json(json!({ "saved": name, "url": url })))
}

async fn delete_media(State(state): State<Shared>, Path(kind): Path<String>) -> ApiResult {
    let t = state.target()?;
    let media = media_kind(&kind).ok_or_else(|| fail("невідомий тип зображення"))?;
    let _guard = state.lock.lock().await;
    for name in media.names {
        let _ = tokio::fs::remove_file(t.base.join(name)).await;
    }
    sync_manifest_images(&t).await.map_err(fail)?;
    Ok(Json(json!({ "deleted": kind })))
}

/* ═══════════════ менеджер модів ═══════════════ */

/// Записи manifest.json на GitHub Releases: шлях → (url, розмір).
fn release_map(base: &FsPath) -> HashMap<String, (String, u64)> {
    let Ok(text) = std::fs::read_to_string(base.join("manifest.json")) else {
        return HashMap::new();
    };
    let Ok(previous) = serde_json::from_str::<PreviousManifest>(&text) else {
        return HashMap::new();
    };
    previous
        .files
        .into_iter()
        .filter(|file| file.url.contains("/releases/download/"))
        .map(|file| (file.path, (file.url, file.size)))
        .collect()
}

/// Лише ім'я, розмір і стан файлу: jar-архіви не відкриваються, тож список миттєвий.
fn list_mods_blocking(base: &FsPath) -> Result<Vec<Value>, String> {
    let dir = base.join("pack").join("mods");
    let releases = release_map(base);
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if dir.is_dir() {
        for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().to_string();
            let lower = name.to_lowercase();
            let enabled = lower.ends_with(".jar");
            if !entry.file_type().map_err(|e| e.to_string())?.is_file() || is_ignored(&name) || !(enabled || lower.ends_with(".jar.disabled")) {
                continue;
            }
            let size = entry.metadata().map_err(|e| e.to_string())?.len();
            seen.insert(format!("mods/{}", name.trim_end_matches(".disabled")));
            out.push(json!({
                "file": name,
                "size": size,
                "enabled": enabled,
                "big": size >= GITHUB_FILE_LIMIT,
                "broken": size == 0,
                "release_url": Value::Null,
            }));
        }
    }
    // Файли, винесені в GitHub Releases (у pack/ їх уже немає).
    for (path, (url, size)) in releases {
        if let Some(name) = path.strip_prefix("mods/").filter(|name| !name.contains('/')) {
            if seen.contains(&path) {
                continue;
            }
            out.push(json!({
                "file": name,
                "size": size,
                "enabled": true,
                "big": true,
                "broken": false,
                "release_url": url,
            }));
        }
    }
    out.sort_by_key(|item| item["file"].as_str().unwrap_or("").to_lowercase());
    Ok(out)
}

async fn list_mods(State(state): State<Shared>) -> ApiResult {
    let t = state.target()?;
    let base = t.base.clone();
    let list = tokio::task::spawn_blocking(move || list_mods_blocking(&base))
        .await
        .map_err(fail)?
        .map_err(fail)?;
    Ok(Json(json!(list)))
}

#[derive(Deserialize)]
struct ModFileBody {
    file: String,
}

/// Одне ім'я файлу в pack/mods (без підпапок).
fn mod_file(base: &FsPath, file: &str) -> Result<PathBuf, Failure> {
    if !is_clean_part(file) || file.contains('/') || is_ignored(file) {
        return Err(fail("небезпечне ім'я файлу"));
    }
    Ok(base.join("pack").join("mods").join(file))
}

/// Вмикає / вимикає мод перейменуванням `x.jar` ↔ `x.jar.disabled`.
async fn toggle_mod(State(state): State<Shared>, Json(body): Json<ModFileBody>) -> ApiResult {
    let t = state.target()?;
    let lower = body.file.to_lowercase();
    let next = if lower.ends_with(".jar.disabled") {
        body.file.get(..body.file.len() - ".disabled".len()).ok_or_else(|| fail("некоректне ім'я файлу"))?.to_string()
    } else if lower.ends_with(".jar") {
        format!("{}.disabled", body.file)
    } else {
        return Err(fail("вмикати й вимикати можна лише .jar"));
    };
    let from = mod_file(&t.base, &body.file)?;
    let to = mod_file(&t.base, &next)?;
    let _guard = state.lock.lock().await;
    if !from.is_file() {
        return Err(fail("файл не знайдено"));
    }
    if to.exists() {
        return Err(fail(format!("{next} уже існує — прибери дублікат")));
    }
    tokio::fs::rename(&from, &to).await.map_err(fail)?;
    Ok(Json(json!({ "file": next, "enabled": !next.to_lowercase().ends_with(".disabled") })))
}

#[derive(Deserialize)]
struct ReleaseBody {
    /// Шлях у pack/: `mods/big.jar`.
    path: String,
    url: String,
}

/// Пряме посилання на файл у GitHub Releases: `https://github.com/<owner>/<repo>/releases/download/<tag>/<file>`.
fn valid_release_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://github.com/") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    url.len() <= 500
        && !url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '\\'))
        && parts.len() == 6
        && parts[2] == "releases"
        && parts[3] == "download"
        && parts.iter().all(|part| !part.is_empty() && *part != ".." && *part != ".")
}

/// Файл понад 100 МБ: записуємо в manifest.json посилання на GitHub Releases (SHA-256 і розмір
/// з локального файлу) і переносимо файл з pack/ у .release-files/ (в .gitignore), щоб git його не взяв.
async fn set_release(State(state): State<Shared>, Json(body): Json<ReleaseBody>) -> ApiResult {
    let t = state.target()?;
    let url = body.url.trim().to_string();
    if !valid_release_url(&url) {
        return Err(fail("потрібне пряме посилання https://github.com/<owner>/<repo>/releases/download/<tag>/<file>"));
    }
    if !is_allowed_path(&body.path) || body.path == "servers.dat" {
        return Err(fail("небезпечний шлях"));
    }
    let source = safe_join(&t.base.join("pack"), &body.path)?;
    if !source.is_file() {
        return Err(fail("файл не знайдено в pack/"));
    }
    let _guard = state.lock.lock().await;
    let hash_source = source.clone();
    let (sha256, size) = tokio::task::spawn_blocking(move || {
        let size = std::fs::metadata(&hash_source).map_err(|e| e.to_string())?.len();
        hash_file(&hash_source).map(|hash| (hash, size))
    })
    .await
    .map_err(fail)?
    .map_err(fail)?;

    let manifest_path = t.base.join("manifest.json");
    let mut manifest: Value = match tokio::fs::read_to_string(&manifest_path).await {
        Ok(text) => serde_json::from_str(&text).map_err(|e| fail(format!("manifest.json пошкоджений: {e}")))?,
        Err(_) => json!({ "files": [] }),
    };
    if !manifest.get("files").is_some_and(Value::is_array) {
        manifest["files"] = json!([]);
    }
    let files = manifest["files"].as_array_mut().ok_or_else(|| fail("manifest.json: files"))?;
    files.retain(|file| file.get("path").and_then(Value::as_str) != Some(body.path.as_str()));
    files.push(json!({ "path": body.path, "sha256": sha256, "size": size, "url": url }));
    let text = serde_json::to_string_pretty(&manifest).map_err(fail)?;
    tokio::fs::write(&manifest_path, text).await.map_err(fail)?;

    ensure_ignored(&t.root, &format!("{RELEASE_CACHE}/")).await;
    let cache = t.root.join(RELEASE_CACHE).join(t.instance.as_deref().unwrap_or("_root"));
    let moved = safe_join(&cache, &body.path)?;
    if let Some(parent) = moved.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(fail)?;
    }
    tokio::fs::rename(&source, &moved).await.map_err(fail)?;
    Ok(Json(json!({ "path": body.path, "sha256": sha256, "size": size, "moved_to": format!("{RELEASE_CACHE}/…/{}", body.path) })))
}

/// Прибирає запис GitHub Releases з manifest.json (файл у .release-files/ лишається).
async fn delete_release(State(state): State<Shared>, Query(query): Query<HashMap<String, String>>) -> ApiResult {
    let t = state.target()?;
    let path = query.get("path").ok_or_else(|| fail("не вказано path"))?;
    if !is_allowed_path(path) {
        return Err(fail("небезпечний шлях"));
    }
    let _guard = state.lock.lock().await;
    let manifest_path = t.base.join("manifest.json");
    let text = tokio::fs::read_to_string(&manifest_path).await.map_err(fail)?;
    let mut manifest: Value = serde_json::from_str(&text).map_err(|e| fail(format!("manifest.json пошкоджений: {e}")))?;
    if let Some(files) = manifest.get_mut("files").and_then(Value::as_array_mut) {
        files.retain(|file| file.get("path").and_then(Value::as_str) != Some(path.as_str()));
    }
    let text = serde_json::to_string_pretty(&manifest).map_err(fail)?;
    tokio::fs::write(&manifest_path, text).await.map_err(fail)?;
    Ok(Json(json!({ "deleted": path })))
}

/* ═══════════════ вибір папки ═══════════════ */

#[derive(Deserialize)]
struct PickFolderBody {
    /// Папка, з якої відкривається діалог (вміст поля вводу).
    #[serde(default)]
    start: String,
    /// Заголовок діалогу мовою інтерфейсу.
    #[serde(default)]
    title: String,
}

/// Нативний діалог Windows «Огляд папок» через PowerShell (`FolderBrowserDialog`), без
/// додаткових залежностей. Шлях і заголовок передаються змінними середовища, а не в тексті
/// скрипта, тож лапки в них нічого не ламають. `None` — користувач натиснув «Скасувати».
#[cfg(windows)]
async fn pick_folder_dialog(start: &str, title: &str) -> Result<Option<String>, String> {
    const SCRIPT: &str = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
        Add-Type -AssemblyName System.Windows.Forms; \
        [System.Windows.Forms.Application]::EnableVisualStyles(); \
        $dialog = New-Object System.Windows.Forms.FolderBrowserDialog; \
        $dialog.Description = $env:MB_PICK_TITLE; \
        $dialog.ShowNewFolderButton = $false; \
        if ($env:MB_PICK_START -and (Test-Path -LiteralPath $env:MB_PICK_START -PathType Container)) { $dialog.SelectedPath = $env:MB_PICK_START }; \
        $owner = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true; ShowInTaskbar = $false }; \
        if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) { [Console]::Out.Write($dialog.SelectedPath) }; \
        $owner.Dispose()";
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-STA", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .env("MB_PICK_START", start)
        .env("MB_PICK_TITLE", title)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide(&mut command);
    let output = command
        .output()
        .await
        .map_err(|e| format!("не вдалося відкрити діалог вибору папки (PowerShell): {e}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("діалог вибору папки завершився з помилкою: {error}"));
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!path.is_empty()).then_some(path))
}

#[cfg(not(windows))]
async fn pick_folder_dialog(_start: &str, _title: &str) -> Result<Option<String>, String> {
    Err("вибір папки через діалог доступний лише у Windows — встав шлях вручну".to_string())
}

/// Кнопка «Огляд» у вікні підключення репозиторію.
async fn pick_folder(Json(body): Json<PickFolderBody>) -> ApiResult {
    let title = match body.title.trim() {
        "" => "Обери папку клонованого репозиторію збірок",
        title => title,
    };
    let title: String = title.chars().take(200).collect();
    let start: String = body.start.trim().chars().take(400).collect();
    let path = pick_folder_dialog(&start, &title).await.map_err(fail)?;
    Ok(Json(json!({ "path": path })))
}

async fn list_files(State(state): State<Shared>, Path(category): Path<String>) -> ApiResult {
    let t = state.target()?;
    let dir = category_dir(&t.base, &category)?;
    let items = tokio::task::spawn_blocking(move || walk(&dir))
        .await
        .map_err(|e| fail(e))?
        .map_err(|e| fail(e))?;
    let list: Vec<Value> = items
        .into_iter()
        .map(|(name, size)| json!({ "name": name, "size": size }))
        .collect();
    Ok(Json(json!(list)))
}

async fn upload_files(
    State(state): State<Shared>,
    Path(category): Path<String>,
    mut multipart: Multipart,
) -> ApiResult {
    let t = state.target()?;
    let dir = category_dir(&t.base, &category)?;
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| fail(e))?;
    let mut saved: Vec<String> = Vec::new();
    while let Some(mut field) = multipart.next_field().await.map_err(|e| fail(e))? {
        let Some(file_name) = field.file_name().map(|s| s.to_string()) else {
            continue;
        };
        let name = file_name
            .rsplit(|c: char| c == '/' || c == '\\')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if !is_clean_part(&name) || is_ignored(&name) {
            return Err(fail(format!("недопустиме ім'я файлу: {file_name}")));
        }
        let target = dir.join(&name);
        let temp = dir.join(format!("{name}.part"));
        let mut file = tokio::fs::File::create(&temp)
            .await
            .map_err(|e| fail(e))?;
        while let Some(chunk) = field.chunk().await.map_err(|e| fail(e))? {
            file.write_all(&chunk).await.map_err(|e| fail(e))?;
        }
        file.flush().await.map_err(|e| fail(e))?;
        drop(file);
        tokio::fs::rename(&temp, &target)
            .await
            .map_err(|e| fail(e))?;
        saved.push(name);
    }
    Ok(Json(json!({ "saved": saved })))
}

async fn delete_file(
    State(state): State<Shared>,
    Path(category): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let t = state.target()?;
    let dir = category_dir(&t.base, &category)?;
    let name = query
        .get("name")
        .ok_or_else(|| fail("не вказано name"))?;
    let path = safe_join(&dir, name)?;
    if !path.is_file() {
        return Err(fail("файл не знайдено"));
    }
    tokio::fs::remove_file(&path).await.map_err(|e| fail(e))?;
    Ok(Json(json!({ "deleted": name })))
}

async fn list_configs(State(state): State<Shared>) -> ApiResult {
    let t = state.target()?;
    let dir = t.base.join("pack").join("config");
    let items = tokio::task::spawn_blocking(move || walk(&dir))
        .await
        .map_err(|e| fail(e))?
        .map_err(|e| fail(e))?;
    let list: Vec<Value> = items
        .into_iter()
        .filter(|(name, _)| is_config_file(name))
        .map(|(name, size)| json!({ "name": name, "size": size }))
        .collect();
    Ok(Json(json!(list)))
}

async fn read_config(
    State(state): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let t = state.target()?;
    let relative = query
        .get("path")
        .ok_or_else(|| fail("не вказано path"))?;
    let path = config_path(&t.base, relative)?;
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|e| fail(format!("не вдалося відкрити файл: {e}")))?;
    if metadata.len() > CONFIG_SIZE_LIMIT {
        return Err(fail("файл завеликий для редактора (понад 5 МБ)"));
    }
    let content = tokio::fs::read_to_string(&path)
        .await
        .map_err(|e| fail(format!("не вдалося прочитати файл як UTF-8: {e}")))?;
    Ok(Json(json!({ "content": content })))
}

async fn write_config(State(state): State<Shared>, Json(body): Json<ConfigBody>) -> ApiResult {
    let t = state.target()?;
    let path = config_path(&t.base, &body.path)?;
    if !path.is_file() {
        return Err(fail("файл не існує"));
    }
    tokio::fs::write(&path, body.content)
        .await
        .map_err(|e| fail(e))?;
    Ok(Json(json!({ "saved": body.path })))
}

async fn list_servers(State(state): State<Shared>) -> ApiResult {
    let t = state.target()?;
    let path = servers_path(&t.base);
    let (_, mut root) = load_servers(&path).await.map_err(|e| fail(e))?;
    let items = servers_mut(&mut root).map_err(|e| fail(e))?;
    let list: Vec<Value> = items
        .iter()
        .map(|item| json!({ "name": server_field(item, "name"), "ip": server_field(item, "ip") }))
        .collect();
    Ok(Json(json!(list)))
}

async fn add_server(State(state): State<Shared>, Json(body): Json<ServerBody>) -> ApiResult {
    let t = state.target()?;
    let name = body.name.trim().to_string();
    let ip = body.ip.trim().to_string();
    if name.is_empty() || ip.is_empty() {
        return Err(fail("потрібні назва та IP"));
    }
    if name.chars().count() > 64 || ip.chars().count() > 128 {
        return Err(fail("задовга назва або адреса"));
    }
    let _guard = state.lock.lock().await;
    let path = servers_path(&t.base);
    let (root_name, mut root) = load_servers(&path).await.map_err(|e| fail(e))?;
    servers_mut(&mut root)
        .map_err(|e| fail(e))?
        .push(Nbt::Compound(vec![
            ("ip".to_string(), Nbt::String(ip)),
            ("name".to_string(), Nbt::String(name)),
        ]));
    save_servers(&path, &root_name, &root)
        .await
        .map_err(|e| fail(e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn delete_server(
    State(state): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let t = state.target()?;
    let index: usize = query
        .get("index")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| fail("некоректний index"))?;
    let _guard = state.lock.lock().await;
    let path = servers_path(&t.base);
    let (root_name, mut root) = load_servers(&path).await.map_err(|e| fail(e))?;
    let items = servers_mut(&mut root).map_err(|e| fail(e))?;
    if index >= items.len() {
        return Err(fail("сервера з таким номером немає"));
    }
    items.remove(index);
    save_servers(&path, &root_name, &root)
        .await
        .map_err(|e| fail(e))?;
    Ok(Json(json!({ "ok": true })))
}

async fn publish(State(state): State<Shared>, Json(body): Json<PublishBody>) -> ApiResult {
    let t = state.target()?;
    let PublishBody { meta, commit_message } = body;
    let _guard = state.lock.lock().await;
    validate_meta(&meta).map_err(|e| fail(e))?;

    ensure_gitattributes(&t.root)
        .await
        .map_err(|e| fail(format!(".gitattributes: {e}")))?;

    let previous = read_meta(&t.base).await;
    let version = next_version(&previous.version);

    let scan_base = t.base.clone();
    let url_base = raw_base(&t.remote, t.instance.as_deref());
    let files = tokio::task::spawn_blocking(move || scan_pack(&scan_base, &url_base))
        .await
        .map_err(|e| fail(e))?
        .map_err(|e| fail(e))?;
    let count = files.len();
    let total_bytes: u64 = files.iter().map(|f| f.size).sum();

    // Оновлюються лише поля форми, картинки й файли: невідомі ключі маніфесту зберігаються.
    let dir_url = raw_dir(&t.remote, t.instance.as_deref());
    let images = images_on_disk(&t.base, &dir_url);
    let tags = clean_tags(&meta.tags);
    let existing = read_manifest_value(&t.base).await;
    let mut fields = vec![
        ("name", json!(meta.name.trim())),
        ("version", json!(version)),
        ("minecraft_version", json!(meta.minecraft_version.trim())),
        ("loader", json!({ "type": meta.loader_type, "version": meta.loader_version.trim() })),
        ("java_major", json!(meta.java_major)),
        ("recommended_ram_mb", json!(meta.recommended_ram_mb)),
        ("author", json!(meta.author.trim())),
        ("description", json!(meta.description.trim())),
        ("server_address", json!(meta.server_address.trim())),
        ("tags", json!(tags)),
        ("images", Value::Object(images.clone())),
    ];
    // Radmin VPN: snake_case-поля; camelCase-синоніми (ручне редагування) прибираються, інакше
    // лаунчер отримав би одне поле двічі й не прочитав би маніфест.
    fields.extend(meta.vpn_fields());
    fields.extend(["vpnRequired", "vpnNetworkName", "vpnPassword", "vpnHostIp"].map(|key| (key, Value::Null)));
    let manifest = merge::apply_fields(existing.as_ref(), fields);
    let manifest = merge::with_files(&manifest, serde_json::to_value(&files).map_err(fail)?);

    // Реєстр збірок проєкту (кореневий projects.json): upsert запису цієї збірки за id.
    // Готується до запису маніфесту, щоб помилка реєстру не лишила їх розсинхронізованими.
    let entry = merge::RegistryEntry {
        id: t.instance.clone().unwrap_or_else(|| t.remote.repo.to_lowercase()),
        name: meta.name.trim().to_string(),
        description: meta.description.trim().to_string(),
        version: version.clone(),
        minecraft_version: meta.minecraft_version.trim().to_string(),
        loader: loader_label(&meta.loader_type, meta.loader_version.trim()),
        java: meta.java_major,
        size_mb: total_bytes.div_ceil(1024 * 1024),
        ram_mb: meta.recommended_ram_mb,
        manifest_url: format!("{dir_url}/manifest.json"),
        image: image_url(&images, "background"),
        icon: image_url(&images, "icon"),
        author: meta.author.trim().to_string(),
        author_icon: image_url(&images, "author_icon"),
        server: meta.server_address.trim().to_string(),
        tags,
        vpn: meta.vpn_fields(),
    };
    let (registry, registry_action) = build_registry(&t, &entry).await.map_err(fail)?;

    write_json(&t.base.join("manifest.json"), &manifest).await.map_err(fail)?;
    tokio::fs::write(t.root.join("projects.json"), registry)
        .await
        .map_err(|e| fail(format!("не вдалося записати projects.json: {e}")))?;

    let mut log = vec![
        format!("manifest.json оновлено: версія {version}, файлів {count}"),
        format!("projects.json {registry_action}: запис «{}» (v{version})", entry.id),
    ];

    // Лише ця збірка: незавершені зміни інших збірок не потрапляють у коміт.
    let mut paths: Vec<String> = vec![".gitattributes".to_string()];
    match &t.instance {
        Some(name) => paths.push(format!("instances/{name}")),
        None => {
            paths.push("pack".to_string());
            paths.push("manifest.json".to_string());
            // Зображення в корені: нові, змінені або видалені (тоді вони ще відстежуються git).
            let images = [AUTHOR_ICON, "icon.png"].into_iter().chain(BACKGROUNDS);
            for image in images {
                let tracked = git_stdout(&t.root, &["ls-files", "--", image])
                    .await
                    .is_ok_and(|out| !out.trim().is_empty());
                if t.base.join(image).is_file() || tracked {
                    paths.push(image.to_string());
                }
            }
        }
    }
    paths.push("projects.json".to_string());
    let pathspec: Vec<&str> = paths.iter().map(String::as_str).collect();

    // Спершу -A: фіксує видалені й перейменовані файли (видалений мод, `.jar` → `.jar.disabled`),
    // інакше --renormalize падає на «unable to stat» для відстежуваного, але вже відсутнього файлу.
    let mut add_args = vec!["add", "-A", "--"];
    add_args.extend(&pathspec);
    git(&t.root, &add_args)
        .await
        .map_err(|e| fail(format!("git add: {e}")))?;
    // --renormalize перезаписує в індексі вже відстежені файли за правилом -text,
    // тож на GitHub потрапляють ті самі байти, що й захешовані вище.
    let mut add_args = vec!["add", "--renormalize", "--"];
    add_args.extend(&pathspec);
    git(&t.root, &add_args)
        .await
        .map_err(|e| fail(format!("git add --renormalize: {e}")))?;
    log.push(format!("git add {}: ok", paths.join(" ")));

    let fallback = t.instance.as_deref().unwrap_or(&t.remote.repo);
    let subject = commit_subject(&meta.name, fallback, &version);
    let description = commit_body(&commit_message);
    let mut commit_args = vec!["commit", "-m", subject.as_str()];
    if !description.is_empty() {
        commit_args.extend(["-m", description.as_str()]);
    }
    commit_args.push("--");
    commit_args.extend(&pathspec);
    let mut committed = true;
    match git(&t.root, &commit_args).await {
        Ok(_) => log.push(format!("git commit «{subject}»: ok")),
        Err(error)
            if error.contains("nothing to commit") || error.contains("no changes added") =>
        {
            committed = false;
            log.push("git commit: немає змін для коміту".to_string())
        }
        Err(error) => return Err(fail(format!("git commit: {error}"))),
    }

    remote_op(&t.root, &t.remote, "push")
        .await
        .map_err(|e| fail(format!("git push: {e}")))?;
    log.push(format!("git push origin {}: ok", t.remote.branch));

    Ok(Json(json!({ "version": version, "files": count, "committed": committed, "log": log })))
}

struct Args {
    /// Папка репозиторію з командного рядка; `None` — автопошук.
    dir: Option<PathBuf>,
    instance: Option<String>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut dir = None;
    let mut instance = None;
    while let Some(arg) = args.next() {
        let value = if arg == "--instance" {
            Some(args.next().unwrap_or_default())
        } else {
            arg.strip_prefix("--instance=").map(str::to_string)
        };
        if let Some(value) = value {
            if value.is_empty() || value.starts_with('-') {
                return Err("після --instance вкажи назву збірки".to_string());
            }
            if instance.replace(value).is_some() {
                return Err("--instance вказано двічі".to_string());
            }
        } else if arg.starts_with('-') {
            return Err(format!("невідомий прапорець {arg}"));
        } else if dir.replace(PathBuf::from(&arg)).is_some() {
            return Err(format!("зайвий аргумент {arg}"));
        }
    }
    Ok(Args { dir, instance })
}

async fn find_root(dir: &FsPath) -> Result<PathBuf, String> {
    git_stdout(dir, &["rev-parse", "--show-toplevel"])
        .await
        .map(PathBuf::from)
        .map_err(|error| format!("{} не є git-репозиторієм: {error}", dir.display()))
}

fn list_instances(root: &FsPath) -> Result<Vec<String>, String> {
    let entries = std::fs::read_dir(root.join("instances")).map_err(|e| e.to_string())?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if entry.path().is_dir() && !name.starts_with('.') && is_clean_part(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Git-репозиторій збірок: з `instances/` (кілька збірок) або `pack/` (одна в корені).
fn is_pack_repo(dir: &FsPath) -> bool {
    dir.join(".git").exists() && (dir.join("instances").is_dir() || dir.join("pack").is_dir())
}

/// Автопошук репозиторію збірок (запуск подвійним кліком чи без аргументів):
/// 1) стартові папки та їхні предки; 2) недавні репозиторії з налаштувань;
/// 3) сусідні `terrapolis-*` з `instances/` чи `pack/`; 4) будь-який сусідній git-репозиторій з `instances/`.
fn discover_root(starts: &[PathBuf], recent: &[PathBuf]) -> Option<PathBuf> {
    let mut ancestors: Vec<PathBuf> = Vec::new();
    for start in starts {
        for dir in start.ancestors().take(8) {
            if !ancestors.iter().any(|known| known == dir) {
                ancestors.push(dir.to_path_buf());
            }
        }
    }
    if let Some(found) = ancestors.iter().find(|dir| is_pack_repo(dir)) {
        return Some(found.clone());
    }
    if let Some(found) = recent.iter().find(|dir| is_pack_repo(dir)) {
        return Some(found.clone());
    }
    let siblings = |dir: &PathBuf| -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|entries| entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect())
            .unwrap_or_default();
        found.sort();
        found
    };
    for dir in &ancestors {
        let named = siblings(dir).into_iter().find(|path| {
            let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            name.starts_with("terrapolis-") && is_pack_repo(path)
        });
        if named.is_some() {
            return named;
        }
    }
    for dir in &ancestors {
        let any = siblings(dir).into_iter().find(|path| path.join(".git").exists() && path.join("instances").is_dir());
        if any.is_some() {
            return any;
        }
    }
    None
}

/// Збірка на старті: `--instance` (має існувати) або перша з instances/.
fn pick_instance(root: &FsPath, requested: Option<&str>) -> Result<(bool, Option<String>), String> {
    let multi = root.join("instances").is_dir();
    if !multi {
        return match requested {
            Some(name) => Err(format!("--instance {name}: у репозиторії немає папки instances/")),
            None => Ok((false, None)),
        };
    }
    let available = list_instances(root)?;
    match requested {
        Some(name) if available.iter().any(|item| item == name) => Ok((true, Some(name.to_string()))),
        Some(name) => Err(format!(
            "збірки \"{name}\" немає в instances/. Наявні: {}",
            if available.is_empty() { "жодної".to_string() } else { available.join(", ") }
        )),
        None => Ok((true, available.into_iter().next())),
    }
}

async fn open_repo(args: &Args) -> Result<Repo, String> {
    let root = match &args.dir {
        Some(dir) => find_root(dir).await?,
        None => {
            let mut starts = Vec::new();
            if let Ok(cwd) = std::env::current_dir() {
                starts.push(cwd);
            }
            if let Some(exe_dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(FsPath::to_path_buf)) {
                starts.push(exe_dir);
            }
            starts.push(settings::packs_dir().join("."));
            let found = discover_root(&starts, &settings::recent_repos()).ok_or_else(|| {
                "репозиторій збірок ще не підключено — вкажи свій репозиторій GitHub і токен у панелі \
                 (або запусти manifest-builder <папка-репозиторію>)"
                    .to_string()
            })?;
            find_root(&found).await.unwrap_or(found)
        }
    };
    let remote = detect_remote(&root).await?;
    let (multi, instance) = pick_instance(&root, args.instance.as_deref())?;
    Ok(Repo { root, remote, multi, instance })
}

/// Дописує рядок у .gitignore, якщо його там ще немає (`.admin-token`, `.release-files/`).
async fn ensure_ignored(root: &FsPath, entry: &str) {
    let path = root.join(".gitignore");
    let current = tokio::fs::read_to_string(&path).await.unwrap_or_default();
    if current.lines().any(|line| line.trim() == entry) {
        return;
    }
    let mut next = current;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(entry);
    next.push('\n');
    let _ = tokio::fs::write(&path, next).await;
}

/// Вимикає конвертацію CRLF→LF для файлів збірки: інакше git (core.autocrlf)
/// змінює байти й SHA-256 у manifest.json перестає збігатися з файлом на GitHub.
async fn ensure_gitattributes(root: &FsPath) -> Result<(), String> {
    let rule = if root.join("instances").is_dir() {
        "instances/*/pack/** -text"
    } else {
        "pack/** -text"
    };
    let path = root.join(".gitattributes");
    let current = match tokio::fs::read_to_string(&path).await {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.to_string()),
    };
    let normalized = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
    if current.lines().any(|line| normalized(line) == rule) {
        return Ok(());
    }
    let mut next = current;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(rule);
    next.push('\n');
    tokio::fs::write(&path, next)
        .await
        .map_err(|e| e.to_string())
}

fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// Перший вільний порт з 8080–8099, інакше будь-який вільний.
async fn bind_free_port() -> std::io::Result<tokio::net::TcpListener> {
    for port in FIRST_PORT..=LAST_PORT {
        if let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            return Ok(listener);
        }
    }
    tokio::net::TcpListener::bind(("127.0.0.1", 0)).await
}

/// Подвійний клік: вікно консолі не повинно закритися одразу після помилки.
fn wait_before_exit() {
    eprintln!("Натисни Enter, щоб закрити…");
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

#[tokio::main]
async fn main() {
    // Жодних exit на помилках пошуку: панель відкривається й показує причину.
    let repo = match parse_args(std::env::args().skip(1)) {
        Ok(args) => open_repo(&args).await,
        Err(error) => {
            eprintln!("попередження: {error} — запускаю з автопошуком");
            open_repo(&Args { dir: None, instance: None }).await
        }
    };
    match &repo {
        Ok(repo) => {
            let base = match &repo.instance {
                Some(name) => Some(repo.root.join("instances").join(name)),
                None if !repo.multi => Some(repo.root.clone()),
                None => None,
            };
            if let Some(base) = base {
                for dir in MANAGED_DIRS {
                    let _ = tokio::fs::create_dir_all(base.join("pack").join(dir)).await;
                }
            }
            ensure_ignored(&repo.root, settings::LEGACY_TOKEN).await;
            settings::migrate_legacy_token(&repo.root);
            settings::remember_repo(&repo.root);
            if let Err(error) = ensure_gitattributes(&repo.root).await {
                eprintln!("попередження: не вдалося оновити .gitattributes: {error}");
            }
            println!("Репозиторій: {}", repo.root.display());
            println!(
                "Публікація: {}/{} · {} · {}",
                repo.remote.owner,
                repo.remote.repo,
                repo.remote.branch,
                repo.instance.as_deref().unwrap_or(if repo.multi { "збірок ще немає" } else { "корінь репозиторію" })
            );
        }
        Err(error) => eprintln!("увага: {error}"),
    }

    let client = match reqwest::Client::builder().timeout(Duration::from_secs(20)).build() {
        Ok(client) => client,
        Err(error) => {
            eprintln!("помилка HTTP-клієнта: {error}");
            wait_before_exit();
            return;
        }
    };
    let state: Shared = Arc::new(AppState {
        repo: std::sync::RwLock::new(repo),
        client,
        lock: tokio::sync::Mutex::new(()),
    });

    let app = Router::new()
        .route("/", get(index))
        .route("/api/info", get(info))
        .route("/api/connect", post(connect))
        .route("/api/instance", post(select_instance))
        .route("/api/instances", post(create_instance))
        .route("/api/auth", get(auth_status).post(auth_login).delete(auth_logout))
        .route("/api/sync", post(sync))
        .route("/api/meta", get(get_meta))
        .route("/api/media/:kind", get(get_media).post(upload_media).delete(delete_media))
        .route("/api/mods", get(list_mods))
        .route("/api/mods/toggle", post(toggle_mod))
        .route("/api/release", post(set_release).delete(delete_release))
        .route("/api/pick-folder", post(pick_folder))
        .route("/api/files/:category", get(list_files).post(upload_files).delete(delete_file))
        .route("/api/config", get(list_configs))
        .route("/api/config/file", get(read_config).put(write_config))
        .route("/api/servers", get(list_servers).post(add_server).delete(delete_server))
        .route("/api/publish", post(publish))
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn(guard))
        .with_state(state);

    let listener = match bind_free_port().await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("не вдалося зайняти жоден локальний порт: {error}");
            wait_before_exit();
            return;
        }
    };
    let port = listener.local_addr().map(|addr| addr.port()).unwrap_or(FIRST_PORT);
    let _ = PORT.set(port);
    let url = format!("http://127.0.0.1:{port}");
    println!("Адмін-панель: {url}");
    // MB_NO_BROWSER=1 — без відкриття браузера (запуск як сервіс чи в тестах).
    if std::env::var_os("MB_NO_BROWSER").is_none() {
        open_browser(&url);
    }

    if let Err(error) = axum::serve(listener, app).await {
        eprintln!("помилка сервера: {error}");
        wait_before_exit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_are_allowed_without_traversal() {
        for path in [
            "saves/HW25/level.dat",
            "saves/WINTER DebtHunt v0.5/region/r.0.0.mca",
            "mods/a.jar",
            "servers.dat",
        ] {
            assert!(is_allowed_path(path), "{path}");
        }
        for path in [
            "saves",
            "saves/../mods/a.jar",
            "saves/./w/level.dat",
            "saves//level.dat",
            "C:/saves/w/level.dat",
            "options.txt",
            "logs/latest.log",
        ] {
            assert!(!is_allowed_path(path), "{path}");
        }
    }

    #[test]
    fn commit_messages_are_informative_and_sanitised() {
        assert_eq!(commit_subject("DebtHunt", "inst", "1.0.4"), "DebtHunt | v1.0.4");
        assert_eq!(commit_subject("  ", "debthunt", "1.0.0"), "debthunt | v1.0.0");
        assert_eq!(commit_subject("A\nB\u{0}", "i", "1.0.1"), "A B | v1.0.1");
        assert_eq!(commit_line("  Author icon added\r\n"), "Author icon added");
        assert_eq!(commit_line("--amend"), "--amend");
        assert_eq!(commit_line(&"x".repeat(1000)).len(), COMMIT_TEXT_LIMIT);
        for bad in ["..", ".. ", "a.", "a ", "a:b", ""] {
            assert!(!is_clean_part(bad), "{bad:?}");
        }
    }

    #[test]
    fn world_junk_is_skipped() {
        assert!(is_world_junk("saves/HW25/session.lock"));
        assert!(is_world_junk("saves/w/level.dat_old"));
        assert!(!is_world_junk("saves/w/level.dat"));
        assert!(!is_world_junk("config/session.lock"));
    }

    #[test]
    fn scan_pack_skips_world_junk() {
        let base = std::env::temp_dir().join(format!("mb-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let world = base.join("pack").join("saves").join("W");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("level.dat"), b"level").unwrap();
        std::fs::write(world.join("level.dat_old"), b"old").unwrap();
        std::fs::write(world.join("session.lock"), b"lock").unwrap();
        let files = scan_pack(&base, "https://raw.githubusercontent.com/o/r/main/pack").unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["saves/W/level.dat"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scan_pack_skips_disabled_mods() {
        let base = std::env::temp_dir().join(format!("mb-scan-disabled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mods = base.join("pack").join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("on.jar"), b"a").unwrap();
        std::fs::write(mods.join("off.jar.disabled"), b"b").unwrap();
        let files = scan_pack(&base, "https://raw.githubusercontent.com/o/r/main/pack").unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["mods/on.jar"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn commit_subject_and_body_format() {
        // Формат коміту: «<Назва> | v<версія>», опис змін — окремим абзацом (другий -m).
        assert_eq!(commit_subject("Fazcraft: Reborned", "fazcraft", "1.0.5"), "Fazcraft: Reborned | v1.0.5");
        assert_eq!(commit_body("Оновлено Create\r\n\r\n  - додано JEI  \n"), "Оновлено Create\n- додано JEI");
        assert_eq!(commit_body(&"рядок\n".repeat(50)).lines().count(), COMMIT_BODY_LINES);
        assert_eq!(next_version(""), "1.0.0");
        assert_eq!(next_version("1.0.4"), "1.0.5");
    }

    #[test]
    fn finds_pack_repo_next_to_the_launcher() {
        let root = std::env::temp_dir().join(format!("mb-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let exe_dir = root.join("terrapolis").join("target").join("release");
        let packs = root.join("terrapolis-hdteam");
        let other = root.join("aaa-other");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(packs.join(".git")).unwrap();
        std::fs::create_dir_all(packs.join("instances").join("fazcraft")).unwrap();
        std::fs::create_dir_all(other.join(".git")).unwrap();
        std::fs::create_dir_all(other.join("instances")).unwrap();
        // Будь-який terrapolis-* має перевагу над іншими сусідніми репозиторіями з instances/.
        assert_eq!(discover_root(&[exe_dir.clone()], &[]), Some(packs.clone()));
        // Запуск із самого репозиторію чи його підпапки.
        assert_eq!(discover_root(&[packs.join("instances").join("fazcraft")], &[]), Some(packs.clone()));
        // Недавній репозиторій із налаштувань — перед сусідами.
        assert_eq!(discover_root(&[exe_dir.clone()], &[other.clone()]), Some(other.clone()));
        std::fs::remove_dir_all(&packs).unwrap();
        assert_eq!(discover_root(&[exe_dir.clone()], &[]), Some(other.clone()));
        assert_eq!(pick_instance(&other, None).unwrap(), (true, None));
        std::fs::create_dir_all(other.join("instances").join("beta")).unwrap();
        std::fs::create_dir_all(other.join("instances").join("alpha")).unwrap();
        assert_eq!(pick_instance(&other, None).unwrap(), (true, Some("alpha".to_string())));
        assert_eq!(pick_instance(&other, Some("beta")).unwrap(), (true, Some("beta".to_string())));
        assert!(pick_instance(&other, Some("../x")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn registry_with_bom_is_parsed_and_upserted() {
        let text = "\u{feff}{\"projects\": {\"HDTeam\": {\"instances\": [{\"id\": \"fazcraft\", \"version\": \"1.0.0\"}]}}}";
        let current = parse_registry(text).unwrap();
        let entry = merge::RegistryEntry { id: "fazcraft".into(), version: "1.0.1".into(), java: Some(17), ..Default::default() };
        let next = merge::upsert_project(Some(&current), "terrapolis-hdteam", &entry);
        assert_eq!(next["projects"]["HDTeam"]["instances"][0]["version"], "1.0.1");
        assert_eq!(next["projects"]["HDTeam"]["instances"][0]["java"], 17);
        assert_eq!(parse_registry("\u{feff}").unwrap(), json!({}));
        assert!(parse_registry("{broken").is_err());
    }

    #[test]
    fn publish_body_keeps_pack_description_and_commit_message_apart() {
        let body: PublishBody = serde_json::from_value(json!({
            "name": "Demo", "version": "1.0.0", "minecraft_version": "1.20.1",
            "loader_type": "forge", "loader_version": "47.4.0", "java_major": null,
            "recommended_ram_mb": 4096, "author": "", "description": "Опис збірки",
            "server_address": "play.example.net", "commit_message": "Оновлено Create"
        }))
        .unwrap();
        assert_eq!(body.meta.description, "Опис збірки");
        assert_eq!(body.commit_message, "Оновлено Create");
        assert!(validate_meta(&body.meta).is_ok());
        // Без VPN — жодних ключів VPN у маніфесті.
        assert!(body.meta.vpn_fields().iter().all(|(_, value)| merge::is_blank(value)));
    }

    #[test]
    fn radmin_vpn_fields_are_validated_and_written() {
        let meta = |extra: Value| -> Meta {
            let mut base = json!({
                "name": "Demo", "version": "1.0.0", "minecraft_version": "1.20.1",
                "loader_type": "forge", "loader_version": "47.4.0", "java_major": null, "recommended_ram_mb": null
            });
            base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            serde_json::from_value(base).unwrap()
        };
        let good = meta(json!({"vpn_required": true, "vpn_network_name": " MyNet ", "vpn_password": "p@ss", "vpn_host_ip": "26.1.2.3"}));
        assert!(validate_meta(&good).is_ok());
        let fields: serde_json::Map<String, Value> = good.vpn_fields().into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        assert_eq!(fields["vpn_required"], json!(true));
        assert_eq!(fields["vpn_network_name"], json!("MyNet"));
        // Вимкнений VPN, але з даними мережі: false пишеться явно, щоб перекрити instances.json.
        let off = meta(json!({"vpn_network_name": "MyNet"}));
        assert_eq!(off.vpn_fields()[0].1, json!(false));
        // Помилки: потрібна назва мережі, IP — лише IPv4, без переносів рядка.
        assert!(validate_meta(&meta(json!({"vpn_required": true}))).is_err());
        assert!(validate_meta(&meta(json!({"vpn_host_ip": "26.1.2"}))).is_err());
        assert!(validate_meta(&meta(json!({"vpn_host_ip": "0.0.0.0"}))).is_err());
        assert!(validate_meta(&meta(json!({"vpn_password": "a\nb"}))).is_err());
        assert!(validate_meta(&meta(json!({"vpn_network_name": "x".repeat(65)}))).is_err());
    }

    #[test]
    fn host_and_origin_follow_the_chosen_port() {
        assert!(host_allowed("127.0.0.1:8081", 8081));
        assert!(host_allowed("localhost:8081", 8081));
        assert!(!host_allowed("127.0.0.1:8080", 8081));
        assert!(!host_allowed("evil.example:8081", 8081));
        assert!(origin_allowed(None, 8081));
        assert!(origin_allowed(Some("http://127.0.0.1:8081"), 8081));
        assert!(!origin_allowed(Some("https://127.0.0.1:8081"), 8081));
        assert!(!origin_allowed(Some("http://127.0.0.1:8081.evil.example"), 8081));
        assert!(!origin_allowed(Some("null"), 8081));
    }

    #[test]
    fn new_endpoint_inputs_are_validated() {
        for ok in ["fazcraft", "knock-knock", "pack_2", "1st"] {
            assert!(valid_instance_id(ok), "{ok}");
        }
        for bad in ["", "a", "-x", "_x", "Fazcraft", "a/b", "..", "a..b/c", "con", "x y", "збірка", &"a".repeat(41)] {
            assert!(!valid_instance_id(bad), "{bad}");
        }
        assert!(valid_release_url("https://github.com/hodiw1/terrapolis-hdteam/releases/download/v1/big.jar"));
        for bad in [
            "http://github.com/o/r/releases/download/v1/a.jar",
            "https://github.com/o/r/blob/main/a.jar",
            "https://github.com/o/r/releases/download/../a.jar",
            "https://github.com/o/r/releases/download/v1/a.jar\"><script>",
            "https://evil.example/o/r/releases/download/v1/a.jar",
            "https://github.com/o/r/releases/download/v1/sub/a.jar",
        ] {
            assert!(!valid_release_url(bad), "{bad}");
        }
        assert!(valid_server_address("play.example.net"));
        assert!(valid_server_address("1.2.3.4:25565"));
        assert!(valid_server_address(""));
        assert!(!valid_server_address("host:99999"));
        assert!(!valid_server_address("a b"));
        assert!(!valid_server_address("-x.net"));
        assert!(image_type(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0]) == Some("png"));
        assert!(image_type(&[0xff, 0xd8, 0xff, 0xe0]) == Some("jpg"));
        assert!(image_type(b"GIF89a").is_none());
        assert!(media_kind("../manifest").is_none());
    }

    #[test]
    fn secrets_are_masked_in_errors() {
        let text = "fatal: unable to access 'https://x-access-token:ghp_abcdefghijklmnopqrstuvwx@github.com/o/r.git/': 403";
        let masked = mask_secrets(text);
        assert!(!masked.contains("ghp_"), "{masked}");
        assert!(masked.contains("https://***@github.com/o/r.git/"), "{masked}");
        assert_eq!(mask_secrets("token ghp_abcdefghijklmnop1234 leaked"), "token *** leaked");
        assert_eq!(mask_secrets("see https://github.com/o/r"), "see https://github.com/o/r");
        assert_eq!(mask_secrets("ghp_ short"), "ghp_ short");
    }
    #[test]
    fn repo_names_from_author_input() {
        assert_eq!(parse_repo_input("me/terrapolis-team", None).unwrap(), ("me".into(), "terrapolis-team".into()));
        assert_eq!(parse_repo_input("https://github.com/me/packs.git", None).unwrap(), ("me".into(), "packs".into()));
        assert_eq!(parse_repo_input("packs", Some("me")).unwrap(), ("me".into(), "packs".into()));
        assert!(parse_repo_input("packs", None).is_err());
        assert!(parse_repo_input("me/../x", None).is_err());
        assert!(parse_repo_input("a/b/c", None).is_err());
        assert_eq!(loader_label("forge", "47.4.28"), "Forge 47.4.28");
        assert_eq!(loader_label("vanilla", ""), "Vanilla");
    }

    #[test]
    fn images_are_detected_and_converted_to_png() {
        let mut jpg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(600, 300).write_to(&mut jpg, image::ImageFormat::Jpeg).unwrap();
        let jpg = jpg.into_inner();
        assert_eq!(image_type(&jpg), Some("jpg"));
        let png = to_png(&jpg, 256).unwrap();
        assert_eq!(image_type(&png), Some("png"));
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (256, 128));
        let mut webp = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(8, 8).write_to(&mut webp, image::ImageFormat::WebP).unwrap();
        assert_eq!(image_type(webp.get_ref()), Some("webp"));
        assert!(to_png(webp.get_ref(), 256).is_ok());
        assert_eq!(image_type(b"GIF89a......"), None);

        let base = std::env::temp_dir().join(format!("mb-images-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join(AUTHOR_ICON), &png).unwrap();
        std::fs::write(base.join("background.webp"), webp.get_ref()).unwrap();
        let images = images_on_disk(&base, "https://raw/x");
        assert_eq!(images["author_icon"], "https://raw/x/autor.png");
        assert_eq!(images["background"], "https://raw/x/background.webp");
        assert!(images.get("icon").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    fn git_ok(dir: &FsPath, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "core.autocrlf=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(status.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&status.stderr));
    }

    #[tokio::test]
    async fn sync_keeps_local_metadata_and_refreshes_files() {
        let root = std::env::temp_dir().join(format!("mb-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        git_ok(&root, &["init", "--bare", "-b", "main", "remote.git"]);
        git_ok(&root, &["clone", "remote.git", "a"]);
        let a = root.join("a");
        let pack = a.join("instances/p/pack/mods");
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join("x.jar"), b"x").unwrap();
        let manifest = json!({"name": "P", "version": "1.0.0", "minecraft_version": "1.20.1",
            "loader": {"type": "fabric", "version": "0.16.5"}, "description": "", "files": []});
        std::fs::write(a.join("instances/p/manifest.json"), serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
        git_ok(&a, &["checkout", "-B", "main"]);
        git_ok(&a, &["add", "-A"]);
        git_ok(&a, &["commit", "-m", "init"]);
        git_ok(&a, &["push", "origin", "main"]);

        // Інший автор публікує нову версію з новим модом.
        git_ok(&root, &["clone", "remote.git", "b"]);
        let b = root.join("b");
        std::fs::write(b.join("instances/p/pack/mods/y.jar"), b"yy").unwrap();
        let mut theirs = manifest.clone();
        theirs["version"] = json!("1.0.1");
        std::fs::write(b.join("instances/p/manifest.json"), serde_json::to_string_pretty(&theirs).unwrap()).unwrap();
        git_ok(&b, &["add", "-A"]);
        git_ok(&b, &["commit", "-m", "v1.0.1"]);
        git_ok(&b, &["push", "origin", "main"]);

        // Локально (ще не опубліковано): опис, автор, теги, картинка.
        let mut mine = manifest.clone();
        mine["description"] = json!("Мій опис");
        mine["author"] = json!("Me");
        mine["tags"] = json!(["rpg"]);
        mine["images"] = json!({"author_icon": "https://raw/autor.png"});
        std::fs::write(a.join("instances/p/manifest.json"), serde_json::to_string_pretty(&mine).unwrap()).unwrap();

        let state: Shared = Arc::new(AppState {
            repo: std::sync::RwLock::new(Ok(Repo {
                root: a.clone(),
                remote: RepoInfo { owner: "o".into(), repo: "terrapolis-test".into(), branch: "main".into() },
                multi: true,
                instance: Some("p".into()),
            })),
            client: reqwest::Client::new(),
            lock: tokio::sync::Mutex::new(()),
        });
        let result = sync(State(state)).await.map_err(|(_, body)| body.0.to_string()).unwrap();
        assert_eq!(result.0["preserved"], json!(["instances/p/manifest.json"]));
        assert_eq!(result.0["files_updated"], true);

        let merged: Value = serde_json::from_str(&std::fs::read_to_string(a.join("instances/p/manifest.json")).unwrap()).unwrap();
        assert_eq!(merged["description"], "Мій опис");
        assert_eq!(merged["author"], "Me");
        assert_eq!(merged["tags"], json!(["rpg"]));
        assert_eq!(merged["images"]["author_icon"], "https://raw/autor.png");
        assert_eq!(merged["version"], "1.0.1");
        let paths: Vec<&str> = merged["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths, ["mods/x.jar", "mods/y.jar"]);
        assert_eq!(merged["files"][1]["size"], 2);
        assert!(a.join(BACKUP_DIR).is_dir(), "локальна копія збережена");
        let _ = std::fs::remove_dir_all(&root);
    }
}
