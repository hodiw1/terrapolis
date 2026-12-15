pub const GITHUB_OWNER: &str = "hodiw1";
pub const GITHUB_REPO: &str = "terrapolis";
pub const GITHUB_BRANCH: &str = "main";
pub const LAUNCHER_NAME: &str = "CustomLauncher";

pub const PROJECT_PREFIX: &str = "terrapolis-";
pub const TRUSTED_OWNERS: [&str; 1] = [GITHUB_OWNER];
pub const PROJECT_LIST_TTL_SECS: u64 = 120;

/// Файл-реєстр кодів проєктів у репозиторії лаунчера:
/// `{"projects": {"MY-SERVER": {"name": "...", "repo": "owner/repo", "branch": "main"}}}`
pub const REGISTRY_FILE: &str = "projects.json";
/// Індекс збірок усередині репозиторію проєкту.
pub const INDEX_FILE: &str = "instances.json";
/// Старий формат: одна збірка = manifest.json у корені репозиторію.
pub const LEGACY_MANIFEST_FILE: &str = "manifest.json";

pub const DEFAULT_GAME_LANG: &str = "uk_ua";
pub const DEFAULT_UI_LANG: &str = "uk";
pub const DEFAULT_PRESET: &str = "medium";

/// CurseForge у каталозі контенту (моди, ресурс-паки, шейдери, готові збірки).
/// Працює з API-ключем гравця (Налаштування → «Джерела модів» або `CURSEFORGE_API_KEY`);
/// без ключа інтерфейс показує підказку, а Modrinth працює як завжди.
/// Щоб приховати платформу, досить змінити прапорець на `false` (і `ENABLE_CURSEFORGE` у `ui/js/state.js`).
pub const ENABLE_CURSEFORGE: bool = true;

// ───────────────────────────── Horizon (Rust) ─────────────────────────────

/// Horizon (Minecraft: Rust Edition) — неофіційний нативний клієнт: https://github.com/horizon-rust/horizon
pub const HORIZON_GITHUB_OWNER: &str = "horizon-rust";
pub const HORIZON_GITHUB_REPO: &str = "horizon";
/// Архів клієнта для Windows у релізі; за ним клієнтські релізи відрізняються від лаунчера й SDK.
pub const HORIZON_WINDOWS_ASSET: &str = "horizon-windows-x64.zip";
/// Рухомий тег, під яким виходить актуальний клієнт.
pub const HORIZON_NIGHTLY_TAG: &str = "nightly";
/// Єдина версія Minecraft, яку підтримує Horizon (та сама — `HORIZON_MC` у `ui/js/util.js`).
pub const HORIZON_MINECRAFT_VERSION: &str = "26.3";
pub const HORIZON_CLIENT_EXE: &str = "horizon-client.exe";
pub const HORIZON_PREPARE_EXE: &str = "horizon-prepare.exe";
/// Java для `horizon-prepare.exe`, якщо `research-lock.json` збірки її не називає.
pub const HORIZON_JAVA_MAJOR: u32 = 25;
pub const HORIZON_MODS_URL: &str = "https://playhorizon.dev/mods";

// ───────────────────────────── хмара (Supabase) ─────────────────────────────
//
// Акаунти `@username`, друзі, Rich Presence і спільні збірки. Схема бази, RPC-функції та
// політики Storage — у `docs/supabase_schema.sql`. Ключ — публічний (publishable / anon):
// напряму таблиці недоступні (RLS), уся робота йде через RPC з перевіркою токена акаунта.
// Якщо хмара недоступна, лаунчер працює повністю офлайн — гра й власні збірки не блокуються.

pub const SUPABASE_URL: &str = "https://hpkaynziqnhshpqvjjde.supabase.co";
pub const SUPABASE_ANON_KEY: &str = "sb_publishable_Sm5noZraiayaWIPTeH617g_REAi8azq";
/// Публічний бакет Storage для архівів спільних збірок: `<user_id>/<object_key>.zip`.
pub const SHARED_PACKS_BUCKET: &str = "shared-packs";
/// Інтервал heartbeat присутності (сервер вважає гравця офлайн через 150 с тиші).
pub const PRESENCE_HEARTBEAT_SECS: u64 = 45;
/// Найбільший архів спільної збірки (ліміт бакета — 45 МБ).
pub const MAX_SHARED_PACK_BYTES: u64 = 45 * 1024 * 1024;

// ───────────────────────────── дзеркала ─────────────────────────────
//
// Шаблон дзеркала — https-адреса з плейсхолдерами:
//   {owner} {repo} {branch} — частини оригінального посилання на файл у GitHub-репозиторії;
//                            шлях до файлу дописується в кінець шаблону;
//   {url}                   — повне оригінальне посилання (для проксі на кшталт
//                            `https://proxy.example.com/{url}`; працює і для github.com/releases).
// Порядок важливий: першим завжди пробується оригінальне посилання, далі — дзеркала за списком.

/// Дзеркала контенту: projects.json, instances.json, manifest.json і файли збірок.
pub const CONTENT_MIRRORS: &[&str] = &[
    "https://raw.githubusercontent.com/{owner}/{repo}/{branch}",
    "https://cdn.jsdelivr.net/gh/{owner}/{repo}@{branch}",
    "https://fastly.jsdelivr.net/gh/{owner}/{repo}@{branch}",
];

/// Прямі базові адреси (без плейсхолдерів) — статичні копії конкретного репозиторію, наприклад
/// Cloudflare Pages: `("hodiw1/terrapolis-hdteam", "https://terrapolis-hdteam.pages.dev")`
/// (ключ `owner/repo` — гілка `main`, або `owner/repo@branch`). Файл `path` репозиторію береться
/// з `{base}/{path}`. Для файлів збірок (перевіряються SHA-256) пряма база йде першою, для
/// метаданих — одразу після raw.githubusercontent.com (статичний хостинг оновлюється лише після деплою).
/// Можна додати й без перезбірки лаунчера — у `mirrors.json` (`"direct": {...}`).
/// Додавай лише хости під твоїм контролем: дзеркало може віддати manifest.json.
pub const DIRECT_MIRRORS: &[(&str, &str)] = &[];

/// Джерела інформації про нову версію лаунчера. Відповідь — або реліз GitHub
/// (`tag_name`, `body`, `assets`), або `update.json` (`version`, `notes`, `url`, `sha256`).
pub const UPDATE_MIRRORS: &[&str] = &[
    "https://api.github.com/repos/{owner}/{repo}/releases/latest",
    "https://raw.githubusercontent.com/{owner}/{repo}/{branch}/update.json",
    "https://cdn.jsdelivr.net/gh/{owner}/{repo}@{branch}/update.json",
];

/// Віддалений JSON з актуальним переліком дзеркал (`{"content": [...], "update": [...]}`).
/// Сам завантажується через CONTENT_MIRRORS, після успіху кешується в `<AppData>/mirrors.json`.
/// `None` — користуватися лише вбудованими дзеркалами.
pub const MIRRORS_CONFIG_URL: Option<&str> =
    Some("https://raw.githubusercontent.com/hodiw1/terrapolis/main/mirrors.json");

pub fn raw_url(owner: &str, repo: &str, branch: &str, path: &str) -> String {
    format!("https://raw.githubusercontent.com/{owner}/{repo}/{branch}/{path}")
}

pub fn registry_url() -> String {
    raw_url(GITHUB_OWNER, GITHUB_REPO, GITHUB_BRANCH, REGISTRY_FILE)
}
