mod debugger;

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
}

/// Іконка автора — поруч із manifest.json (як icon.png і bg.png).
const AUTHOR_ICON: &str = "autor.png";
/// Фон збірки: лаунчер бере перший наявний із цього списку (як `FALLBACK_BACKGROUNDS`),
/// якщо немає нумерованої серії `1.png..N.png`.
const BACKGROUNDS: [&str; 5] = ["bg.png", "bg.jpg", "background.png", "background.jpg", "background.webp"];

/// Зображення збірки поруч із manifest.json.
struct MediaKind {
    /// Імена, які читаємо (перше наявне); пишемо `save_png` / `save_jpg`.
    names: &'static [&'static str],
    save_png: &'static str,
    save_jpg: Option<&'static str>,
    limit: usize,
}

fn media_kind(kind: &str) -> Option<MediaKind> {
    match kind {
        "icon" => Some(MediaKind { names: &["icon.png"], save_png: "icon.png", save_jpg: None, limit: 1024 * 1024 }),
        "author" => Some(MediaKind { names: &[AUTHOR_ICON], save_png: AUTHOR_ICON, save_jpg: None, limit: 512 * 1024 }),
        "background" => Some(MediaKind {
            names: &BACKGROUNDS,
            save_png: "background.png",
            save_jpg: Some("background.jpg"),
            limit: 8 * 1024 * 1024,
        }),
        _ => None,
    }
}

/// Тіло «Застосувати та опублікувати»: метадані + необов'язковий опис змін для коміту.
#[derive(Deserialize)]
struct PublishBody {
    #[serde(flatten)]
    meta: Meta,
    /// Опис змін для коміту (другий `-m`); окремо від `meta.description` — опису самої збірки.
    #[serde(default)]
    commit_message: String,
    /// Гравець підтвердив публікацію попри попередження дебагера.
    #[serde(default)]
    force: bool,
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

#[derive(Serialize)]
struct LoaderOut {
    #[serde(rename = "type")]
    kind: String,
    version: String,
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

#[derive(Serialize)]
struct ManifestOut {
    name: String,
    version: String,
    minecraft_version: String,
    loader: LoaderOut,
    #[serde(skip_serializing_if = "Option::is_none")]
    java_major: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recommended_ram_mb: Option<u32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    author: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    server_address: String,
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
    let output = command
        .output()
        .await
        .map_err(|e| format!("не вдалося запустити git: {e}"))?;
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

async fn read_token(root: &FsPath) -> Option<String> {
    let text = tokio::fs::read_to_string(root.join(".admin-token"))
        .await
        .ok()?;
    let token = text.trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Лише stdout: попередження git у stderr не мають потрапити в URL чи шлях.
async fn git_stdout(dir: &FsPath, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(dir).stdin(Stdio::null());
    hide(&mut command);
    let output = command
        .output()
        .await
        .map_err(|e| format!("не вдалося запустити git: {e}"))?;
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
    let Some(token) = read_token(root).await else {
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

fn raw_base(remote: &RepoInfo, instance: Option<&str>) -> String {
    let prefix = match instance {
        Some(name) => format!("instances/{}/pack", encode_segment(name)),
        None => "pack".to_string(),
    };
    format!(
        "https://raw.githubusercontent.com/{}/{}/{}/{prefix}",
        remote.owner,
        remote.repo,
        encode_path(&remote.branch)
    )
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
    Ok(())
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
    }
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
    })))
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
    let t = state.repo()?;
    let Some(token) = read_token(&t.root).await else {
        return Ok(Json(json!({ "logged_in": false })));
    };
    match github_login(&state.client, &token).await {
        Ok(login) => Ok(Json(json!({ "logged_in": true, "login": login }))),
        Err(error) => Ok(Json(json!({ "logged_in": false, "error": error }))),
    }
}

async fn auth_login(State(state): State<Shared>, Json(body): Json<TokenBody>) -> ApiResult {
    let t = state.repo()?;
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
    tokio::fs::write(t.root.join(".admin-token"), &token)
        .await
        .map_err(|e| fail(e))?;
    Ok(Json(json!({ "login": login })))
}

async fn auth_logout(State(state): State<Shared>) -> ApiResult {
    let t = state.repo()?;
    let _ = tokio::fs::remove_file(t.root.join(".admin-token")).await;
    Ok(Json(json!({ "ok": true })))
}

async fn sync(State(state): State<Shared>) -> ApiResult {
    let t = state.repo()?;
    let _guard = state.lock.lock().await;
    let output = remote_op(&t.root, &t.remote, "pull")
        .await
        .map_err(|e| fail(format!("git pull: {e}")))?;
    let message = if output.is_empty() {
        "Готово".to_string()
    } else {
        output
    };
    Ok(Json(json!({ "message": message })))
}

async fn get_meta(State(state): State<Shared>) -> ApiResult {
    let t = state.target()?;
    let meta = read_meta(&t.base).await;
    let mut value = json!(meta);
    value["has_author_icon"] = json!(t.base.join(AUTHOR_ICON).is_file());
    value["has_icon"] = json!(t.base.join("icon.png").is_file());
    value["background"] = json!(BACKGROUNDS.iter().find(|name| t.base.join(name).is_file()));
    value["frames"] = json!(count_frames(&t.base));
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

/// Завантажує зображення (лише справжній PNG, для фону також JPEG) поруч із manifest.json.
/// Для фону прибирає інші запасні імена, інакше лаунчер показав би старий файл.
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
    let name = match (image_type(&bytes), media.save_jpg) {
        (Some("png"), _) => media.save_png,
        (Some("jpg"), Some(jpg)) => jpg,
        _ if media.save_jpg.is_some() => return Err(fail("потрібен файл .png або .jpg")),
        _ => return Err(fail("потрібен файл .png")),
    };
    let _guard = state.lock.lock().await;
    let target = t.base.join(name);
    let temp = t.base.join(format!("{name}.part"));
    tokio::fs::write(&temp, &bytes).await.map_err(fail)?;
    tokio::fs::rename(&temp, &target).await.map_err(fail)?;
    for other in media.names.iter().filter(|other| **other != name) {
        let _ = tokio::fs::remove_file(t.base.join(other)).await;
    }
    Ok(Json(json!({ "saved": name })))
}

async fn delete_media(State(state): State<Shared>, Path(kind): Path<String>) -> ApiResult {
    let t = state.target()?;
    let media = media_kind(&kind).ok_or_else(|| fail("невідомий тип зображення"))?;
    let _guard = state.lock.lock().await;
    for name in media.names {
        let _ = tokio::fs::remove_file(t.base.join(name)).await;
    }
    Ok(Json(json!({ "deleted": kind })))
}

/* ═══════════════ менеджер модів ═══════════════ */

/// Збірка до 1.13: Forge там читає mcmod.info.
fn is_legacy(meta: &Meta) -> bool {
    meta.loader_type == "forge"
        && debugger::version_core(&meta.minecraft_version).is_some_and(|core| core.len() >= 2 && core[0] == 1 && core[1] < 13)
}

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

fn list_mods_blocking(base: &FsPath, meta: &Meta) -> Result<Vec<Value>, String> {
    let dir = base.join("pack").join("mods");
    let legacy = is_legacy(meta);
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
            let info = debugger::read_jar(&entry.path(), &name);
            let (mod_id, mod_name, version, loaders, broken) = match &info {
                Ok(jar) => {
                    let primary = jar.primary(&meta.loader_type, legacy);
                    (
                        primary.map(|m| m.id.clone()).unwrap_or_default(),
                        primary.map(|m| m.name.clone()).unwrap_or_default(),
                        primary.map(|m| m.version.clone()).unwrap_or_default(),
                        jar.loaders().iter().map(|l| l.label()).collect::<Vec<_>>(),
                        false,
                    )
                }
                Err(_) => Default::default(),
            };
            seen.insert(format!("mods/{}", name.trim_end_matches(".disabled")));
            out.push(json!({
                "file": name,
                "size": size,
                "enabled": enabled,
                "big": size >= GITHUB_FILE_LIMIT,
                "mod_id": mod_id,
                "name": mod_name,
                "version": version,
                "loaders": loaders,
                "broken": broken || info.is_err() || size == 0,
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
                "mod_id": "",
                "name": "",
                "version": "",
                "loaders": [],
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
    let meta = read_meta(&t.base).await;
    let base = t.base.clone();
    let list = tokio::task::spawn_blocking(move || list_mods_blocking(&base, &meta))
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

/* ═══════════════ дебагер сумісності ═══════════════ */

#[derive(Deserialize)]
struct CheckBody {
    minecraft_version: String,
    loader_type: String,
}

async fn run_check(base: PathBuf, minecraft: String, loader: String) -> Result<debugger::Report, Failure> {
    tokio::task::spawn_blocking(move || debugger::check(&base, &minecraft, &loader))
        .await
        .map_err(fail)
}

/// Кнопка «Перевірити збірку»: звіт за поточними (ще не збереженими) метаданими форми.
async fn check_pack(State(state): State<Shared>, Json(body): Json<CheckBody>) -> ApiResult {
    let t = state.target()?;
    let report = run_check(t.base, body.minecraft_version, body.loader_type).await?;
    Ok(Json(json!(report)))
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
    let PublishBody { meta, commit_message, force } = body;
    let _guard = state.lock.lock().await;
    validate_meta(&meta).map_err(|e| fail(e))?;

    // Дебагер перед публікацією: критичні проблеми блокують, попередження — після підтвердження.
    let report = run_check(t.base.clone(), meta.minecraft_version.clone(), meta.loader_type.clone()).await?;
    if !report.critical.is_empty() {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": format!("публікацію зупинено: критичних проблем — {}", report.critical.len()),
                "report": report,
            })),
        ));
    }
    if !report.warnings.is_empty() && !force {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!("попереджень — {}: підтверди публікацію", report.warnings.len()),
                "needs_confirm": true,
                "report": report,
            })),
        ));
    }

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

    let manifest = ManifestOut {
        name: meta.name.trim().to_string(),
        version: version.clone(),
        minecraft_version: meta.minecraft_version.trim().to_string(),
        loader: LoaderOut {
            kind: meta.loader_type.clone(),
            version: meta.loader_version.trim().to_string(),
        },
        java_major: meta.java_major,
        recommended_ram_mb: meta.recommended_ram_mb,
        author: meta.author.trim().to_string(),
        description: meta.description.trim().to_string(),
        server_address: meta.server_address.trim().to_string(),
        files,
    };
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| fail(e))?;
    tokio::fs::write(t.base.join("manifest.json"), text)
        .await
        .map_err(|e| fail(e))?;

    let mut log = vec![format!(
        "manifest.json оновлено: версія {version}, файлів {count}"
    )];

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
    if t.root.join("projects.json").is_file() {
        paths.push("projects.json".to_string());
    }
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

    Ok(Json(json!({ "version": version, "files": count, "committed": committed, "warnings": report.warnings.len(), "log": log })))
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
/// 1) стартові папки та їхні предки; 2) `terrapolis-hdteam` поруч із ними;
/// 3) будь-який сусідній git-репозиторій з `instances/`.
fn discover_root(starts: &[PathBuf]) -> Option<PathBuf> {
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
    for dir in &ancestors {
        let named = dir.join("terrapolis-hdteam");
        if is_pack_repo(&named) {
            return Some(named);
        }
    }
    for dir in &ancestors {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && path.join(".git").exists() && path.join("instances").is_dir())
            .collect();
        found.sort();
        if let Some(first) = found.into_iter().next() {
            return Some(first);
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
            let found = discover_root(&starts).ok_or_else(|| {
                "не знайдено репозиторій збірок (git-репозиторій з instances/ або pack/). Запусти manifest-builder з його папки, \
                 поклади поруч terrapolis-hdteam або вкажи шлях: manifest-builder <папка>"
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
            ensure_ignored(&repo.root, ".admin-token").await;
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
        .route("/api/instance", post(select_instance))
        .route("/api/instances", post(create_instance))
        .route("/api/auth", get(auth_status).post(auth_login).delete(auth_logout))
        .route("/api/sync", post(sync))
        .route("/api/meta", get(get_meta))
        .route("/api/media/:kind", get(get_media).post(upload_media).delete(delete_media))
        .route("/api/mods", get(list_mods))
        .route("/api/mods/toggle", post(toggle_mod))
        .route("/api/release", post(set_release).delete(delete_release))
        .route("/api/check", post(check_pack))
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
        // terrapolis-hdteam має перевагу над іншими сусідніми репозиторіями з instances/.
        assert_eq!(discover_root(&[exe_dir.clone()]), Some(packs.clone()));
        // Запуск із самого репозиторію чи його підпапки.
        assert_eq!(discover_root(&[packs.join("instances").join("fazcraft")]), Some(packs.clone()));
        std::fs::remove_dir_all(&packs).unwrap();
        assert_eq!(discover_root(&[exe_dir.clone()]), Some(other.clone()));
        assert_eq!(pick_instance(&other, None).unwrap(), (true, None));
        std::fs::create_dir_all(other.join("instances").join("beta")).unwrap();
        std::fs::create_dir_all(other.join("instances").join("alpha")).unwrap();
        assert_eq!(pick_instance(&other, None).unwrap(), (true, Some("alpha".to_string())));
        assert_eq!(pick_instance(&other, Some("beta")).unwrap(), (true, Some("beta".to_string())));
        assert!(pick_instance(&other, Some("../x")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn publish_body_keeps_pack_description_and_commit_message_apart() {
        let body: PublishBody = serde_json::from_value(json!({
            "name": "Demo", "version": "1.0.0", "minecraft_version": "1.20.1",
            "loader_type": "forge", "loader_version": "47.4.0", "java_major": null,
            "recommended_ram_mb": 4096, "author": "", "description": "Опис збірки",
            "server_address": "play.example.net", "commit_message": "Оновлено Create", "force": true
        }))
        .unwrap();
        assert_eq!(body.meta.description, "Опис збірки");
        assert_eq!(body.commit_message, "Оновлено Create");
        assert!(body.force);
        assert!(validate_meta(&body.meta).is_ok());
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
}
