//! Мультидзеркальне завантаження (Multi-Mirror Fallback).
//!
//! Будь-яке посилання на файл у GitHub-репозиторії (`raw.githubusercontent.com`,
//! `cdn.jsdelivr.net/gh`, `github.com/<o>/<r>/raw/...`) розгортається у список кандидатів
//! за шаблонами з [`CONTENT_MIRRORS`], прямими базами ([`DIRECT_MIRRORS`], `direct` у конфігу)
//! і віддаленим конфігом.
//!
//! Два контури, які ніколи не змішуються:
//! - **файли збірок** (`content`): `projects.json`, `instances.json`, `manifest.json`, моди;
//! - **оновлення лаунчера** (`update`): GitHub Releases API, `update.json`.
//!   Ліміт `api.github.com` (403/429) запам'ятовується окремо ([`api_limited`]) і не впливає
//!   на стан дзеркал збірок.
//!
//! Як вибирається джерело:
//! - **метадані** (JSON) — [`fetch_list`]: hedged-запити з пріоритетом свіжості. Першим іде
//!   оригінал (`raw.githubusercontent.com` — джерело істини, кеш обходиться `?t=` +
//!   `Cache-Control: no-cache`), далі прямі бази, далі CDN (jsDelivr кешує гілку годинами).
//!   Якщо кандидат мовчить довше [`HEDGE_DELAY`], паралельно стартує наступний; перемагає
//!   перша успішна відповідь найвищого пріоритету. На швидкому проході заголовки чекаємо не
//!   довше [`FIRST_BYTE_TIMEOUT`], повільний прохід (повний таймаут) — лише для тих, хто не встиг;
//! - **файли** (перевіряються SHA-256, тож свіжість не важлива) — [`download_candidates`]:
//!   прямі бази й «найшвидше здорове дзеркало сесії» ([`prefer`]) першими. Первинний вибір і
//!   перемикання після збою — паралельна гонка [`race_order`] (`Range: bytes=0-0`).
//!
//! Хости, що не відповідали, на 5 хвилин переносяться в кінець черги; файли, яких немає
//! (404 від оригіналу), — на 2 хвилини не перезапитуються. Кнопка «↻» очищує обидва кеші
//! ([`reset_health`]).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::stream::{FuturesUnordered, StreamExt};
use reqwest::{Client, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::constants::{
    raw_url, CONTENT_MIRRORS, DIRECT_MIRRORS, GITHUB_BRANCH, GITHUB_OWNER, GITHUB_REPO,
    MIRRORS_CONFIG_URL, UPDATE_MIRRORS,
};
use crate::error::AppError;

/// Кеш останнього успішно завантаженого віддаленого конфігу (у папці даних лаунчера).
pub const CACHE_FILE: &str = "mirrors.json";
/// Власні дзеркала гравця/адміністратора — лаунчер цей файл ніколи не перезаписує.
pub const CUSTOM_FILE: &str = "mirrors.custom.json";

pub const JSON_TIMEOUT: Duration = Duration::from_secs(20);
/// Скільки чекати заголовків відповіді на швидкому проході: живе дзеркало відповідає за
/// частки секунди, а заблоковане часто «висить» — не чекаємо його довше.
pub const FIRST_BYTE_TIMEOUT: Duration = Duration::from_millis(3500);
/// Якщо кандидат мовчить довше — паралельно стартує наступний (hedged request).
pub const HEDGE_DELAY: Duration = Duration::from_millis(600);
const CONFIG_TIMEOUT: Duration = Duration::from_secs(8);
const DOWN_FOR: Duration = Duration::from_secs(300);
const MISSING_FOR: Duration = Duration::from_secs(120);
/// Скільки не чіпати `api.github.com`, якщо він не сказав, коли скинеться ліміт.
const API_LIMIT_DEFAULT: Duration = Duration::from_secs(15 * 60);
const API_LIMIT_MAX: Duration = Duration::from_secs(60 * 60);
const MAX_TEMPLATES: usize = 16;
const API_HOST: &str = "api.github.com";

pub enum FetchError {
    /// Жодне джерело не відповіло (немає мережі або все заблоковано на рівні з'єднання).
    Offline,
    /// Хоча б одне джерело відповіло, що файлу немає.
    NotFound,
    Other(String),
}

impl FetchError {
    /// Технічний текст — інтерфейс перекладає його людською мовою за ключовими словами.
    pub fn into_plain(self, url: &str) -> AppError {
        match self {
            FetchError::Offline => AppError(format!(
                "error sending request (all mirrors unreachable): {url}"
            )),
            FetchError::NotFound => AppError(format!("HTTP 404 Not Found: {url}")),
            FetchError::Other(message) => AppError(message),
        }
    }
}

/// Значення в `direct`: одна адреса або список.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn items(&self) -> Vec<String> {
        match self {
            OneOrMany::One(value) => vec![value.clone()],
            OneOrMany::Many(list) => list.clone(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct MirrorsConfig {
    #[serde(default)]
    pub content: Vec<String>,
    #[serde(default, alias = "updates")]
    pub update: Vec<String>,
    /// Прямі базові адреси без плейсхолдерів — статичні копії конкретного репозиторію:
    /// `{"hodiw1/terrapolis-hdteam": "https://terrapolis-hdteam.pages.dev"}`
    /// (ключ `owner/repo` — гілка `main`, або `owner/repo@branch`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub direct: BTreeMap<String, OneOrMany>,
}

/// Пряма база: файл `path` з репозиторію `owner/repo@branch` лежить за адресою `{base}/{path}`.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct DirectMirror {
    pub owner: String,
    pub repo: String,
    pub branch: String,
    pub base: String,
}

impl DirectMirror {
    fn serves(&self, file: &RepoFile) -> bool {
        self.owner.eq_ignore_ascii_case(&file.owner)
            && self.repo.eq_ignore_ascii_case(&file.repo)
            && self.branch == file.branch
    }
}

#[derive(Clone, Debug)]
struct MirrorSet {
    content: Vec<String>,
    update: Vec<String>,
    direct: Vec<DirectMirror>,
    source: &'static str,
}

static ACTIVE: RwLock<Option<Arc<MirrorSet>>> = RwLock::new(None);
static DOWN: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
static MISSING: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
/// Найшвидше здорове дзеркало файлів у цій сесії (хост).
static PREFERRED: Mutex<Option<String>> = Mutex::new(None);
/// До якого моменту `api.github.com` не запитуємо (ліміт 60 запитів/год вичерпано).
static API_LIMIT: Mutex<Option<Instant>> = Mutex::new(None);

// ───────────────────────────── шаблони ─────────────────────────────

fn clean_template(raw: &str) -> Option<String> {
    let template = raw.trim().trim_end_matches('/');
    let ok = template.len() <= 300
        && template.starts_with("https://")
        && template.len() > "https://".len() + 3
        && !template
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\\' | '<' | '>'));
    ok.then(|| template.to_string())
}

fn is_content_template(template: &str) -> bool {
    template.contains("{url}") || (template.contains("{owner}") && template.contains("{repo}"))
}

/// Пряма база: https-адреса без плейсхолдерів і без query/fragment.
fn clean_base(raw: &str) -> Option<String> {
    let base = clean_template(raw)?;
    let plain = !base.contains(['{', '}', '?', '#']) && host_of(&base).contains('.');
    plain.then_some(base)
}

/// `owner/repo` або `owner/repo@branch` → (owner, repo, branch).
fn parse_direct_key(key: &str) -> Option<(String, String, String)> {
    let (repo_part, branch) = match key.trim().split_once('@') {
        Some((repo, branch)) => (repo, branch),
        None => (key.trim(), GITHUB_BRANCH),
    };
    let (owner, repo) = repo_part.split_once('/')?;
    (is_part(owner) && is_part(repo) && is_part(branch))
        .then(|| (owner.to_string(), repo.to_string(), branch.to_string()))
}

fn direct_list(config: &MirrorsConfig) -> Vec<DirectMirror> {
    let mut out = Vec::new();
    for (key, value) in &config.direct {
        let Some((owner, repo, branch)) = parse_direct_key(key) else {
            continue;
        };
        for base in value.items().iter().filter_map(|b| clean_base(b)) {
            out.push(DirectMirror {
                owner: owner.clone(),
                repo: repo.clone(),
                branch: branch.clone(),
                base,
            });
        }
    }
    out
}

fn builtin_config() -> MirrorsConfig {
    MirrorsConfig {
        content: CONTENT_MIRRORS.iter().map(|s| s.to_string()).collect(),
        update: UPDATE_MIRRORS.iter().map(|s| s.to_string()).collect(),
        direct: DIRECT_MIRRORS
            .iter()
            .map(|(key, base)| (key.to_string(), OneOrMany::One(base.to_string())))
            .collect(),
    }
}

fn builtin() -> MirrorSet {
    build(None, None, "builtin")
}

/// Порядок: власні дзеркала → віддалений конфіг → вбудовані. Дублікати прибираються.
fn build(custom: Option<MirrorsConfig>, remote: Option<MirrorsConfig>, source: &'static str) -> MirrorSet {
    let mut content: Vec<String> = Vec::new();
    let mut update: Vec<String> = Vec::new();
    let mut direct: Vec<DirectMirror> = Vec::new();
    for config in [custom, remote, Some(builtin_config())].into_iter().flatten() {
        for template in config.content.iter().filter_map(|t| clean_template(t)) {
            if is_content_template(&template) && !content.contains(&template) {
                content.push(template);
            }
        }
        for template in config.update.iter().filter_map(|t| clean_template(t)) {
            if !template.contains("{url}") && !update.contains(&template) {
                update.push(template);
            }
        }
        for mirror in direct_list(&config) {
            if !direct.contains(&mirror) {
                direct.push(mirror);
            }
        }
    }
    content.truncate(MAX_TEMPLATES);
    update.truncate(MAX_TEMPLATES);
    direct.truncate(MAX_TEMPLATES);
    MirrorSet {
        content,
        update,
        direct,
        source,
    }
}

fn active() -> Arc<MirrorSet> {
    if let Ok(guard) = ACTIVE.read() {
        if let Some(set) = guard.as_ref() {
            return set.clone();
        }
    }
    Arc::new(builtin())
}

fn apply(set: MirrorSet) {
    if let Ok(mut guard) = ACTIVE.write() {
        *guard = Some(Arc::new(set));
    }
}

fn expand(template: &str, owner: &str, repo: &str, branch: &str) -> String {
    template
        .replace("{owner}", owner)
        .replace("{repo}", repo)
        .replace("{branch}", branch)
        .trim_end_matches('/')
        .to_string()
}

// ───────────────────────────── розбір посилань ─────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct RepoFile {
    pub owner: String,
    pub repo: String,
    pub branch: String,
    pub path: String,
}

fn is_part(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn split_query(url: &str) -> (&str, &str) {
    match url.find('?') {
        Some(index) => (&url[..index], &url[index..]),
        None => (url, ""),
    }
}

const JSDELIVR_HOSTS: [&str; 4] = [
    "https://cdn.jsdelivr.net/gh/",
    "https://fastly.jsdelivr.net/gh/",
    "https://gcore.jsdelivr.net/gh/",
    "https://testingcf.jsdelivr.net/gh/",
];

/// Посилання на файл у GitHub-репозиторії → (owner, repo, branch, path).
/// Розуміє й адреси прямих баз із поточного набору дзеркал.
pub fn repo_file(url: &str) -> Option<RepoFile> {
    repo_file_in(url, &active().direct)
}

fn repo_file_in(url: &str, direct: &[DirectMirror]) -> Option<RepoFile> {
    let (base, _) = split_query(url);
    let (owner, repo, branch, path) = if let Some(rest) =
        base.strip_prefix("https://raw.githubusercontent.com/")
    {
        let mut parts = rest.splitn(4, '/');
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?)
    } else if let Some(rest) = JSDELIVR_HOSTS.iter().find_map(|host| base.strip_prefix(host)) {
        let mut parts = rest.splitn(3, '/');
        let owner = parts.next()?;
        let (repo, branch) = parts.next()?.split_once('@')?;
        (owner, repo, branch, parts.next()?)
    } else if let Some(rest) = base.strip_prefix("https://github.com/") {
        let mut parts = rest.splitn(5, '/');
        let owner = parts.next()?;
        let repo = parts.next()?;
        if parts.next()? != "raw" {
            return None;
        }
        (owner, repo, parts.next()?, parts.next()?)
    } else if let Some((mirror, path)) = direct.iter().find_map(|mirror| {
        base.strip_prefix(mirror.base.as_str())
            .and_then(|rest| rest.strip_prefix('/'))
            .map(|path| (mirror, path))
    }) {
        (
            mirror.owner.as_str(),
            mirror.repo.as_str(),
            mirror.branch.as_str(),
            path,
        )
    } else {
        return None;
    };
    let path_ok = !path.is_empty() && !path.contains("..") && !path.starts_with('/');
    (is_part(owner) && is_part(repo) && is_part(branch) && path_ok).then(|| RepoFile {
        owner: owner.to_string(),
        repo: repo.to_string(),
        branch: branch.to_string(),
        path: path.to_string(),
    })
}

/// Клас джерела: від нього залежить порядок для метаданих.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// Оригінал (raw.githubusercontent.com, github.com, будь-яка не-GitHub адреса) — завжди свіжий.
    Origin = 0,
    /// Пряма база (статичний хостинг) — швидка, але оновлюється лише після деплою.
    Direct = 1,
    /// CDN і проксі (jsDelivr кешує гілку до 12 годин) — запасний варіант.
    Cdn = 2,
}

#[derive(Clone, Debug, PartialEq)]
struct Candidate {
    url: String,
    tier: Tier,
}

fn template_tier(template: &str) -> Tier {
    match host_of(template).as_str() {
        "raw.githubusercontent.com" | "github.com" => Tier::Origin,
        _ => Tier::Cdn,
    }
}

/// Усі адреси того самого файлу з класом джерела, без дублікатів, у порядку конфігу.
/// `pin` — SHA коміту голови гілки: тоді першою йде незмінна адреса `raw/<sha>/<path>`,
/// яку не стосується 5-хвилинний кеш raw.githubusercontent.com (`max-age=300`, `?t=` він ігнорує).
fn expand_candidates(set: &MirrorSet, url: &str, pin: Option<&str>) -> Vec<Candidate> {
    let (_, query) = split_query(url);
    let file = repo_file_in(url, &set.direct);
    let canonical = match &file {
        Some(f) => format!("{}{query}", raw_url(&f.owner, &f.repo, &f.branch, &f.path)),
        None => url.to_string(),
    };
    let mut out: Vec<Candidate> = Vec::new();
    let mut push = |url: String, tier: Tier| {
        if !out.iter().any(|c| c.url == url) {
            out.push(Candidate { url, tier });
        }
    };
    if let (Some(f), Some(sha)) = (&file, pin) {
        if is_commit(sha) && f.branch != sha {
            push(format!("{}{query}", raw_url(&f.owner, &f.repo, sha, &f.path)), Tier::Origin);
        }
    }
    // Оригінал — якщо це не пряма база (тоді канонічна raw-адреса й так буде в списку).
    let original_tier = if file.is_some()
        && set.direct.iter().any(|d| url.starts_with(d.base.as_str()))
    {
        Tier::Direct
    } else if JSDELIVR_HOSTS.iter().any(|h| url.starts_with(h)) {
        Tier::Cdn
    } else {
        Tier::Origin
    };
    push(url.to_string(), original_tier);
    if let Some(f) = &file {
        push(canonical.clone(), Tier::Origin);
        for mirror in set.direct.iter().filter(|d| d.serves(f)) {
            push(format!("{}/{}{query}", mirror.base, f.path), Tier::Direct);
        }
    }
    for template in &set.content {
        let candidate = if template.contains("{url}") {
            template.replace("{url}", &canonical)
        } else if let Some(f) = &file {
            format!(
                "{}/{}{query}",
                expand(template, &f.owner, &f.repo, &f.branch),
                f.path
            )
        } else {
            continue;
        };
        push(candidate, template_tier(template));
    }
    out
}

/// Порядок для метаданих: свіжість понад швидкість. Здорові — оригінал → прямі бази → CDN
/// (вибране дзеркало сесії першим серед рівних); хости, що не відповідали, — у кінці.
fn order_for_metadata(list: Vec<Candidate>) -> Vec<String> {
    let down = down_hosts();
    let preferred = preferred_host();
    let mut indexed: Vec<(usize, Candidate)> = list.into_iter().enumerate().collect();
    indexed.sort_by_key(|(index, c)| {
        let host = host_of(&c.url);
        let is_down = down.contains(&host);
        let not_preferred = preferred.as_deref() != Some(host.as_str());
        (is_down, c.tier, not_preferred, *index)
    });
    indexed.into_iter().map(|(_, c)| c.url).collect()
}

/// Порядок для файлів (їх перевіряє SHA-256, тож свіжість не важлива): найшвидше дзеркало
/// сесії → прямі бази → решта за конфігом; хости, що не відповідали, — у кінці.
fn order_for_download(list: Vec<Candidate>) -> Vec<String> {
    let down = down_hosts();
    let preferred = preferred_host();
    let mut indexed: Vec<(usize, Candidate)> = list.into_iter().enumerate().collect();
    indexed.sort_by_key(|(index, c)| {
        let host = host_of(&c.url);
        let is_down = down.contains(&host);
        let not_preferred = preferred.as_deref() != Some(host.as_str());
        let not_direct = c.tier != Tier::Direct;
        (is_down, not_preferred, not_direct, *index)
    });
    indexed.into_iter().map(|(_, c)| c.url).collect()
}

/// Адреси одного файлу для метаданих (JSON): оригінал першим, далі прямі бази й дзеркала.
pub fn content_candidates(url: &str) -> Vec<String> {
    order_for_metadata(expand_candidates(&active(), url, None))
}

/// Адреси одного файлу для завантаження: найшвидше дзеркало сесії й прямі бази першими.
/// Якщо відомий коміт, з якого щойно прочитано manifest.json, — файл з raw береться саме з
/// нього (одразу після оновлення збірки кеш raw ще віддає старий файл → SHA-256 не зійшовся б).
pub fn download_candidates(url: &str) -> Vec<String> {
    let pin = repo_file(url).and_then(|file| cached_head(&file, DOWNLOAD_HEAD_TTL));
    order_for_download(expand_candidates(&active(), url, pin.as_deref()))
}

// ───────────────────────────── голова гілки ─────────────────────────────

/// Скільки вважати свіжим SHA голови гілки для метаданих.
const HEAD_TTL: Duration = Duration::from_secs(20);
/// Для файлів — коміт, з якого прочитано manifest.json, діє довше (весь час встановлення).
const DOWNLOAD_HEAD_TTL: Duration = Duration::from_secs(30 * 60);

static HEADS: Mutex<Option<HashMap<String, (String, Instant)>>> = Mutex::new(None);
/// Одночасні запити (instances.json + projects.json + маніфести) чекають одне визначення голови.
static HEAD_LOOKUP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn is_commit(value: &str) -> bool {
    value.len() == 40 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn head_key(file: &RepoFile) -> String {
    format!("{}/{}@{}", file.owner, file.repo, file.branch).to_lowercase()
}

fn cached_head(file: &RepoFile, ttl: Duration) -> Option<String> {
    let guard = HEADS.lock().ok()?;
    let (sha, at) = guard.as_ref()?.get(&head_key(file))?;
    (at.elapsed() < ttl).then(|| sha.clone())
}

fn remember_head(file: &RepoFile, sha: &str) {
    if let Ok(mut guard) = HEADS.lock() {
        guard
            .get_or_insert_with(HashMap::new)
            .insert(head_key(file), (sha.to_string(), Instant::now()));
    }
}

/// SHA гілки з відповіді git smart-HTTP (`info/refs?service=git-upload-pack`, формат pkt-line):
/// `003d<sha> refs/heads/main\n`. Перший рядок має ще `\0<можливості сервера>`.
fn parse_refs(text: &str, branch: &str) -> Option<String> {
    let wanted = format!("refs/heads/{branch}");
    text.split('\n').find_map(|line| {
        let line = line.split('\0').next()?.trim_end();
        let (left, name) = line.rsplit_once(' ')?;
        if name != wanted || left.len() < 40 {
            return None;
        }
        let sha = &left[left.len() - 40..];
        is_commit(sha).then(|| sha.to_lowercase())
    })
}

/// Поточний коміт гілки — через git smart-HTTP на github.com (це не REST API: без ліміту
/// 60 запитів/год і без кешу CDN). `None` — github.com недоступний; тоді працюють звичайні
/// адреси гілки з `?t=` і дзеркала.
async fn head_commit(client: &Client, file: &RepoFile) -> Option<String> {
    if is_commit(&file.branch) {
        return None;
    }
    if let Some(sha) = cached_head(file, HEAD_TTL) {
        return Some(sha);
    }
    let _lookup = HEAD_LOOKUP.lock().await;
    if let Some(sha) = cached_head(file, HEAD_TTL) {
        return Some(sha);
    }
    let url = format!(
        "https://github.com/{}/{}.git/info/refs?service=git-upload-pack",
        file.owner, file.repo
    );
    if down_hosts().contains(&"github.com".to_string()) {
        return None;
    }
    let request = client.get(&url).timeout(Duration::from_secs(6)).send();
    let response = match tokio::time::timeout(FIRST_BYTE_TIMEOUT, request).await {
        Ok(Ok(response)) if response.status().is_success() => response,
        Ok(Ok(_)) => return None,
        Ok(Err(error)) => {
            if is_network(&error) {
                mark_down(&url);
            }
            return None;
        }
        Err(_) => return None,
    };
    // Захист від величезних списків гілок/тегів.
    if response.content_length().unwrap_or(0) > 2 * 1024 * 1024 {
        return None;
    }
    let text = response.text().await.ok()?;
    let sha = parse_refs(&text, &file.branch)?;
    remember_head(file, &sha);
    Some(sha)
}

/// Джерела інформації про оновлення лаунчера (з урахуванням дзеркал контенту), без дублікатів.
/// `api.github.com`, поки діє його ліміт, пропускається — це не зачіпає дзеркала збірок.
pub fn update_candidates() -> Vec<String> {
    let set = active();
    let limited = api_limited();
    let mut out: Vec<String> = Vec::new();
    for template in &set.update {
        let url = expand(template, GITHUB_OWNER, GITHUB_REPO, GITHUB_BRANCH);
        if limited && host_of(&url) == API_HOST {
            continue;
        }
        for candidate in content_candidates(&url) {
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    out
}

// ───────────────────────────── стан хостів ─────────────────────────────

pub fn host_of(url: &str) -> String {
    url.split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_lowercase()
}

pub fn mark_down(url: &str) {
    let host = host_of(url);
    if let Ok(mut guard) = DOWN.lock() {
        guard
            .get_or_insert_with(HashMap::new)
            .insert(host.clone(), Instant::now());
    }
    // Дзеркало, що впало, більше не «найшвидше».
    if let Ok(mut guard) = PREFERRED.lock() {
        if guard.as_deref() == Some(host.as_str()) {
            *guard = None;
        }
    }
}

pub fn mark_up(url: &str) {
    if let Ok(mut guard) = DOWN.lock() {
        if let Some(map) = guard.as_mut() {
            map.remove(&host_of(url));
        }
    }
}

/// Запам'ятати найшвидше здорове дзеркало файлів на цю сесію.
pub fn prefer(url: &str) {
    let host = host_of(url);
    if host.is_empty() || host == API_HOST {
        return;
    }
    if let Ok(mut guard) = PREFERRED.lock() {
        *guard = Some(host);
    }
}

pub fn preferred_host() -> Option<String> {
    PREFERRED.lock().ok().and_then(|guard| guard.clone())
}

fn down_hosts() -> Vec<String> {
    let Ok(mut guard) = DOWN.lock() else {
        return Vec::new();
    };
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|_, since| since.elapsed() < DOWN_FOR);
    let mut hosts: Vec<String> = map.keys().cloned().collect();
    hosts.sort();
    hosts
}

/// Ключ негативного кешу 404: адреса без query (`?t=` щоразу різний).
fn missing_key(url: &str) -> String {
    split_query(url).0.to_string()
}

fn is_missing(url: &str) -> bool {
    let Ok(mut guard) = MISSING.lock() else {
        return false;
    };
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|_, since| since.elapsed() < MISSING_FOR);
    map.contains_key(&missing_key(url))
}

fn set_missing(url: &str, missing: bool) {
    if let Ok(mut guard) = MISSING.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        if missing {
            map.insert(missing_key(url), Instant::now());
        } else {
            map.remove(&missing_key(url));
        }
    }
}

/// Кнопка «↻»: перевірка з чистого аркуша — забуваємо збої хостів, 404 і вибране дзеркало.
/// Ліміт `api.github.com` лишається: це реальний стан сервера, повторний запит дав би той самий 403.
pub fn reset_health() {
    if let Ok(mut guard) = DOWN.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = MISSING.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = PREFERRED.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = HEADS.lock() {
        *guard = None;
    }
}

/// Чи діє зараз ліміт `api.github.com` (60 запитів/год без токена).
pub fn api_limited() -> bool {
    api_limit_left().is_some()
}

fn api_limit_left() -> Option<Duration> {
    let mut guard = API_LIMIT.lock().ok()?;
    match *guard {
        Some(until) if until > Instant::now() => Some(until - Instant::now()),
        Some(_) => {
            *guard = None;
            None
        }
        None => None,
    }
}

/// 403/429 від `api.github.com`: до скидання ліміту (`x-ratelimit-reset` / `retry-after`)
/// цей хост не запитуємо. На дзеркала збірок це не впливає.
fn note_api_limit(headers: &reqwest::header::HeaderMap) {
    let number = |name: &str| -> Option<u64> { headers.get(name)?.to_str().ok()?.trim().parse().ok() };
    let wait = if let Some(seconds) = number("retry-after") {
        Duration::from_secs(seconds)
    } else if let Some(reset) = number("x-ratelimit-reset") {
        Duration::from_secs(reset.saturating_sub(stamp()))
    } else {
        API_LIMIT_DEFAULT
    };
    let wait = wait.clamp(Duration::from_secs(30), API_LIMIT_MAX);
    if let Ok(mut guard) = API_LIMIT.lock() {
        *guard = Some(Instant::now() + wait);
    }
}

#[cfg(test)]
fn set_api_limit(until: Option<Instant>) {
    if let Ok(mut guard) = API_LIMIT.lock() {
        *guard = until;
    }
}

// ───────────────────────────── запити ─────────────────────────────

/// Статуси, які означають проблему саме з хостом (блокування, ліміт, збій).
pub fn is_host_failure(status: StatusCode) -> bool {
    matches!(status.as_u16(), 403 | 408 | 429 | 451) || status.is_server_error()
}

pub fn is_network(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout() || error.is_request() || error.is_body()
}

/// 404 від оригіналу (GitHub) — остаточна відповідь: дзеркала могли б віддати лише застарілу копію.
fn is_authoritative(url: &str) -> bool {
    matches!(host_of(url).as_str(), "raw.githubusercontent.com" | "github.com")
}

fn stamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `?t=<unix-час>` (або `&t=`) — обхід кешу CDN для індексів і маніфестів.
pub fn bust(url: &str) -> String {
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}t={}", stamp())
}

pub struct Request<'a> {
    pub timeout: Duration,
    /// Додати `?t=<час>` і `Cache-Control: no-cache`, щоб обійти кеш CDN (індекси й маніфести).
    pub bust: bool,
    pub accept: Option<&'a str>,
}

impl Default for Request<'_> {
    fn default() -> Self {
        Self {
            timeout: JSON_TIMEOUT,
            bust: false,
            accept: None,
        }
    }
}

#[cfg(test)]
static ALLOW_LOCAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn allowed(url: &str) -> bool {
    #[cfg(test)]
    if ALLOW_LOCAL.load(std::sync::atomic::Ordering::Relaxed) && url.starts_with("http://127.0.0.1:") {
        return true;
    }
    crate::util::is_public_url(url)
}

/// Результат одного кандидата.
enum Outcome<T> {
    Ok(T),
    NotFound,
    /// Немає з'єднання / DNS / обрив.
    Network(String),
    /// Заголовки не прийшли за швидкий таймаут — можна спробувати ще раз повільно.
    Slow(String),
    /// Хост відповів, але не тим (403/429/5xx, заглушка замість JSON, ...).
    Failed(String),
}

impl<T> Outcome<T> {
    fn is_ok(&self) -> bool {
        matches!(self, Outcome::Ok(_))
    }
}

async fn fetch_one<T>(
    client: &Client,
    url: &str,
    request: &Request<'_>,
    header_timeout: Duration,
    parse: &(dyn Fn(&str) -> std::result::Result<T, String> + Sync),
) -> Outcome<T> {
    let target = if request.bust { bust(url) } else { url.to_string() };
    let mut builder = client
        .get(&target)
        .timeout(request.timeout.max(header_timeout));
    if request.bust {
        builder = builder
            .header("Cache-Control", "no-cache")
            .header("Pragma", "no-cache");
    }
    if let Some(accept) = request.accept {
        builder = builder.header("Accept", accept);
    }
    let response = match tokio::time::timeout(header_timeout, builder.send()).await {
        Err(_) => {
            return Outcome::Slow(format!(
                "timed out: no response in {} ms: {url}",
                header_timeout.as_millis()
            ))
        }
        Ok(Err(error)) => {
            return if is_network(&error) {
                mark_down(url);
                Outcome::Network(format!("{error}"))
            } else {
                Outcome::Failed(format!("{error}"))
            };
        }
        Ok(Ok(response)) => response,
    };
    let status = response.status();
    if !status.is_success() {
        if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Outcome::NotFound;
        }
        if host_of(url) == API_HOST && matches!(status.as_u16(), 403 | 429) {
            // Ліміт GitHub API — окремий контур, хост дзеркал збірок не позначаємо.
            note_api_limit(response.headers());
            return Outcome::Failed(format!("HTTP {status} (GitHub API rate limit): {url}"));
        }
        if is_host_failure(status) {
            mark_down(url);
        }
        return Outcome::Failed(format!("HTTP {status}: {url}"));
    }
    let text = match response.text().await {
        Ok(text) => text,
        Err(error) => {
            mark_down(url);
            return Outcome::Network(format!("{error}"));
        }
    };
    match parse(&text) {
        Ok(value) => {
            mark_up(url);
            Outcome::Ok(value)
        }
        Err(error) => {
            mark_down(url);
            Outcome::Failed(format!("некоректна відповідь ({url}): {error}"))
        }
    }
}

/// Hedged-перебір: кандидати стартують по черзі (наступний — після збою попереднього або
/// через [`HEDGE_DELAY`] тиші), перемагає перша успішна відповідь найвищого пріоритету.
/// Повертає індекс переможця або всі результати, якщо успіху немає.
async fn hedged<T>(
    client: &Client,
    urls: &[String],
    request: &Request<'_>,
    header_timeout: Duration,
    parse: &(dyn Fn(&str) -> std::result::Result<T, String> + Sync),
) -> std::result::Result<(T, usize), Vec<Outcome<T>>> {
    let count = urls.len();
    let mut outcomes: Vec<Option<Outcome<T>>> = (0..count).map(|_| None).collect();
    let mut running = FuturesUnordered::new();
    let attempt = |index: usize| async move {
        (
            index,
            fetch_one(client, &urls[index], request, header_timeout, parse).await,
        )
    };
    let mut next = 0usize;
    if count > 0 {
        running.push(attempt(0));
        next = 1;
    }
    loop {
        // Чи вже є відповідь: перший за пріоритетом кандидат, що не провалився.
        let mut all_failed = true;
        for index in 0..count {
            match &outcomes[index] {
                None => {
                    all_failed = false;
                    break;
                }
                Some(Outcome::Ok(_)) => {
                    if let Some(Outcome::Ok(value)) = outcomes[index].take() {
                        return Ok((value, index));
                    }
                }
                Some(Outcome::NotFound) if is_authoritative(&urls[index]) => {
                    return Err(outcomes.into_iter().flatten().collect());
                }
                Some(_) => {}
            }
        }
        if all_failed || (running.is_empty() && next >= count) {
            return Err(outcomes.into_iter().flatten().collect());
        }
        let hedge = tokio::time::sleep(HEDGE_DELAY);
        tokio::select! {
            Some((index, outcome)) = running.next() => {
                let failed = !outcome.is_ok();
                outcomes[index] = Some(outcome);
                if failed && next < count {
                    running.push(attempt(next));
                    next += 1;
                }
            }
            _ = hedge, if next < count => {
                running.push(attempt(next));
                next += 1;
            }
            else => {
                return Err(outcomes.into_iter().flatten().collect());
            }
        }
    }
}

/// Перебирає готовий список адрес; `parse` перевіряє відповідь (сторінка-заглушка
/// провайдера замість JSON теж вважається збоєм дзеркала). Повертає результат і адресу, що відповіла.
///
/// Швидкий прохід — hedged-запити з таймаутом заголовків [`FIRST_BYTE_TIMEOUT`]; повільний
/// прохід (повний `request.timeout`) — лише для кандидатів, що не встигли (повільний інтернет).
pub async fn fetch_list<T>(
    client: &Client,
    urls: &[String],
    request: &Request<'_>,
    parse: impl Fn(&str) -> std::result::Result<T, String> + Sync,
) -> std::result::Result<(T, String), FetchError> {
    let mut blocked = None;
    let urls: Vec<String> = urls
        .iter()
        .filter(|url| {
            // Адреси з індексів і маніфестів не мають вести на localhost чи в локальну мережу.
            let ok = allowed(url);
            if !ok {
                blocked = Some(format!("blocked address: {url}"));
            }
            ok
        })
        .cloned()
        .collect();
    if urls.is_empty() {
        return Err(FetchError::Other(
            blocked.unwrap_or_else(|| "no mirrors available".to_string()),
        ));
    }
    if is_missing(&urls[0]) {
        return Err(FetchError::NotFound);
    }

    let fast = request.timeout.min(FIRST_BYTE_TIMEOUT);
    let mut outcomes = match hedged(client, &urls, request, fast, &parse).await {
        Ok((value, index)) => {
            set_missing(&urls[0], false);
            return Ok((value, urls[index].clone()));
        }
        Err(outcomes) => outcomes,
    };

    let slow: Vec<String> = urls
        .iter()
        .zip(outcomes.iter())
        .filter(|(_, outcome)| matches!(outcome, Outcome::Slow(_)))
        .map(|(url, _)| url.clone())
        .collect();
    if !slow.is_empty() && request.timeout > fast {
        match hedged(client, &slow, request, request.timeout, &parse).await {
            Ok((value, index)) => {
                set_missing(&urls[0], false);
                return Ok((value, slow[index].clone()));
            }
            Err(more) => {
                outcomes.retain(|o| !matches!(o, Outcome::Slow(_)));
                outcomes.extend(more);
            }
        }
    }

    let mut not_found = false;
    let mut network_only = true;
    let mut last_error = blocked;
    for outcome in outcomes {
        match outcome {
            Outcome::Ok(_) => {}
            Outcome::NotFound => {
                not_found = true;
                network_only = false;
            }
            Outcome::Network(error) | Outcome::Slow(error) => last_error = Some(error),
            Outcome::Failed(error) => {
                network_only = false;
                last_error = Some(error);
            }
        }
    }
    if not_found {
        set_missing(&urls[0], true);
        Err(FetchError::NotFound)
    } else if network_only {
        Err(FetchError::Offline)
    } else {
        Err(FetchError::Other(
            last_error.unwrap_or_else(|| "no mirrors available".to_string()),
        ))
    }
}

/// JSON за посиланням з автоматичним перебором дзеркал. `bust = true` (індекси, маніфести) —
/// найсвіжіша версія: спершу незмінна адреса поточного коміту гілки, далі адреси гілки з
/// `?t=<час>` + `Cache-Control: no-cache` і дзеркала.
pub async fn get_json<T: DeserializeOwned>(
    client: &Client,
    url: &str,
    bust: bool,
) -> std::result::Result<T, FetchError> {
    let pin = match (bust, repo_file(url)) {
        (true, Some(file)) => head_commit(client, &file).await,
        _ => None,
    };
    let urls = order_for_metadata(expand_candidates(&active(), url, pin.as_deref()));
    let request = Request {
        bust,
        ..Request::default()
    };
    fetch_list(client, &urls, &request, |text| {
        serde_json::from_str::<T>(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())
    })
    .await
    .map(|(value, _)| value)
}

/// Паралельна гонка дзеркал для одного файлу (`Range: bytes=0-0`, таймаут заголовків
/// [`FIRST_BYTE_TIMEOUT`]): адреси, що відповіли 2xx, у порядку швидкості. Найшвидша стає
/// дзеркалом сесії ([`prefer`]). Ті, що не встигли або впали, у результат не потрапляють.
pub async fn race_order(client: &Client, urls: &[String]) -> Vec<String> {
    let mut running: FuturesUnordered<_> = urls
        .iter()
        .filter(|url| allowed(url))
        .map(|url| async move {
            let probe = client
                .get(url)
                .header("Range", "bytes=0-0")
                .timeout(FIRST_BYTE_TIMEOUT)
                .send();
            let ok = match tokio::time::timeout(FIRST_BYTE_TIMEOUT, probe).await {
                Ok(Ok(response)) => {
                    let status = response.status();
                    if !status.is_success() && is_host_failure(status) {
                        mark_down(url);
                    }
                    status.is_success()
                }
                Ok(Err(error)) => {
                    if is_network(&error) {
                        mark_down(url);
                    }
                    false
                }
                Err(_) => false,
            };
            (url.clone(), ok)
        })
        .collect();
    let mut out = Vec::new();
    while let Some((url, ok)) = running.next().await {
        if ok {
            if out.is_empty() {
                prefer(&url);
            }
            out.push(url);
        }
    }
    out
}

// ───────────────────────────── конфіг дзеркал ─────────────────────────────

fn parse_config(text: &str) -> std::result::Result<MirrorsConfig, String> {
    let config: MirrorsConfig = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let useful = config
        .content
        .iter()
        .chain(config.update.iter())
        .any(|t| clean_template(t).is_some())
        || !direct_list(&config).is_empty();
    if useful {
        Ok(config)
    } else {
        Err("no valid mirror templates".to_string())
    }
}

fn read_config(path: &Path) -> Option<MirrorsConfig> {
    let text = std::fs::read_to_string(path).ok()?;
    parse_config(text.trim_start_matches('\u{feff}')).ok()
}

/// Під час запуску: власні дзеркала + кеш останнього віддаленого конфігу (без мережі).
pub fn init_from_disk(root: &Path) {
    let custom = read_config(&root.join(CUSTOM_FILE));
    let cached = read_config(&root.join(CACHE_FILE));
    let source = match (&custom, &cached) {
        (Some(_), _) => "custom",
        (None, Some(_)) => "cache",
        _ => "builtin",
    };
    apply(build(custom, cached, source));
}

/// Завантажує свіжий конфіг дзеркал і кешує його. Помилка не критична — лишаються кеш і вбудовані.
pub async fn refresh(client: &Client, root: &Path) -> bool {
    let Some(url) = MIRRORS_CONFIG_URL else {
        return false;
    };
    let urls = content_candidates(url);
    let request = Request {
        timeout: CONFIG_TIMEOUT,
        bust: true,
        accept: None,
    };
    let Ok((config, _)) = fetch_list(client, &urls, &request, parse_config).await else {
        return false;
    };
    if tokio::fs::create_dir_all(root).await.is_ok() {
        if let Ok(text) = serde_json::to_string_pretty(&config) {
            let temp = root.join("mirrors.json.tmp");
            if tokio::fs::write(&temp, text).await.is_ok() {
                let _ = tokio::fs::rename(&temp, root.join(CACHE_FILE)).await;
            }
        }
    }
    let custom = read_config(&root.join(CUSTOM_FILE));
    apply(build(custom, Some(config), "remote"));
    true
}

#[derive(Serialize)]
pub struct MirrorsInfo {
    pub content: Vec<String>,
    pub update: Vec<String>,
    /// Прямі бази (статичні копії репозиторіїв) — інтерфейс теж бере з них фони й іконки.
    pub direct: Vec<DirectMirror>,
    /// builtin | cache | remote | custom
    pub source: String,
    pub down: Vec<String>,
    /// Найшвидше здорове дзеркало файлів у цій сесії.
    pub preferred: Option<String>,
    /// Скільки секунд ще діє ліміт `api.github.com` (0 — не діє). Стосується лише оновлень лаунчера.
    pub api_limited_secs: u64,
    pub config_url: String,
    pub cache_file: String,
    pub custom_file: String,
}

pub fn info(root: &Path) -> MirrorsInfo {
    let set = active();
    MirrorsInfo {
        content: set.content.clone(),
        update: set.update.clone(),
        direct: set.direct.clone(),
        source: set.source.to_string(),
        down: down_hosts(),
        preferred: preferred_host(),
        api_limited_secs: api_limit_left().map(|d| d.as_secs()).unwrap_or(0),
        config_url: MIRRORS_CONFIG_URL.unwrap_or("").to_string(),
        cache_file: root.join(CACHE_FILE).to_string_lossy().to_string(),
        custom_file: root.join(CUSTOM_FILE).to_string_lossy().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn with_direct() -> MirrorSet {
        let mut direct = BTreeMap::new();
        direct.insert(
            "hodiw1/terrapolis-hdteam".to_string(),
            OneOrMany::One("https://terrapolis-hdteam.pages.dev/".to_string()),
        );
        direct.insert(
            "bad key".to_string(),
            OneOrMany::One("https://x.example".to_string()),
        );
        direct.insert(
            "o/r@dev".to_string(),
            OneOrMany::Many(vec![
                "https://dev.example/{owner}".to_string(),
                "https://dev.example/r".to_string(),
            ]),
        );
        build(
            Some(MirrorsConfig {
                direct,
                ..MirrorsConfig::default()
            }),
            None,
            "custom",
        )
    }

    #[test]
    fn parses_repo_files() {
        let raw = repo_file("https://raw.githubusercontent.com/o/r/main/instances/a/manifest.json?t=1").unwrap();
        assert_eq!((raw.owner.as_str(), raw.repo.as_str(), raw.branch.as_str()), ("o", "r", "main"));
        assert_eq!(raw.path, "instances/a/manifest.json");
        let cdn = repo_file("https://cdn.jsdelivr.net/gh/o/r@dev/mods/x.jar").unwrap();
        assert_eq!((cdn.branch.as_str(), cdn.path.as_str()), ("dev", "mods/x.jar"));
        let gh = repo_file("https://github.com/o/r/raw/main/a.json").unwrap();
        assert_eq!(gh.path, "a.json");
        assert!(repo_file("https://github.com/o/r/releases/download/v1/a.exe").is_none());
        assert!(repo_file("https://example.com/a.json").is_none());
    }

    #[test]
    fn expands_candidates_in_order() {
        let list = content_candidates("https://raw.githubusercontent.com/o/r/main/mods/a%20b.jar");
        assert_eq!(list[0], "https://raw.githubusercontent.com/o/r/main/mods/a%20b.jar");
        assert!(list.contains(&"https://cdn.jsdelivr.net/gh/o/r@main/mods/a%20b.jar".to_string()));
        assert_eq!(list.iter().filter(|u| u.contains("raw.githubusercontent")).count(), 1);
        let other = content_candidates("https://example.com/file.bin");
        assert_eq!(other, vec!["https://example.com/file.bin".to_string()]);
    }

    #[test]
    fn proxy_templates_wrap_canonical_url() {
        let set = build(
            Some(MirrorsConfig {
                content: vec!["https://proxy.example/{url}".into(), "not a url".into()],
                ..MirrorsConfig::default()
            }),
            None,
            "custom",
        );
        assert_eq!(set.content[0], "https://proxy.example/{url}");
        assert!(set.content.iter().all(|t| t.starts_with("https://")));
    }

    #[test]
    fn direct_base_urls_without_placeholders() {
        let set = with_direct();
        // Ключ без @ — гілка main; плейсхолдери й «криві» ключі в прямих базах відкидаються.
        assert_eq!(
            set.direct,
            vec![
                DirectMirror {
                    owner: "hodiw1".into(),
                    repo: "terrapolis-hdteam".into(),
                    branch: "main".into(),
                    base: "https://terrapolis-hdteam.pages.dev".into(),
                },
                DirectMirror {
                    owner: "o".into(),
                    repo: "r".into(),
                    branch: "dev".into(),
                    base: "https://dev.example/r".into(),
                },
            ]
        );

        let url = "https://raw.githubusercontent.com/hodiw1/terrapolis-hdteam/main/instances/fazcraft/pack/mods/a%20b.jar";
        let pages = "https://terrapolis-hdteam.pages.dev/instances/fazcraft/pack/mods/a%20b.jar";
        let all = expand_candidates(&set, url, None);
        assert!(all.contains(&Candidate { url: pages.into(), tier: Tier::Direct }));
        // Метадані: оригінал (джерело істини) першим, пряма база — одразу за ним, CDN — у кінці.
        let meta = order_for_metadata(all.clone());
        assert_eq!(meta[0], url);
        assert_eq!(meta[1], pages);
        assert!(meta.last().unwrap().contains("jsdelivr"));
        // Файли (перевіряються SHA-256): пряма база першою.
        assert_eq!(order_for_download(all)[0], pages);

        // Інший репозиторій чи гілка пряму базу не отримують.
        let foreign = expand_candidates(&set, "https://raw.githubusercontent.com/hodiw1/terrapolis/main/update.json", None);
        assert!(foreign.iter().all(|c| c.tier != Tier::Direct));
        let branch = expand_candidates(&set, "https://raw.githubusercontent.com/hodiw1/terrapolis-hdteam/dev/a.json", None);
        assert!(branch.iter().all(|c| c.tier != Tier::Direct));

        // Адреса прямої бази розпізнається як файл репозиторію → решта дзеркал теж доступні.
        let back = repo_file_in(pages, &set.direct).unwrap();
        assert_eq!((back.repo.as_str(), back.path.as_str()), ("terrapolis-hdteam", "instances/fazcraft/pack/mods/a%20b.jar"));
        let from_pages = expand_candidates(&set, pages, None);
        assert!(from_pages.iter().any(|c| c.url == url && c.tier == Tier::Origin));
    }

    #[test]
    fn direct_config_round_trips_through_json() {
        let text = r#"{"content": [], "direct": {"hodiw1/terrapolis-hdteam": "https://terrapolis-hdteam.pages.dev"}}"#;
        let config = parse_config(text).unwrap();
        assert_eq!(direct_list(&config).len(), 1);
        let saved = serde_json::to_string(&config).unwrap();
        assert!(saved.contains("terrapolis-hdteam.pages.dev"));
        assert!(parse_config(r#"{"content": [], "direct": {"x": "http://insecure"}}"#).is_err());
    }

    #[test]
    fn branch_head_from_git_refs_pins_fresh_raw_url() {
        let refs = "001e# service=git-upload-pack\n0000015be51708f41df9aef0bf05b1b7f631fb35936e060a HEAD\0multi_ack symref=HEAD:refs/heads/main\n003de51708f41df9aef0bf05b1b7f631fb35936e060a refs/heads/main\n003fad07f1b8125bab0760f81fdc051124f7822a6640 refs/heads/main2\n0000";
        let sha = parse_refs(refs, "main").unwrap();
        assert_eq!(sha, "e51708f41df9aef0bf05b1b7f631fb35936e060a");
        assert_eq!(parse_refs(refs, "main2").unwrap(), "ad07f1b8125bab0760f81fdc051124f7822a6640");
        assert!(parse_refs(refs, "dev").is_none());

        // Незмінна адреса коміту — першою, адреса гілки (кеш до 5 хв) і дзеркала — запасні.
        let url = "https://raw.githubusercontent.com/o/r/main/instances/a/manifest.json";
        let list = order_for_metadata(expand_candidates(&builtin(), url, Some(&sha)));
        assert_eq!(list[0], format!("https://raw.githubusercontent.com/o/r/{sha}/instances/a/manifest.json"));
        assert_eq!(list[1], url);
        // Не SHA або вже закріплене посилання — без змін.
        assert_eq!(order_for_metadata(expand_candidates(&builtin(), url, Some("main")))[0], url);
        let pinned = format!("https://raw.githubusercontent.com/o/r/{sha}/a.json");
        assert_eq!(
            expand_candidates(&builtin(), &pinned, Some(&sha)).iter().filter(|c| c.url.contains(&sha)).count(),
            3 // raw + cdn + fastly за тим самим комітом, без дублікатів
        );
    }

    #[test]
    fn cache_busting_adds_timestamp() {
        let busted = bust("https://raw.githubusercontent.com/o/r/main/projects.json");
        let (_, value) = busted.split_once("?t=").unwrap();
        assert!(value.parse::<u64>().unwrap() > 1_700_000_000);
        assert!(bust("https://x.example/a.json?v=1").contains("?v=1&t="));
        // Негативний кеш 404 не залежить від ?t=.
        assert_eq!(missing_key(&busted), "https://raw.githubusercontent.com/o/r/main/projects.json");
    }

    #[test]
    fn api_rate_limit_never_touches_content_mirrors() {
        set_api_limit(Some(Instant::now() + Duration::from_secs(600)));
        assert!(api_limited());
        // Контур оновлень лаунчера: api.github.com пропускається, update.json через дзеркала — ні.
        let updates = update_candidates();
        assert!(updates.iter().all(|u| !u.contains("api.github.com")));
        assert!(updates.iter().any(|u| u.contains("update.json")));
        // Контур збірок: ні ліміт, ні «впалий» api.github.com не змінюють дзеркала файлів.
        mark_down("https://api.github.com/repos/o/r/releases/latest");
        let files = content_candidates("https://raw.githubusercontent.com/hodiw1/terrapolis-hdteam/main/projects.json");
        assert_eq!(files[0], "https://raw.githubusercontent.com/hodiw1/terrapolis-hdteam/main/projects.json");
        assert!(files.iter().all(|u| !u.contains("api.github.com")));
        assert!(!down_hosts().contains(&"raw.githubusercontent.com".to_string()));
        set_api_limit(None);
        assert!(update_candidates()[0].contains("api.github.com"));

        // Час скидання ліміту береться із заголовків GitHub.
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-ratelimit-reset", (stamp() + 120).to_string().parse().unwrap());
        note_api_limit(&headers);
        let left = api_limit_left().unwrap();
        assert!(left > Duration::from_secs(60) && left <= Duration::from_secs(121));
        set_api_limit(None);
    }

    // ── справжні HTTP-запити до локального сервера ──

    /// Мінімальний HTTP-сервер: `/ok` — JSON, `/missing` — 404, `/limited` — 429,
    /// `/slow` — заголовки через 6 с, `/stub` — HTML-заглушка замість JSON.
    async fn serve() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buffer = vec![0u8; 4096];
                    let read = socket.read(&mut buffer).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let path = path.split('?').next().unwrap_or("/").to_string();
                    let (status, body) = match path.as_str() {
                        "/ok" => ("200 OK", r#"{"value": 7}"#),
                        "/ok2" => ("200 OK", r#"{"value": 8}"#),
                        "/missing" => ("404 Not Found", "nope"),
                        "/limited" => ("429 Too Many Requests", "slow down"),
                        "/stub" => ("200 OK", "<html>blocked</html>"),
                        "/slow" => {
                            tokio::time::sleep(Duration::from_secs(6)).await;
                            ("200 OK", r#"{"value": 1}"#)
                        }
                        _ => ("404 Not Found", ""),
                    };
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        format!("http://127.0.0.1:{}", address.port())
    }

    #[derive(Deserialize)]
    struct Value {
        value: u32,
    }

    async fn fetch(urls: &[String]) -> std::result::Result<(u32, String), FetchError> {
        ALLOW_LOCAL.store(true, std::sync::atomic::Ordering::Relaxed);
        let client = Client::new();
        let request = Request {
            bust: true,
            ..Request::default()
        };
        fetch_list(&client, urls, &request, |text| {
            serde_json::from_str::<Value>(text).map(|v| v.value).map_err(|e| e.to_string())
        })
        .await
    }

    #[tokio::test]
    async fn failing_mirror_falls_through_to_a_working_one() {
        let base = serve().await;
        let urls = vec![format!("{base}/limited"), format!("{base}/stub"), format!("{base}/ok")];
        let (value, from) = fetch(&urls).await.ok().unwrap();
        assert_eq!(value, 7);
        assert!(from.ends_with("/ok"));
    }

    #[tokio::test]
    async fn priority_wins_over_speed_and_hung_mirror_is_skipped_fast() {
        let base = serve().await;
        // Обидва живі — береться перший за пріоритетом.
        let urls = vec![format!("{base}/ok2"), format!("{base}/ok")];
        assert_eq!(fetch(&urls).await.ok().unwrap().0, 8);
        // Перший «висить»: за FIRST_BYTE_TIMEOUT лаунчер переходить на наступний, а не чекає 20 с.
        let started = Instant::now();
        let urls = vec![format!("{base}/slow"), format!("{base}/ok")];
        assert_eq!(fetch(&urls).await.ok().unwrap().0, 7);
        assert!(started.elapsed() < FIRST_BYTE_TIMEOUT + Duration::from_secs(2));
    }

    #[tokio::test]
    async fn classifies_missing_and_offline() {
        let base = serve().await;
        assert!(matches!(
            fetch(&[format!("{base}/missing"), format!("{base}/limited")]).await,
            Err(FetchError::NotFound)
        ));
        // Нікого немає вдома — це «офлайн», а не «файл не знайдено».
        let dead = "http://127.0.0.1:1".to_string();
        assert!(matches!(fetch(&[dead]).await, Err(FetchError::Offline)));
    }
}
