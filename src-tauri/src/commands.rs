use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use std::path::{Path, PathBuf};

use crate::appearance::{Appearance, Backdrop};
use crate::changelog::{self, Changelog};
use crate::constants::ENABLE_CURSEFORGE;
use crate::config::{
    self, new_id, validate_api_key, validate_nickname, Config, Profile, ProjectBinding, CUSTOM_THEME, GAME_LANGS,
    LAYOUT_MODES, PRESETS, THEMES, UI_LANGS,
};
use crate::access;
use crate::custom::{self, CustomSpec, LoaderVersion, McVersion};
use crate::danger;
use crate::diagnostics::{self, Diagnosis};
use crate::error::{fail, AppError, Context, Result};
use crate::events::{phase, status, step};
use crate::hardware;
use crate::i18n::{self, tr};
use crate::import_pack::{self, ImportReport};
use crate::instance::{self, DiskInstance, DiskUsage};
use crate::horizon;
use crate::launch::{self, LastExit, LaunchRequest, Prepared};
use crate::loaders::LoaderKind;
use crate::manifest::{self, Manifest};
use crate::mirrors::{self, MirrorsInfo};
use crate::modpack::{self, ModpackReport};
use crate::modrinth;
use crate::mods::{self, Api, ContentKind, Source, Target};
use crate::network;
use crate::pack_debugger::{self, DebugReport, ExtrasChoice, ExtrasPolicy, ExtrasScan, Gate, RunOptions};
use crate::paths::{Paths, DATA_CHILDREN};
use crate::project::{self, AuthorBadge, InstanceEntry, ProjectIndex};
use crate::server_status::{ping as ping_server, ServerStatus};
use crate::state::AppState;
use crate::sync::{self, SyncReport};
use crate::system::{self, total_ram_mb, FileFilter};
use crate::share;
use crate::social::{self, AccountView, PlaySession};
use crate::t;
use crate::updater::{self, ReleaseInfo, UpdateOutcome};

/// Слоти ігрових ніків (і скінів) в одному акаунті. Ті, що вже є понад ліміт, лишаються.
pub(crate) const MAX_PROFILES: usize = 5;
const MAX_SKIN_BYTES: usize = 1024 * 1024;

// ───────────────────────────── допоміжне ─────────────────────────────

pub(crate) async fn load_ctx(app: &AppHandle) -> Result<(Config, Paths)> {
    let root = Paths::app_root(app)?;
    let config = config::load(&root).await;
    i18n::set_lang(&config.ui_lang);
    let paths = Paths::resolve(app, &config)?;
    Ok((config, paths))
}

/// Атомарно змінює config.json (без гонок між командами).
pub(crate) async fn update_config<R>(
    app: &AppHandle,
    state: &AppState,
    change: impl FnOnce(&mut Config) -> Result<R>,
) -> Result<R> {
    let _lock = state.config_lock.lock().await;
    if state.is_shutting_down() {
        return fail(tr("Лаунчер завершує роботу", "The launcher is shutting down"));
    }
    let root = Paths::app_root(app)?;
    let mut config = config::load(&root).await;
    let out = change(&mut config)?;
    config::save(&root, &config).await?;
    Ok(out)
}

pub(crate) fn busy_error() -> AppError {
    AppError(
        tr(
            "Зачекай — лаунчер ще виконує попередню дію",
            "Please wait — the launcher is still busy",
        )
        .to_string(),
    )
}

pub(crate) fn running_error() -> AppError {
    AppError(
        tr(
            "Спершу закрий Minecraft — поки гра запущена, це зробити не можна",
            "Close Minecraft first — this can't be done while the game is running",
        )
        .to_string(),
    )
}

/// HWND вікна лаунчера для нативних діалогів (як `isize`, щоб передати в окремий потік).
pub(crate) fn window_handle(window: &WebviewWindow) -> Option<isize> {
    #[cfg(windows)]
    {
        window.hwnd().ok().map(|hwnd| hwnd.0 as isize)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        None
    }
}

pub(crate) fn check_id(id: &str) -> Result<()> {
    if project::is_safe_id(id) {
        Ok(())
    } else {
        fail(tr("Некоректна назва збірки", "Invalid modpack id"))
    }
}

/// id профілю стає ім'ям файлу `skins/<id>.png` — жодних роздільників чи `..`.
fn check_profile_id(id: &str) -> Result<()> {
    if !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        Ok(())
    } else {
        fail(tr("Профіль не знайдено", "Profile not found"))
    }
}

/// Репозиторій спонсора лаунчера (Налаштування).
const SPONSOR_URL: &str = "https://github.com/WickedAtt";

/// «Спонсор лаунчера»: адреса зашита тут, інтерфейс її не передає.
#[tauri::command]
pub async fn open_sponsor() -> Result<()> {
    system::open_url(SPONSOR_URL)
}

/// Каталог модів самого Horizon (моди Java Edition у ньому не працюють).
#[tauri::command]
pub async fn open_horizon_mods() -> Result<()> {
    system::open_url(crate::constants::HORIZON_MODS_URL)
}

fn require_project(config: &Config) -> Result<ProjectBinding> {
    config.project.clone().ctx(tr(
        "Проєкт не підключено — введи код проєкту",
        "No project connected — enter a project code",
    ))
}

/// Безпечний максимум: уся пам'ять ПК мінус 2 ГБ для Windows і програм.
fn max_ram_mb(total: u64) -> u32 {
    total.saturating_sub(2048).clamp(1024, 65536) as u32
}

fn clamp_ram(value: u32) -> u32 {
    let max = max_ram_mb(total_ram_mb());
    let value = value.clamp(1024, max);
    value - value % 256
}

// ───────────────────────────── моделі для UI ─────────────────────────────

#[derive(Serialize)]
pub struct SettingsView {
    pub ram_mb: u32,
    pub graphics_preset: String,
    pub ui_lang: String,
    pub game_lang: String,
    pub data_dir: String,
    pub default_data_dir: String,
    pub auto_update_launcher: bool,
    pub auto_launch_after_install: bool,
    /// Ключ CurseForge збережено в налаштуваннях.
    pub curseforge_key_set: bool,
    /// Маска збереженого ключа («abcd…wxyz») — сам ключ в інтерфейс не повертається.
    pub curseforge_key_hint: String,
    /// Ключ береться зі змінної середовища.
    pub curseforge_key_env: bool,
    /// Акцентна палітра інтерфейсу.
    pub theme: String,
    pub appearance: Appearance,
    /// Макет головного вікна: `classic` | `redesigned`.
    pub layout_mode: String,
    /// Стандартний фон збірок без власного.
    pub hero_backdrop: Backdrop,
    pub notification_sounds: bool,
    pub gpu_preference: String,
    /// Відеокарту гравець обрав сам (інакше лаунчер підбирає її за знайденими адаптерами).
    pub gpu_user_set: bool,
    pub skin_optimization: bool,
    pub show_console: bool,
    /// «Гра по LAN без ліцензії» (вбудований Java-агент).
    pub allow_offline_lan: bool,
}

fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "•".repeat(chars.len().max(4));
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

fn settings_view(config: &Config, paths: &Paths, max: u32) -> SettingsView {
    let saved = config.curseforge_api_key.trim();
    SettingsView {
        ram_mb: config.ram_mb.clamp(1024, max),
        graphics_preset: config.graphics_preset.clone(),
        ui_lang: config.ui_lang.clone(),
        game_lang: config.game_lang.clone(),
        data_dir: paths.data.to_string_lossy().to_string(),
        default_data_dir: paths.root.to_string_lossy().to_string(),
        auto_update_launcher: config.auto_update_launcher,
        auto_launch_after_install: config.auto_launch_after_install,
        curseforge_key_set: !saved.is_empty(),
        curseforge_key_hint: if saved.is_empty() {
            String::new()
        } else {
            mask_key(saved)
        },
        curseforge_key_env: saved.is_empty() && config.curseforge_key().is_some(),
        theme: config.theme.clone(),
        appearance: config.appearance.clone(),
        layout_mode: config.layout_mode.clone(),
        hero_backdrop: config.hero_backdrop.clone(),
        notification_sounds: config.notification_sounds,
        gpu_preference: config.gpu_preference.clone(),
        gpu_user_set: config.gpu_user_set,
        skin_optimization: config.skin_optimization,
        show_console: config.show_console,
        allow_offline_lan: config.allow_offline_lan,
    }
}

#[derive(Serialize)]
pub struct InitInfo {
    pub launcher_version: String,
    pub total_ram_mb: u64,
    pub max_ram_mb: u32,
    pub settings: SettingsView,
    pub profiles: Vec<Profile>,
    pub active_profile: String,
    pub project: Option<ProjectBinding>,
    pub active_instance: String,
    pub game_running: Option<String>,
    /// Майстер першого запуску вже пройдено (@username + нік + палітра).
    pub onboarded: bool,
    /// Акаунт Terrapolis (`@username`); `needs_username` — показати вікно оновлення до v0.4.1.
    pub account: AccountView,
}

#[derive(Serialize)]
pub struct ProfilesView {
    pub profiles: Vec<Profile>,
    pub active_profile: String,
}

impl ProfilesView {
    pub(crate) fn of(config: &Config) -> Self {
        Self {
            profiles: config.profiles.clone(),
            active_profile: config.active_profile.clone(),
        }
    }
}

#[derive(Serialize)]
pub struct InstanceView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub server: String,
    pub image: String,
    /// Папка збірки в репозиторії: звідси беруться icon.png і фони (1.png..N.png, bg.png).
    pub asset_base: String,
    /// Готовий список фонів (імена файлів у `asset_base`), якщо папку збірки видно в GitHub API:
    /// серія `1.png..N.png` для слайд-шоу або один запасний фон. `None` — інтерфейс перевіряє сам.
    pub backgrounds: Option<Vec<String>>,
    pub minecraft_version: String,
    pub loader: String,
    pub loader_version: String,
    pub recommended_ram_mb: Option<u32>,
    pub size_bytes: Option<u64>,
    pub installed: bool,
    pub local_version: String,
    pub remote_version: String,
    pub update_available: bool,
    /// Власна збірка гравця (не з проєкту).
    pub custom: bool,
    /// Кількість увімкнених модів (лише для власних збірок).
    pub mods_count: Option<usize>,
    /// Звідки власна збірка: «Modrinth · 6.1.0» (порожньо — створена вручну).
    pub origin: String,
    /// Видимість власної збірки для друзів: private | public | on_request (порожньо — збірка проєкту).
    pub visibility: String,
    /// Спільну копію опубліковано в хмарі.
    pub published: bool,
    /// Збірку завантажено від друга: id його спільної копії.
    pub shared_from: String,
    /// Іконка власної збірки (data:image/png;base64,…); порожньо — показується значок завантажувача.
    pub icon: String,
    /// Бейдж «Автор»: для збірки проєкту — з manifest.json / autor.png / проєкту;
    /// для власної (`kind: custom`) інтерфейс показує @username гравця.
    pub author: AuthorBadge,
    /// Власна збірка: гравець приховав свій @username («Автор невідомий»).
    pub hide_author: bool,
    /// Власна збірка: відеокарта лише для неї (`""` — як у налаштуваннях лаунчера).
    pub gpu_preference: String,
    /// Власний пресет графіки збірки (`""` — стандартний із налаштувань лаунчера).
    pub graphics_preset: String,
    /// Збірка проєкту: гравець дозволив власні моди / ресурс-паки («Я знаю, що роблю»).
    pub allow_extra_mods: bool,
    /// Збірка проєкту відрізняється від еталону: дозволено власні файли або вони фактично є
    /// в mods/ / resourcepacks/ — бейдж «Модифікована».
    pub modified: bool,
    /// Сервер збірки в мережі Radmin VPN (`None` — VPN не потрібен / не вказано).
    pub vpn: Option<crate::radmin::VpnView>,
}

#[derive(Serialize)]
pub struct ProjectView {
    pub code: String,
    pub name: String,
    pub description: String,
    /// icon.png у корені репозиторію проєкту.
    pub icon: String,
    /// Список із кешу: жодне дзеркало не відповіло.
    pub offline: bool,
    /// Навіть кешу немає — показано лише збірки, встановлені на цьому комп'ютері.
    pub local_only: bool,
    /// Чи підключено проєкт (без нього в списку — лише власні збірки).
    pub has_project: bool,
    pub active_instance: String,
    pub instances: Vec<InstanceView>,
    /// Роль гравця в проєкті: `admin` | `member` | `""` (прав немає — список не фільтрується).
    /// Від неї залежить кнопка «Адмін-панель» у сайдбарі.
    pub role: String,
}

#[derive(Serialize)]
pub struct PlayOutcome {
    pub offline: bool,
    pub first_install: bool,
    /// Гру запущено. `false` — збірку лише встановлено / оновлено (автозапуск вимкнено).
    pub launched: bool,
    /// Файли збірки щойно встановлено або оновлено до нової версії.
    pub updated: bool,
    /// Звіт pre-launch дебагера (лише для збірок проєкту).
    pub debug: Option<DebugReport>,
    /// Запуск зупинено до старту JVM: у збірці проєкту знайдено сторонні моди / ресурс-паки,
    /// а гравець ще не дозволив їх. Інтерфейс питає «Я знаю, що роблю» / «Виправити» і
    /// повторює `play` з `extras: "allow" | "fix"`.
    pub extras: Option<ExtrasScan>,
}

#[derive(Serialize, Default)]
pub struct UpdateCheck {
    pub current: String,
    /// Знайдено новішу версію.
    pub available: bool,
    /// Інформація про реліз: версія, дата, повний опис змін.
    pub release: Option<ReleaseInfo>,
    /// Увімкнено автооновлення.
    pub auto: bool,
    /// Нова версія обов'язкова (`required` у релізі): інтерфейс блокується до оновлення.
    pub required: bool,
    pub restarting: bool,
    pub error: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct SettingsPatch {
    #[serde(default)]
    pub ram_mb: Option<u32>,
    #[serde(default)]
    pub graphics_preset: Option<String>,
    #[serde(default)]
    pub ui_lang: Option<String>,
    #[serde(default)]
    pub game_lang: Option<String>,
    #[serde(default)]
    pub active_instance: Option<String>,
    #[serde(default)]
    pub auto_update_launcher: Option<bool>,
    #[serde(default)]
    pub auto_launch_after_install: Option<bool>,
    /// Порожній рядок — видалити збережений ключ.
    #[serde(default)]
    pub curseforge_api_key: Option<String>,
    #[serde(default)]
    pub theme: Option<String>,
    /// Вигляд інтерфейсу — завжди повним блоком.
    #[serde(default)]
    pub appearance: Option<Appearance>,
    #[serde(default)]
    pub layout_mode: Option<String>,
    /// Стандартний фон — завжди повним блоком.
    #[serde(default)]
    pub hero_backdrop: Option<Backdrop>,
    #[serde(default)]
    pub notification_sounds: Option<bool>,
    #[serde(default)]
    pub gpu_preference: Option<String>,
    #[serde(default)]
    pub skin_optimization: Option<bool>,
    #[serde(default)]
    pub show_console: Option<bool>,
    #[serde(default)]
    pub allow_offline_lan: Option<bool>,
}

async fn build_view(
    paths: &Paths,
    binding: &ProjectBinding,
    entry: &InstanceEntry,
) -> InstanceView {
    let state = instance::load_state(paths, &entry.id).await;
    let remote =
        match manifest::load_cached(&project::remote_manifest_cache(paths, binding, &entry.id)).await {
            Some(remote) => Some(remote),
            // Офлайн без кешу проєкту — беремо копію маніфесту встановленої збірки.
            None => manifest::load_cached(&instance::manifest_cache(paths, &entry.id)).await,
        };
    let installed = state.installed && paths.instance_dir(&entry.id).is_dir();

    let (remote_version, manifest_size, mc, loader, loader_version, ram) = match &remote {
        Some(m) => (
            m.version.clone(),
            Some(manifest::total_size(m)),
            m.minecraft_version.clone(),
            m.loader.kind.clone(),
            m.loader.version.clone(),
            m.recommended_ram_mb,
        ),
        None => (
            String::new(),
            None,
            String::new(),
            String::new(),
            String::new(),
            None,
        ),
    };
    let asset_base = project::instance_asset_base(entry);
    let project_name = if binding.name.trim().is_empty() { &binding.code } else { &binding.name };
    let author = project::project_author(
        remote.as_ref().map(|m| m.author.as_str()).unwrap_or(""),
        &asset_base,
        project_name,
        &project::project_icon_url(&binding.index_url),
    );
    let size_bytes = entry.size_mb.map(|mb| mb * 1024 * 1024).or(manifest_size);
    let update_available =
        installed && !remote_version.is_empty() && remote_version != state.pack_version;
    let modified = installed && (state.allow_extra_mods || scan_extras(paths, &entry.id, &state).await.has_user_extras());

    InstanceView {
        id: entry.id.clone(),
        name: entry.name.clone(),
        description: entry.description.clone(),
        server: entry.server.clone(),
        image: entry.image.clone(),
        asset_base,
        backgrounds: entry.backgrounds.clone(),
        minecraft_version: if entry.minecraft_version.is_empty() {
            mc
        } else {
            entry.minecraft_version.clone()
        },
        loader: if entry.loader.is_empty() {
            loader
        } else {
            entry.loader.clone()
        },
        loader_version,
        recommended_ram_mb: entry.recommended_ram_mb.or(ram),
        size_bytes,
        installed,
        local_version: state.pack_version,
        remote_version,
        update_available,
        custom: false,
        mods_count: None,
        origin: String::new(),
        visibility: String::new(),
        published: false,
        shared_from: String::new(),
        icon: String::new(),
        author,
        hide_author: false,
        gpu_preference: String::new(),
        graphics_preset: state.graphics_preset.clone().unwrap_or_default(),
        allow_extra_mods: state.allow_extra_mods,
        modified,
        vpn: crate::radmin::VpnView::resolve(entry, remote.as_ref()),
    }
}

pub(crate) async fn custom_view(paths: &Paths, id: &str, spec: &CustomSpec) -> InstanceView {
    let state = instance::load_state(paths, id).await;
    let installed = state.installed && paths.instance_dir(id).is_dir();
    InstanceView {
        id: id.to_string(),
        name: spec.name.clone(),
        description: String::new(),
        server: String::new(),
        image: String::new(),
        asset_base: String::new(),
        backgrounds: None,
        minecraft_version: spec.minecraft_version.clone(),
        loader: spec.loader.clone(),
        loader_version: spec.loader_version.clone(),
        recommended_ram_mb: None,
        size_bytes: None,
        installed,
        local_version: String::new(),
        remote_version: String::new(),
        update_available: false,
        custom: true,
        mods_count: Some(mods::count_enabled(paths, id).await),
        origin: spec.origin.clone(),
        visibility: spec.visibility.clone(),
        published: !spec.shared_id.is_empty(),
        shared_from: spec.shared_from.clone(),
        icon: custom::icon_data_url(paths, id).await,
        author: AuthorBadge {
            kind: "custom",
            ..AuthorBadge::default()
        },
        hide_author: spec.hide_author,
        gpu_preference: spec.gpu_preference.clone(),
        graphics_preset: state.graphics_preset.clone().unwrap_or_default(),
        // Власні збірки не мають еталону проєкту — їх дебагер не чіпає.
        allow_extra_mods: false,
        modified: false,
        vpn: None,
    }
}

/// Зайві файли встановленої збірки проєкту відносно її manifest.json (копії встановленої версії).
async fn scan_extras(paths: &Paths, id: &str, state: &instance::InstanceState) -> ExtrasScan {
    let Some(manifest) = manifest::load_cached(&instance::manifest_cache(paths, id)).await else {
        return ExtrasScan::default();
    };
    let (root, owned) = (paths.instance_dir(id), state.files.clone());
    tokio::task::spawn_blocking(move || pack_debugger::scan_extras(&root, &manifest, &owned))
        .await
        .unwrap_or_default()
}

/// Список без проєкту: лише власні збірки гравця (лаунчер працює й без прив'язки до проєкту).
async fn local_view(app: &AppHandle, state: &AppState, config: &Config, paths: &Paths, persist: bool) -> Result<ProjectView> {
    let customs = custom::list(paths).await;
    let mut active = config.active_instance.clone();
    if !customs.iter().any(|(id, _)| *id == active) {
        active = customs.first().map(|(id, _)| id.clone()).unwrap_or_default();
        if persist && active != config.active_instance {
            let chosen = active.clone();
            update_config(app, state, move |config| {
                config.active_instance = chosen;
                Ok(())
            })
            .await?;
        }
    }
    let mut instances = Vec::with_capacity(customs.len());
    for (id, spec) in &customs {
        instances.push(custom_view(paths, id, spec).await);
    }
    Ok(ProjectView {
        code: String::new(),
        name: String::new(),
        description: String::new(),
        icon: String::new(),
        offline: false,
        local_only: false,
        has_project: false,
        active_instance: active,
        instances,
        role: String::new(),
    })
}

// ───────────────────────────── старт ─────────────────────────────

#[tauri::command]
pub async fn get_init_info(app: AppHandle, state: State<'_, AppState>) -> Result<InitInfo> {
    let (config, paths) = load_ctx(&app).await?;
    let total = total_ram_mb();
    let max = max_ram_mb(total);
    Ok(InitInfo {
        launcher_version: updater::current_version().to_string(),
        total_ram_mb: total,
        max_ram_mb: max,
        settings: settings_view(&config, &paths, max),
        profiles: config.profiles.clone(),
        active_profile: config.active_profile.clone(),
        project: config.project.clone(),
        active_instance: config.active_instance.clone(),
        game_running: state.running_game(),
        onboarded: config.onboarded && !config.profiles.is_empty(),
        account: social::account_view(&config),
    })
}

// ───────────────────────────── перший запуск ─────────────────────────────

// Крок 1 майстра (@username, перший нік і палітра) — `social::onboarding_account`.

/// Крок 2 майстра завершено: проєкт підключено або натиснуто «Пропустити».
#[tauri::command]
pub async fn finish_onboarding(app: AppHandle, state: State<'_, AppState>) -> Result<()> {
    update_config(&app, &state, |config| {
        if config.username.is_empty() {
            return fail(tr("Спершу обери @username", "Choose an @username first"));
        }
        if config.profiles.is_empty() {
            return fail(tr("Спершу вкажи нікнейм", "Enter a nickname first"));
        }
        config.onboarded = true;
        Ok(())
    })
    .await
}

/// Перевіряє нову версію лаунчера через UPDATE_MIRRORS. Якщо увімкнено автооновлення —
/// одразу встановлює її (як раніше), інакше лише повертає інформацію для сповіщення.
#[tauri::command]
pub async fn check_launcher_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<UpdateCheck> {
    let (config, _) = load_ctx(&app).await?;
    let mut check = UpdateCheck {
        current: updater::current_version().to_string(),
        auto: config.auto_update_launcher,
        ..UpdateCheck::default()
    };
    status(
        &app,
        tr(
            "Перевірка оновлень лаунчера…",
            "Checking for launcher updates…",
        ),
    );
    let info = match updater::fetch_latest(&state.client, false).await {
        Ok(info) => info,
        Err(error) => {
            check.error = Some(error.0);
            return Ok(check);
        }
    };
    check.available = updater::is_newer(&info);
    check.required = check.available && info.required;
    if let Ok(mut slot) = state.update.lock() {
        *slot = check.available.then(|| info.clone());
    }
    check.release = Some(info.clone());
    // Обов'язкове оновлення встановлюється з вікна «Продовжити» (незалежно від автооновлення):
    // інакше перевірка висіла б до перезапуску, а гравець не бачив би, що відбувається.
    if !check.available || check.required || !config.auto_update_launcher || state.running_game().is_some() {
        return Ok(check);
    }
    // Автооновлення: якщо лаунчер зайнятий іншою дією — лише покажемо сповіщення.
    let Ok(_guard) = state.busy.try_lock() else {
        return Ok(check);
    };
    match updater::install(&app, &state.client, &info).await {
        Ok(UpdateOutcome::Restarting) => check.restarting = true,
        Ok(UpdateOutcome::UpToDate) => check.available = false,
        Err(error) => check.error = Some(error.0),
    }
    Ok(check)
}

/// Кнопка «Завантажити» у сповіщенні або у вікні Changelog.
#[tauri::command]
pub async fn install_launcher_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<UpdateCheck> {
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    if state.running_game().is_some() {
        return Err(running_error());
    }
    let (config, _) = load_ctx(&app).await?;
    let cached = state.update.lock().ok().and_then(|slot| slot.clone());
    let info = match cached {
        Some(info) => info,
        None => updater::fetch_latest(&state.client, false).await?,
    };
    let mut check = UpdateCheck {
        current: updater::current_version().to_string(),
        available: updater::is_newer(&info),
        auto: config.auto_update_launcher,
        release: Some(info.clone()),
        ..UpdateCheck::default()
    };
    match updater::install(&app, &state.client, &info).await? {
        UpdateOutcome::Restarting => check.restarting = true,
        UpdateOutcome::UpToDate => check.available = false,
    }
    Ok(check)
}

// ───────────────────────────── проєкт ─────────────────────────────

#[tauri::command]
pub async fn connect_project(
    app: AppHandle,
    state: State<'_, AppState>,
    code: String,
) -> Result<ProjectBinding> {
    let (config, paths) = load_ctx(&app).await?;
    let (binding, index) = project::resolve_code(&state.client, &code).await?;
    let _ = project::save_cache(&paths, &binding, &index).await;
    let saved = binding.clone();
    // Вибрана власна збірка лишається вибраною й після підключення проєкту.
    let custom_selected = !config.active_instance.is_empty()
        && custom::load(&paths, &config.active_instance).await.is_some();
    update_config(&app, &state, move |config| {
        let keep = custom_selected || project::find(&index, &config.active_instance).is_some();
        if !keep {
            config.active_instance = index
                .instances
                .first()
                .map(|e| e.id.clone())
                .unwrap_or_default();
        }
        config.project = Some(saved);
        Ok(())
    })
    .await?;
    Ok(binding)
}

#[tauri::command]
pub async fn leave_project(app: AppHandle, state: State<'_, AppState>) -> Result<()> {
    let (config, paths) = load_ctx(&app).await?;
    let custom_selected = !config.active_instance.is_empty()
        && custom::load(&paths, &config.active_instance).await.is_some();
    update_config(&app, &state, move |config| {
        config.project = None;
        if !custom_selected {
            config.active_instance.clear();
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn list_projects(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<project::ProjectCard>> {
    let (_, paths) = load_ctx(&app).await?;
    project::discover_projects(&state.client, &paths).await
}

#[tauri::command]
pub async fn load_changelog(app: AppHandle, state: State<'_, AppState>) -> Result<Changelog> {
    let (config, paths) = load_ctx(&app).await?;
    Ok(changelog::load(&state.client, &paths, config.project.as_ref()).await)
}

/// Асинхронна команда: синхронні команди Tauri виконуються в головному потоці вікна.
#[tauri::command]
pub async fn open_github(repo: String, kind: String, tag: String) -> Result<()> {
    system::open_github(&repo, &kind, &tag)
}

/// Список збірок проєкту, з якого будується [`ProjectView`].
struct ResolvedIndex {
    index: ProjectIndex,
    /// Жодне дзеркало не відповіло — список із кешу.
    offline: bool,
    /// Навіть кешу немає — лише збірки, встановлені на цьому комп'ютері.
    local_only: bool,
    /// Чи можна виправляти config.json за цим списком (кеш першого кадру — ні).
    persist: bool,
}

/// Мережа → дзеркала → кеш індексу → лише встановлені збірки. Запуск уже
/// встановлених збірок не блокується, навіть якщо недоступно геть усе.
async fn resolve_index(
    state: &AppState,
    paths: &Paths,
    binding: &ProjectBinding,
    customs: &[(String, CustomSpec)],
) -> Result<ResolvedIndex> {
    match project::load_index(&state.client, paths, binding).await {
        Ok((index, origin)) => Ok(ResolvedIndex {
            index,
            offline: origin.offline(),
            local_only: false,
            persist: true,
        }),
        Err(error) => {
            let local = project::local_index(paths, binding).await;
            if local.instances.is_empty() && customs.is_empty() {
                return Err(error);
            }
            Ok(ResolvedIndex {
                index: local,
                offline: true,
                local_only: true,
                persist: true,
            })
        }
    }
}

#[tauri::command]
pub async fn load_project(app: AppHandle, state: State<'_, AppState>) -> Result<ProjectView> {
    let (config, paths) = load_ctx(&app).await?;
    let Some(binding) = config.project.clone() else {
        return local_view(&app, &state, &config, &paths, true).await;
    };
    let customs = custom::list(&paths).await;
    // Права гравця (адмін-панель проєкту) — паралельно зі списком збірок.
    let (resolved, access) = futures_util::future::join(
        resolve_index(&state, &paths, &binding, &customs),
        access::refresh(&state, &config, &paths, &binding),
    )
    .await;
    let mut resolved = resolved?;
    if resolved.offline {
        // Список — із кешу, але дзеркала файлів можуть бути живі: маніфести збірок покажуть.
        if refresh_manifests(&state, &paths, &binding, &resolved.index).await.reachable() {
            resolved.offline = false;
        }
    }
    assemble_view(&app, &state, &config, &paths, &binding, resolved, &customs, access).await
}

/// Підсумок перевірки manifest.json збірок списку.
#[derive(Default)]
struct ManifestCheck {
    /// Скільки маніфестів отримано.
    ok: usize,
    /// Справжня недоступність (мережа, таймаут, 403/429/5xx) — лише це «дзеркала недоступні».
    unreachable: usize,
    /// id збірок, чий маніфест джерело повернуло як 404: папки збірки в репозиторії вже немає.
    missing: Vec<String>,
}

impl ManifestCheck {
    /// Хоч одне джерело відповіло (і «є», і «немає такого файлу») — дзеркала живі.
    fn reachable(&self) -> bool {
        self.ok > 0 || !self.missing.is_empty()
    }
}

/// Свіжі manifest.json усіх збірок списку (паралельно, через дзеркала з обходом кешу CDN) →
/// кеш віддалених маніфестів (звідси «є оновлення» / кнопка «ОНОВИТИ»).
async fn refresh_manifests(
    state: &AppState,
    paths: &Paths,
    binding: &ProjectBinding,
    index: &ProjectIndex,
) -> ManifestCheck {
    let results = futures_util::future::join_all(
        index
            .instances
            .iter()
            .filter(|entry| !entry.manifest.is_empty())
            .map(|entry| async move {
                let result = manifest::fetch_checked(&state.client, &entry.manifest).await;
                if let Ok(fresh) = &result {
                    let cache = project::remote_manifest_cache(paths, binding, &entry.id);
                    let _ = manifest::save_cache(&cache, fresh).await;
                }
                (entry.id.clone(), result.map(|_| ()))
            }),
    )
    .await;
    let mut check = ManifestCheck::default();
    for (id, result) in results {
        match result {
            Ok(()) => check.ok += 1,
            Err(manifest::FetchFailure::Missing) => check.missing.push(id),
            Err(manifest::FetchFailure::Unreachable) => check.unreachable += 1,
            // Битий маніфест — помилка адміністратора, а не дзеркал; збірка лишається в списку.
            Err(manifest::FetchFailure::Invalid) => {}
        }
    }
    check
}

/// Перший кадр лаунчера: список збірок лише з диска (кеш індексу проєкту, встановлені й власні
/// збірки) — без мережі й без записів у config.json. Свіжий список потім дає `load_project`.
/// `None` — на диску ще нічого показати.
#[tauri::command]
pub async fn load_project_cached(app: AppHandle, state: State<'_, AppState>) -> Result<Option<ProjectView>> {
    let (config, paths) = load_ctx(&app).await?;
    let Some(binding) = config.project.clone() else {
        return local_view(&app, &state, &config, &paths, false).await.map(Some);
    };
    let customs = custom::list(&paths).await;
    let index = match project::load_cache(&paths, &binding).await {
        Some(index) => index,
        None => project::local_index(&paths, &binding).await,
    };
    if index.instances.is_empty() && customs.is_empty() {
        return Ok(None);
    }
    let resolved = ResolvedIndex {
        index,
        offline: false,
        local_only: false,
        persist: false,
    };
    let access = access::cached(&paths, &config, &binding).await;
    assemble_view(&app, &state, &config, &paths, &binding, resolved, &customs, access)
        .await
        .map(Some)
}

/// Збирає [`ProjectView`]: вибрана збірка, стан кожної збірки (встановлена / є оновлення)
/// за кешем віддалених manifest.json і локальними `state.json`.
async fn assemble_view(
    app: &AppHandle,
    state: &AppState,
    config: &Config,
    paths: &Paths,
    binding: &ProjectBinding,
    resolved: ResolvedIndex,
    customs: &[(String, CustomSpec)],
    access: Option<access::ProjectAccess>,
) -> Result<ProjectView> {
    let ResolvedIndex {
        mut index,
        offline,
        local_only,
        persist,
    } = resolved;
    // Сховані для гравця збірки проєкту не потрапляють ні в список проєкту, ні у вкладку «All».
    // Власні збірки (customs) фільтр не чіпає.
    if let Some(access) = &access {
        access.filter(&mut index);
    }

    let mut active = config.active_instance.clone();
    if project::find(&index, &active).is_none() && !customs.iter().any(|(id, _)| *id == active) {
        active = index
            .instances
            .first()
            .map(|e| e.id.clone())
            .or_else(|| customs.first().map(|(id, _)| id.clone()))
            .unwrap_or_default();
        // Офлайн (лише встановлені збірки) — вибір гравця в конфігу не перезаписуємо.
        if !local_only && persist {
            let chosen = active.clone();
            update_config(app, state, move |config| {
                config.active_instance = chosen;
                Ok(())
            })
            .await?;
        }
    }

    let mut instances = Vec::with_capacity(index.instances.len());
    for entry in &index.instances {
        instances.push(build_view(paths, binding, entry).await);
    }
    for (id, spec) in customs {
        instances.push(custom_view(paths, id, spec).await);
    }
    let name = project::display_name(binding, &index);
    if name != binding.name && !local_only && persist {
        // Виправляємо збережену назву («Myteam» → «MyTeam»), щоб вона була правильна й до завантаження.
        let fixed = name.clone();
        let _ = update_config(app, state, move |config| {
            if let Some(project) = config.project.as_mut() {
                project.name = fixed;
            }
            Ok(())
        })
        .await;
    }
    Ok(ProjectView {
        code: binding.code.clone(),
        name,
        description: index.description.clone(),
        icon: project::project_icon_url(&binding.index_url),
        offline,
        local_only,
        has_project: true,
        active_instance: active,
        instances,
        role: access.map(|access| access.role).unwrap_or_default(),
    })
}

// ───────────────────────────── синхронізація ─────────────────────────────

/// Результат кнопки «Синхронізувати» у верхній панелі.
#[derive(Serialize)]
pub struct SyncCheck {
    /// Перевірка нової версії лаунчера (без автовстановлення — лише сповіщення).
    pub launcher: UpdateCheck,
    /// Свіжий список збірок; `None` — проєкт не підключено або його не вдалося завантажити.
    pub project: Option<ProjectView>,
    pub project_error: Option<String>,
    /// Назви збірок, що з'явилися в проєкті з моменту попереднього завантаження списку.
    pub new_instances: Vec<String>,
    /// Назви встановлених збірок, для яких вийшла нова версія manifest.json.
    pub updates: Vec<String>,
    /// Скільки manifest.json не вдалося отримати з жодного дзеркала.
    pub manifest_errors: usize,
    /// Збірки, які адміністратор прибрав із проєкту: видалені з диска / відкладені / зі
    /// збереженими світами. Порожньо, якщо список збірок не вдалося отримати повністю.
    pub removed: project::PruneReport,
}

struct ProjectSync {
    view: ProjectView,
    new_instances: Vec<String>,
    manifest_errors: usize,
    removed: project::PruneReport,
}

/// Видаляє з диска збірки цього проєкту, яких немає у свіжому повному списку. Запущена гра
/// (або зайнятий лаунчер: встановлення, ремонт, зміни модів) відкладає видалення до наступної
/// синхронізації — файли під живим процесом не чіпаємо.
async fn prune_vanished_now(
    state: &AppState,
    paths: &Paths,
    binding: &ProjectBinding,
    index: &ProjectIndex,
) -> project::PruneReport {
    let busy = state.busy.try_lock();
    let mods = state.mods_lock.try_lock();
    let idle = busy.is_ok() && mods.is_ok();
    let mut running: std::collections::HashSet<String> = state
        .processes
        .lock()
        .map(|processes| processes.keys().cloned().collect())
        .unwrap_or_default();
    running.extend(state.running_game());
    project::prune_vanished(paths, binding, index, |id| !idle || running.contains(id)).await
}

/// Оновлює список збірок проєкту та віддалені manifest.json кожної збірки (через дзеркала,
/// з обходом кешу CDN), після чого будує свіжий [`ProjectView`].
async fn sync_project(
    app: &AppHandle,
    state: &AppState,
    config: &Config,
    paths: &Paths,
    binding: &ProjectBinding,
) -> Result<ProjectSync> {
    // Попередній список — до того, як load_index перезапише кеш індексу.
    let before: Option<std::collections::HashSet<String>> = project::load_cache(paths, binding)
        .await
        .map(|index| index.instances.into_iter().map(|entry| entry.id).collect());
    let customs = custom::list(paths).await;
    let (resolved, access) = futures_util::future::join(
        resolve_index(state, paths, binding, &customs),
        access::refresh(state, config, paths, binding),
    )
    .await;
    let mut resolved = resolved?;

    // Збірки, які адміністратор прибрав із проєкту, видаляються лише за свіжим ПОВНИМ списком
    // (`complete`): кеш, офлайн, 403/429 і запасні джерела нічого не видаляють.
    // Спершу — очищення: маніфести збірок, яких уже немає в списку, навіть не запитуємо.
    let mut removed = if resolved.index.complete && !resolved.local_only {
        prune_vanished_now(state, paths, binding, &resolved.index).await
    } else {
        project::PruneReport::default()
    };

    // Маніфести актуальних збірок перевіряємо завжди, навіть якщо список — із кешу: контур файлів
    // збірок не залежить ні від індексу, ні від api.github.com. Хоч одна відповідь — не офлайн.
    let mut manifest_errors = 0usize;
    if !resolved.local_only {
        let check = refresh_manifests(state, paths, binding, &resolved.index).await;
        if check.reachable() {
            resolved.offline = false;
        }
        if !resolved.offline {
            // 404 — не «дзеркала недоступні»: лише мережа, таймаути й 403/429/5xx.
            manifest_errors = check.unreachable;
        }
        // Папку збірки видалено з репозиторію, а запис у списку (чи в кеші) лишився: картка зникає
        // одразу, кеш списку виправляється, а встановлену копію прибирає очищення — але лише за
        // повним свіжим списком (з кешу файли на диску не видаляються).
        if !project::drop_missing(&mut resolved.index, &check.missing).is_empty() {
            let _ = project::save_cache(paths, binding, &resolved.index).await;
            if resolved.index.complete {
                removed.absorb(prune_vanished_now(state, paths, binding, &resolved.index).await);
            }
        }
    }

    let new_instances: Vec<String> = match &before {
        Some(before) if !resolved.local_only => resolved
            .index
            .instances
            .iter()
            .filter(|entry| !before.contains(&entry.id))
            .map(|entry| entry.name.clone())
            .collect(),
        _ => Vec::new(),
    };
    let view = assemble_view(app, state, config, paths, binding, resolved, &customs, access).await?;
    Ok(ProjectSync {
        view,
        new_instances,
        manifest_errors,
        removed,
    })
}

/// Кнопка «Синхронізувати»: паралельно перевіряє нову версію лаунчера, нові збірки
/// в підключеному проєкті та оновлення manifest.json уже встановлених збірок.
#[tauri::command]
pub async fn sync_all(app: AppHandle, state: State<'_, AppState>) -> Result<SyncCheck> {
    let (config, paths) = load_ctx(&app).await?;
    let state: &AppState = &state;
    // Ручна перевірка — з чистого аркуша: забуваємо збої хостів, 404 і вибране дзеркало.
    mirrors::reset_health();

    let launcher = async {
        let mut check = UpdateCheck {
            current: updater::current_version().to_string(),
            auto: config.auto_update_launcher,
            ..UpdateCheck::default()
        };
        match updater::fetch_latest(&state.client, true).await {
            Ok(info) => {
                check.available = updater::is_newer(&info);
                check.required = check.available && info.required;
                if let Ok(mut slot) = state.update.lock() {
                    *slot = check.available.then(|| info.clone());
                }
                check.release = Some(info);
            }
            Err(error) => check.error = Some(error.0),
        }
        check
    };
    let project = async {
        match &config.project {
            Some(binding) => Some(sync_project(&app, state, &config, &paths, binding).await),
            // Без проєкту синхронізуємо лише список власних збірок.
            None => Some(local_view(&app, state, &config, &paths, true).await.map(|view| ProjectSync {
                view,
                new_instances: Vec::new(),
                manifest_errors: 0,
                removed: project::PruneReport::default(),
            })),
        }
    };
    let (launcher, project) = futures_util::future::join(launcher, project).await;

    let mut out = SyncCheck {
        launcher,
        project: None,
        project_error: None,
        new_instances: Vec::new(),
        updates: Vec::new(),
        manifest_errors: 0,
        removed: project::PruneReport::default(),
    };
    match project {
        Some(Ok(synced)) => {
            out.updates = synced
                .view
                .instances
                .iter()
                .filter(|inst| inst.update_available && !inst.custom)
                .map(|inst| inst.name.clone())
                .collect();
            out.new_instances = synced.new_instances;
            out.manifest_errors = synced.manifest_errors;
            out.removed = synced.removed;
            out.project = Some(synced.view);
        }
        Some(Err(error)) => out.project_error = Some(error.0),
        None => {}
    }
    // Синхронізація розгорнула багато тимчасових буферів (JSON, мережа) — повертаємо пам'ять системі.
    system::trim_memory_later(std::time::Duration::from_secs(2));
    Ok(out)
}

/// Версія Microsoft Edge WebView2 Runtime: чи не застаріла вона (перевірка при старті, без блокування офлайн).
#[tauri::command]
pub async fn check_webview(state: State<'_, AppState>) -> Result<system::WebviewStatus> {
    Ok(system::webview_status(&state.client).await)
}

/// «Оновити WebView2»: офіційний Evergreen Bootstrapper Microsoft (адреса зашита в бекенді).
#[tauri::command]
pub async fn open_webview_download() -> Result<()> {
    system::open_url(system::WEBVIEW2_DOWNLOAD_URL)
}

/// Підтягує manifest.json збірки, щоб показати точний розмір і чи є оновлення.
#[tauri::command]
pub async fn instance_details(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<InstanceView> {
    check_id(&instance_id)?;
    let (config, paths) = load_ctx(&app).await?;
    if let Some(spec) = custom::load(&paths, &instance_id).await {
        return Ok(custom_view(&paths, &instance_id, &spec).await);
    }
    let binding = require_project(&config)?;
    access::ensure_allowed(access::cached(&paths, &config, &binding).await.as_ref(), &instance_id)?;
    let index = match project::load_cache(&paths, &binding).await {
        Some(index) => Some(index),
        None => project::load_index(&state.client, &paths, &binding)
            .await
            .ok()
            .map(|(index, _origin)| index),
    };
    let entry = match index.as_ref().and_then(|i| project::find(i, &instance_id)).cloned() {
        Some(entry) => entry,
        None => project::find(&project::local_index(&paths, &binding).await, &instance_id)
            .cloned()
            .ctx(tr(
                "Збірку не знайдено в проєкті",
                "Modpack not found in the project",
            ))?,
    };
    if !entry.manifest.is_empty() {
        if let Ok(fresh) = manifest::fetch(&state.client, &entry.manifest).await {
            let _ = manifest::save_cache(
                &project::remote_manifest_cache(&paths, &binding, &entry.id),
                &fresh,
            )
            .await;
        }
    }
    Ok(build_view(&paths, &binding, &entry).await)
}

#[tauri::command]
pub async fn server_status(address: String) -> Result<ServerStatus> {
    Ok(ping_server(&address).await)
}

// ───────────────────────────── налаштування ─────────────────────────────

#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    patch: SettingsPatch,
) -> Result<SettingsView> {
    if let Some(preset) = &patch.graphics_preset {
        if !PRESETS.contains(&preset.as_str()) {
            return fail("unknown preset");
        }
    }
    if let Some(lang) = &patch.ui_lang {
        if !UI_LANGS.contains(&lang.as_str()) {
            return fail("unknown ui language");
        }
    }
    if let Some(lang) = &patch.game_lang {
        if !GAME_LANGS.contains(&lang.as_str()) {
            return fail("unknown game language");
        }
    }
    if let Some(id) = &patch.active_instance {
        check_id(id)?;
    }
    if let Some(key) = &patch.curseforge_api_key {
        validate_api_key(key.trim())?;
    }
    if let Some(theme) = &patch.theme {
        if !THEMES.contains(&theme.as_str()) && theme != CUSTOM_THEME {
            return fail("unknown theme");
        }
    }
    if let Some(layout) = &patch.layout_mode {
        if !LAYOUT_MODES.contains(&layout.as_str()) {
            return fail("unknown layout mode");
        }
    }
    let appearance = patch.appearance.as_ref().map(Appearance::checked).transpose()?;
    let backdrop = patch.hero_backdrop.as_ref().map(Backdrop::checked).transpose()?;
    if let Some(gpu) = &patch.gpu_preference {
        if !hardware::GPU_PREFERENCES.contains(&gpu.as_str()) {
            return fail("unknown gpu preference");
        }
    }

    let game_lang_changed = update_config(&app, &state, |config| {
        if let Some(look) = appearance {
            config.appearance = look;
        }
        if let Some(layout) = patch.layout_mode.clone() {
            config.layout_mode = layout;
        }
        if let Some(backdrop) = backdrop {
            config.hero_backdrop = backdrop;
        }
        if let Some(theme) = patch.theme.clone() {
            if !config::is_theme(&theme, &config.appearance.custom_accent) {
                return fail("custom theme needs a HEX colour");
            }
            config.theme = theme;
        }
        // Власний колір прибрали, а палітра без нього не існує.
        if !config::is_theme(&config.theme, &config.appearance.custom_accent) {
            config.theme = THEMES[0].to_string();
        }
        if let Some(auto) = patch.auto_update_launcher {
            config.auto_update_launcher = auto;
        }
        if let Some(auto) = patch.auto_launch_after_install {
            config.auto_launch_after_install = auto;
        }
        if let Some(sounds) = patch.notification_sounds {
            config.notification_sounds = sounds;
        }
        if let Some(on) = patch.skin_optimization {
            config.skin_optimization = on;
        }
        if let Some(on) = patch.show_console {
            config.show_console = on;
        }
        if let Some(on) = patch.allow_offline_lan {
            config.allow_offline_lan = on;
        }
        if let Some(gpu) = patch.gpu_preference.clone() {
            config.gpu_preference = gpu;
            config.gpu_user_set = true;
        }
        if let Some(key) = &patch.curseforge_api_key {
            config.curseforge_api_key = key.trim().to_string();
        }
        if let Some(ram) = patch.ram_mb {
            config.ram_mb = clamp_ram(ram);
        }
        if let Some(preset) = patch.graphics_preset.clone() {
            config.graphics_preset = preset;
        }
        if let Some(lang) = patch.ui_lang.clone() {
            i18n::set_lang(&lang);
            config.ui_lang = lang;
        }
        if let Some(id) = patch.active_instance.clone() {
            config.active_instance = id;
        }
        let mut changed = None;
        if let Some(lang) = patch.game_lang.clone() {
            if lang != config.game_lang {
                changed = Some(lang.clone());
            }
            config.game_lang = lang;
        }
        Ok(changed)
    })
    .await?;

    // Мову гри одразу прописуємо у всі встановлені збірки (лише ключ lang, решта options.txt не змінюється).
    let (config, paths) = load_ctx(&app).await?;
    if let Some(lang) = game_lang_changed {
        for disk in instance::list_on_disk(&paths).await {
            if disk.installed {
                let _ = instance::apply_lang(&paths, &disk.id, &lang).await;
            }
        }
    }
    Ok(settings_view(&config, &paths, max_ram_mb(total_ram_mb())))
}

/// Активні дзеркала, джерело конфігу і хости, що зараз не відповідають.
#[tauri::command]
pub async fn mirrors_info(app: AppHandle) -> Result<MirrorsInfo> {
    let root = Paths::app_root(&app)?;
    Ok(mirrors::info(&root))
}

#[tauri::command]
pub async fn apply_graphics_preset(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<()> {
    check_id(&instance_id)?;
    if state.running_game().as_deref() == Some(instance_id.as_str()) {
        return Err(running_error());
    }
    let (config, paths) = load_ctx(&app).await?;
    let mut st = instance::load_state(&paths, &instance_id).await;
    if !st.installed {
        return fail(tr(
            "Збірку ще не встановлено — пресет застосується автоматично під час встановлення",
            "The modpack isn't installed yet — the preset will be applied during installation",
        ));
    }
    let preset = instance::effective_preset(&st, &config.graphics_preset);
    instance::apply_preset(&paths, &instance_id, &preset).await?;
    st.preset_applied = true;
    st.preset_pending = false;
    instance::save_state(&paths, &instance_id, &st).await
}

/// Пресет графіки лише для цієї збірки (`""` — успадкувати стандартний із налаштувань).
/// Зберігається в стані збірки й одразу записується в її options.txt (лише графіка:
/// гучність, клавіші й чутливість миші не змінюються); під час гри — перед наступним запуском.
#[tauri::command]
pub async fn set_instance_preset(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    preset: String,
) -> Result<instance::PresetChange> {
    check_id(&instance_id)?;
    let own = match preset.trim() {
        "" => None,
        value if PRESETS.contains(&value) => Some(value.to_string()),
        _ => return fail("unknown preset"),
    };
    let (config, paths) = load_ctx(&app).await?;
    // Збірка проєкту, якої ще немає на диску: порожню теку не створюємо — до встановлення
    // вона й так отримає стандартний пресет.
    if !paths.instance_dir(&instance_id).is_dir() {
        return fail(tr(
            "Спершу встанови збірку — після цього пресет можна буде обрати саме для неї",
            "Install the modpack first — then you can choose a preset just for it",
        ));
    }
    let running = state.running_game().as_deref() == Some(instance_id.as_str());
    instance::set_preset(&paths, &instance_id, own, &config.graphics_preset, running).await
}

#[tauri::command]
pub async fn pick_folder(window: WebviewWindow) -> Result<Option<String>> {
    system::pick_folder(
        window_handle(&window),
        tr(
            "Обери папку для лаунчера та збірок",
            "Choose a folder for the launcher and modpacks",
        ),
    )
    .await
}

#[tauri::command]
pub async fn set_data_dir(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    move_files: bool,
) -> Result<String> {
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    if state.running_game().is_some() {
        return Err(running_error());
    }
    let (_, paths) = load_ctx(&app).await?;
    let target = system::normalize_dir(&path)?;
    let old = paths.data.clone();
    if target == old {
        return Ok(old.to_string_lossy().to_string());
    }
    for child in DATA_CHILDREN {
        if target.starts_with(old.join(child)) {
            return fail(tr(
                "Нова папка не може бути всередині поточної папки зі збірками",
                "The new folder can't be inside the current modpack folder",
            ));
        }
    }
    let check = target.clone();
    tokio::task::spawn_blocking(move || system::check_writable(&check)).await??;

    if move_files {
        for child in DATA_CHILDREN {
            let destination = target.join(child);
            if destination.exists() && !system::is_dir_empty(&destination) {
                return fail(t!(
                    "У новій папці вже є дані лаунчера («{}»). Обери порожню папку.",
                    "The new folder already contains launcher data (\"{}\"). Choose an empty folder.",
                    child
                ));
            }
        }
        for child in DATA_CHILDREN {
            status(&app, &t!("Перенесення «{}»…", "Moving \"{}\"…", child));
            let from = old.join(child);
            let to = target.join(child);
            tokio::task::spawn_blocking(move || system::move_dir(&from, &to)).await??;
        }
        status(&app, tr("Файли перенесено", "Files moved"));
    }

    let root = paths.root.clone();
    let stored = if target == root {
        String::new()
    } else {
        target.to_string_lossy().to_string()
    };
    update_config(&app, &state, move |config| {
        config.data_dir = stored;
        Ok(())
    })
    .await?;
    Ok(target.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn open_data_folder(app: AppHandle) -> Result<()> {
    let (_, paths) = load_ctx(&app).await?;
    system::open_folder(&paths.data)
}

// ───────────────────────────── профілі та скіни ─────────────────────────────

#[tauri::command]
pub async fn add_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    nickname: String,
) -> Result<ProfilesView> {
    load_ctx(&app).await?;
    let nickname = nickname.trim().to_string();
    validate_nickname(&nickname)?;
    update_config(&app, &state, move |config| {
        if config
            .profiles
            .iter()
            .any(|p| p.nickname.eq_ignore_ascii_case(&nickname))
        {
            return fail(tr(
                "Такий нікнейм уже є у списку",
                "This nickname is already in the list",
            ));
        }
        if config.profiles.len() >= MAX_PROFILES {
            return fail(t!(
                "Усі слоти профілів зайняті (максимум {})",
                "All profile slots are taken (max {})",
                MAX_PROFILES
            ));
        }
        let profile = Profile {
            id: new_id(),
            nickname,
            has_skin: false,
        };
        config.active_profile = profile.id.clone();
        config.profiles.push(profile);
        Ok(ProfilesView::of(config))
    })
    .await
}

#[tauri::command]
pub async fn remove_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    profile_id: String,
) -> Result<ProfilesView> {
    check_profile_id(&profile_id)?;
    let (_, paths) = load_ctx(&app).await?;
    let view = update_config(&app, &state, |config| {
        if config.profiles.len() <= 1 {
            return fail(tr(
                "Має залишитися хоча б один профіль",
                "At least one profile must remain",
            ));
        }
        config.profiles.retain(|p| p.id != profile_id);
        if !config
            .profiles
            .iter()
            .any(|p| p.id == config.active_profile)
        {
            config.active_profile = config
                .profiles
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        Ok(ProfilesView::of(config))
    })
    .await?;
    let _ = tokio::fs::remove_file(paths.skin_file(&profile_id)).await;
    Ok(view)
}

#[tauri::command]
pub async fn set_active_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    profile_id: String,
) -> Result<ProfilesView> {
    update_config(&app, &state, |config| {
        if !config.profiles.iter().any(|p| p.id == profile_id) {
            return fail(tr("Профіль не знайдено", "Profile not found"));
        }
        config.active_profile = profile_id;
        Ok(ProfilesView::of(config))
    })
    .await
}

pub(crate) fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() < 24 || bytes[..8] != SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

#[tauri::command]
pub async fn save_skin(
    app: AppHandle,
    state: State<'_, AppState>,
    profile_id: String,
    bytes: Vec<u8>,
) -> Result<ProfilesView> {
    store_skin(&app, &state, profile_id, bytes).await
}

/// «Завантажити скін»: нативний діалог (`IFileOpenDialog`, фоновий STA-потік) і збереження
/// одразу в Rust — без передачі мегабайтного масиву байтів через IPC як JSON.
/// `Ok(None)` — гравець закрив діалог.
#[tauri::command]
pub async fn pick_skin(
    app: AppHandle,
    state: State<'_, AppState>,
    window: WebviewWindow,
    profile_id: String,
) -> Result<Option<ProfilesView>> {
    let picked = system::pick_file(
        window_handle(&window),
        tr("Обери скін Minecraft (.png)", "Choose a Minecraft skin (.png)"),
        FileFilter {
            label: tr("Скін Minecraft", "Minecraft skin").to_string(),
            extensions: &["png"],
        },
    )
    .await?;
    let Some(path) = picked else {
        return Ok(None);
    };
    let path = PathBuf::from(path);
    let size = tokio::fs::metadata(&path).await?.len();
    if size > MAX_SKIN_BYTES as u64 {
        return fail(tr("Файл скіна завеликий", "The skin file is too large"));
    }
    let bytes = tokio::fs::read(&path).await?;
    store_skin(&app, &state, profile_id, bytes).await.map(Some)
}

async fn store_skin(app: &AppHandle, state: &AppState, profile_id: String, bytes: Vec<u8>) -> Result<ProfilesView> {
    let (_, paths) = load_ctx(app).await?;
    if bytes.len() > MAX_SKIN_BYTES {
        return fail(tr("Файл скіна завеликий", "The skin file is too large"));
    }
    if !crate::skins::is_skin_png(&bytes) {
        return fail(tr(
            "Це не схоже на скін Minecraft: потрібен .png розміром 64×64 (або 64×32)",
            "This doesn't look like a Minecraft skin: a 64×64 (or 64×32) .png is required",
        ));
    }
    let exists = config::load(&paths.root)
        .await
        .profiles
        .iter()
        .any(|p| p.id == profile_id);
    if !exists {
        return fail(tr("Профіль не знайдено", "Profile not found"));
    }
    tokio::fs::create_dir_all(paths.skins()).await?;
    tokio::fs::write(paths.skin_file(&profile_id), &bytes).await?;
    update_config(app, state, |config| {
        if let Some(profile) = config.profiles.iter_mut().find(|p| p.id == profile_id) {
            profile.has_skin = true;
        }
        Ok(ProfilesView::of(config))
    })
    .await
}

#[tauri::command]
pub async fn clear_skin(
    app: AppHandle,
    state: State<'_, AppState>,
    profile_id: String,
) -> Result<ProfilesView> {
    check_profile_id(&profile_id)?;
    let (_, paths) = load_ctx(&app).await?;
    let _ = tokio::fs::remove_file(paths.skin_file(&profile_id)).await;
    update_config(&app, &state, |config| {
        if let Some(profile) = config.profiles.iter_mut().find(|p| p.id == profile_id) {
            profile.has_skin = false;
        }
        Ok(ProfilesView::of(config))
    })
    .await
}

#[tauri::command]
pub async fn get_skin(app: AppHandle, profile_id: String) -> Result<Option<Vec<u8>>> {
    check_profile_id(&profile_id)?;
    let (_, paths) = load_ctx(&app).await?;
    Ok(crate::skins::profile_skin(&paths, &profile_id).await)
}

// ───────────────────────────── збірки ─────────────────────────────

/// Що вдалося дізнатися про збірку проєкту: запис індексу та свіжий manifest.json
/// (через дзеркала). `None` у полях — джерела недоступні, працюємо з локальним кешем.
struct Resolved {
    entry: Option<InstanceEntry>,
    fresh: Option<Manifest>,
}

async fn fetch_manifest_for(
    app: &AppHandle,
    state: &AppState,
    paths: &Paths,
    binding: &ProjectBinding,
    instance_id: &str,
) -> Result<Resolved> {
    step(app, "manifest");
    status(
        app,
        tr("Отримання списку збірок проєкту…", "Loading the project's modpacks…"),
    );
    let (index, index_offline) = match project::load_index(&state.client, paths, binding).await {
        Ok((index, origin)) => (Some(index), origin != project::IndexOrigin::Fresh),
        Err(_) => (None, true),
    };
    if index_offline {
        status(
            app,
            tr(
                "Список збірок — із локального кешу; перевіряю manifest.json напряму через дзеркала…",
                "Modpack list is from the local cache; checking manifest.json directly via mirrors…",
            ),
        );
    }
    let Some(entry) = index
        .as_ref()
        .and_then(|index| project::find(index, instance_id))
        .cloned()
    else {
        if index_offline {
            return Ok(Resolved {
                entry: None,
                fresh: None,
            });
        }
        return fail(tr(
            "Збірку не знайдено в проєкті",
            "Modpack not found in the project",
        ));
    };
    status(
        app,
        tr(
            "Перевірка оновлень збірки…",
            "Checking for modpack updates…",
        ),
    );
    let fetched = if entry.manifest.is_empty() {
        None
    } else {
        manifest::fetch(&state.client, &entry.manifest).await.ok()
    };
    match fetched {
        Some(fresh) => {
            status(
                app,
                &t!(
                    "Маніфест отримано: версія {}, файлів {}",
                    "Manifest received: version {}, {} files",
                    if fresh.version.is_empty() { "—" } else { fresh.version.as_str() },
                    fresh.files.len()
                ),
            );
            let _ = manifest::save_cache(
                &project::remote_manifest_cache(paths, binding, &entry.id),
                &fresh,
            )
            .await;
            Ok(Resolved {
                entry: Some(entry),
                fresh: Some(fresh),
            })
        }
        None => {
            status(
                app,
                tr(
                    "manifest.json збірки недоступний на всіх дзеркалах",
                    "The modpack's manifest.json is unreachable on all mirrors",
                ),
            );
            Ok(Resolved {
                entry: Some(entry),
                fresh: None,
            })
        }
    }
}

#[tauri::command]
pub async fn play(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    server: Option<String>,
    extras: Option<String>,
) -> Result<PlayOutcome> {
    check_id(&instance_id)?;
    // «Зайти на сервер» з менеджера серверів: адреса перевіряється до будь-яких дій.
    let server = match server.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(address) => Some(crate::servers::parse_address(address).ctx(tr(
            "Некоректна адреса сервера",
            "Invalid server address",
        ))?),
        None => None,
    };
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    if state.running_game().is_some() {
        return fail(tr(
            "Гра вже запущена. Закрий її, щоб запустити знову.",
            "The game is already running. Close it to start again.",
        ));
    }
    let (config, paths) = load_ctx(&app).await?;
    let profile = config.active_profile().cloned().ctx(tr(
        "Спершу додай ігровий нік у вкладці «Акаунт»",
        "Add a game nickname in the Account tab first",
    ))?;
    validate_nickname(&profile.nickname)?;
    paths.ensure_shared_dirs().await?;
    phase(&app, "checking");

    if let Some(spec) = custom::load(&paths, &instance_id).await {
        let mut st = instance::load_state(&paths, &instance_id).await;
        let first_install = !st.installed;
        st.name = spec.name.clone();
        st.project.clear();
        instance::ensure_dirs(&paths, &instance_id).await?;
        instance::save_state(&paths, &instance_id, &st).await?;
        let manifest = spec.to_manifest();
        manifest::save_cache(&instance::manifest_cache(&paths, &instance_id), &manifest).await?;
        // Дочекатися встановлення контенту, що вже йде, — гра не стартує з напівзавантаженим модом.
        drop(state.mods_lock.lock().await);
        if first_install && !config.auto_launch_after_install {
            // «Встановити»: лише Minecraft, завантажувач і бібліотеки — без запуску гри.
            let game_dir = paths.instance_dir(&instance_id);
            launch::prepare(&app, &state.client, &paths, &manifest, &game_dir, false).await?;
            let mut st = instance::load_state(&paths, &instance_id).await;
            st.installed = true;
            instance::save_state(&paths, &instance_id, &st).await?;
            status(&app, tr("Збірку встановлено — натисни «Грати»", "Modpack installed — press \"Play\""));
            return Ok(PlayOutcome {
                offline: false,
                first_install,
                launched: false,
                updated: true,
                debug: None,
                extras: None,
            });
        }
        let session = PlaySession::for_custom(&instance_id, &spec, &profile.nickname);
        start_game(&app, &state, &paths, &config, &profile, &instance_id, &manifest, session, server.clone()).await?;
        // Спільна збірка: якщо вміст змінився з моменту публікації — друзі отримають свіжу копію.
        if spec.is_shared() {
            share::republish_in_background(app.clone(), instance_id.clone());
        }
        let mut st = instance::load_state(&paths, &instance_id).await;
        if !st.installed {
            st.installed = true;
            instance::save_state(&paths, &instance_id, &st).await?;
        }
        return Ok(PlayOutcome {
            offline: false,
            first_install,
            launched: true,
            updated: first_install,
            debug: None,
            extras: None,
        });
    }

    let binding = require_project(&config)?;
    // Збірку, сховану адміном проєкту для цього гравця, не встановлюємо й не запускаємо.
    launch::ensure_project_access(access::cached(&paths, &config, &binding).await.as_ref(), &instance_id)?;
    // Збірки проєкту мають бути завжди актуальними: офлайн їх не запускаємо й не встановлюємо.
    network::ensure_online(&app).await?;
    let mut st = instance::load_state(&paths, &instance_id).await;
    let first_install = !st.installed;
    let resolved = fetch_manifest_for(&app, &state, &paths, &binding, &instance_id).await?;

    if let Some(entry) = &resolved.entry {
        st.name = entry.name.clone();
    }
    st.project = binding.code.clone();
    instance::ensure_dirs(&paths, &instance_id).await?;
    instance::save_state(&paths, &instance_id, &st).await?;

    let installed_copy = instance::manifest_cache(&paths, &instance_id);
    // Без свіжого manifest.json збірку проєкту не запускаємо: локальний кеш міг застаріти.
    let Some(manifest) = resolved.fresh else {
        if state.network.online() == Some(false) {
            return fail(network::offline_project_text());
        }
        return fail(tr(
            "Джерела проєкту зараз недоступні (усі дзеркала). Збірка проєкту запускається лише з актуальними файлами — спробуй трохи пізніше.",
            "The project's sources are unreachable right now (all mirrors). A project modpack only starts with up-to-date files — try again a bit later.",
        ));
    };
    // «Встановити» / «Оновити»: нова інсталяція або інша версія manifest.json.
    let updated = install_or_update(first_install, &st.pack_version, &manifest.version);

    // Сторонні моди / ресурс-паки: до будь-яких завантажень і старту JVM. Мовчки файли гравця
    // не прибираємо — спершу питаємо, якщо він ще не дозволив їх для цієї збірки.
    // `owned` — що лаунчер записав сам до синхронізації (відрізняє залишки старої версії збірки).
    let owned = st.files.clone();
    let scan = {
        let (root, scan_manifest, scan_owned) = (paths.instance_dir(&instance_id), manifest.clone(), owned.clone());
        tokio::task::spawn_blocking(move || pack_debugger::scan_extras(&root, &scan_manifest, &scan_owned)).await?
    };
    let choice = ExtrasChoice::parse(extras.as_deref());
    let policy = match pack_debugger::gate(st.allow_extra_mods, choice, &scan) {
        Gate::Ask => {
            status(
                &app,
                tr(
                    "У збірці є сторонні моди або ресурс-паки — чекаю рішення гравця",
                    "The modpack has extra mods or resource packs — waiting for your decision",
                ),
            );
            return Ok(PlayOutcome {
                offline: false,
                first_install,
                launched: false,
                updated: false,
                debug: None,
                extras: Some(scan),
            });
        }
        Gate::Proceed(policy) => policy,
    };
    if choice == Some(ExtrasChoice::Allow) && !st.allow_extra_mods {
        // «Я знаю, що роблю»: запам'ятовуємо для цієї збірки — більше не питаємо.
        st.allow_extra_mods = true;
        instance::save_state(&paths, &instance_id, &st).await?;
    }
    let keep = policy == ExtrasPolicy::Keep;

    sync::sync_instance(&app, &state.client, &paths, &instance_id, &manifest, false, false, keep).await?;
    manifest::save_cache(&installed_copy, &manifest).await?;
    let offline = false;

    // Pre-launch дебагер: звіряє mods/ і resourcepacks/ з manifest.json проєкту (лише для збірок проєкту).
    let options = RunOptions { offline, policy, owned: &owned };
    let debug = pack_debugger::run(&app, &state.client, &paths, &instance_id, &manifest, options).await?;

    if updated && !config.auto_launch_after_install {
        // Лише завантажити й перевірити: Minecraft, завантажувач і Java теж готуємо заздалегідь,
        // щоб наступне «Грати» стартувало одразу.
        let game_dir = paths.instance_dir(&instance_id);
        launch::prepare(&app, &state.client, &paths, &manifest, &game_dir, false).await?;
        status(&app, tr("Збірка готова — натисни «Грати»", "Modpack is ready — press \"Play\""));
        return Ok(PlayOutcome {
            offline,
            first_install,
            launched: false,
            updated,
            debug: Some(debug),
            extras: None,
        });
    }

    let pack_name = resolved.entry.as_ref().map(|e| e.name.clone()).unwrap_or_else(|| st.name.clone());
    let session = PlaySession::for_project(&instance_id, &pack_name, &binding.code, &binding.name, &profile.nickname);
    start_game(&app, &state, &paths, &config, &profile, &instance_id, &manifest, session, server.clone()).await?;
    Ok(PlayOutcome {
        offline,
        first_install,
        launched: true,
        updated,
        debug: Some(debug),
        extras: None,
    })
}

/// Натискання було «Встановити» чи «Оновити» (а не «Грати»): збірки ще немає або версія
/// manifest.json відрізняється від встановленої.
fn install_or_update(first_install: bool, installed: &str, remote: &str) -> bool {
    first_install || (!remote.trim().is_empty() && installed.trim() != remote.trim())
}

/// Спільний хвіст запуску: пресет/мова, скін, підготовка версії й старт JVM.
async fn start_game(
    app: &AppHandle,
    state: &AppState,
    paths: &Paths,
    config: &Config,
    profile: &Profile,
    instance_id: &str,
    manifest: &Manifest,
    session: PlaySession,
    server: Option<(String, u16)>,
) -> Result<()> {
    let game_dir = paths.instance_dir(instance_id);
    // Пресет графіки (власний пресет збірки або стандартний) і мову гри пишемо, коли options.txt
    // ще не існує, а пресет — ще й тоді, коли його змінили під час гри. Далі гравець сам керує
    // налаштуваннями в грі, лаунчер їх не перезаписує.
    instance::prepare_options(paths, instance_id, &config.graphics_preset, &config.game_lang).await?;

    // Скіни: оптимізований конфіг CustomSkinLoader і власний скін у LocalSkin — до старту JVM;
    // скіни друзів, які зараз у грі, підтягуються паралельно з підготовкою версії (не блокують).
    // Horizon — нативний клієнт без CustomSkinLoader.
    let native = horizon::is_horizon(&manifest.loader.kind);
    if !native {
        crate::skins::prepare(paths, &game_dir, profile, config.skin_optimization).await;
    }
    if !native && crate::skins::has_skin_mod(&game_dir) {
        crate::skins::spawn_prewarm(app, game_dir.clone(), profile.nickname.clone());
    }

    let ram = clamp_ram(config.ram_mb);
    // Відомості про відеокарти (раз за сеанс) збираються паралельно з підготовкою версії.
    let (prepared, specs) = tokio::join!(
        launch::prepare(app, &state.client, paths, manifest, &game_dir, false),
        hardware::specs()
    );
    let mut prepared = prepared?;
    if let Prepared::Native(game) = &mut prepared {
        game.resources = horizon::find_resources(app, game).await?;
    }
    // Гравець ще не обирав відеокарту сам — стандартна дискретна, а на ПК без неї «Авто».
    let mut global_gpu = config.gpu_preference.clone();
    if !config.gpu_user_set && hardware::default_preference(&specs.gpus) != global_gpu {
        global_gpu = hardware::default_preference(&specs.gpus).to_string();
        let gpus = specs.gpus.clone();
        let _ = update_config(app, state, move |config| Ok(config.reconcile_gpu(&gpus))).await;
    }
    // Власна збірка може мати свою відеокарту; інакше — загальний вибір лаунчера. Обраної
    // відеокарти фізично немає — «Авто» (інакше `GpuPreference=2;` указує в нікуди).
    let chosen = custom::load(paths, instance_id)
        .await
        .map(|spec| spec.gpu_preference)
        .filter(|gpu| hardware::GPU_PREFERENCES.contains(&gpu.as_str()))
        .unwrap_or(global_gpu);
    let gpu_preference = hardware::effective_preference(&chosen, &specs.gpus).to_string();
    // LAN без ліцензії: агент для будь-якої Java-збірки (власної чи проєкту); Horizon — не JVM.
    let lan_agent = match &prepared {
        Prepared::Java(_) if config.allow_offline_lan => crate::lan_agent::ensure(paths).await,
        _ => None,
    };
    launch::spawn(
        app,
        paths,
        state.game.clone(),
        state.processes.clone(),
        &prepared,
        &LaunchRequest {
            instance_id,
            nickname: &profile.nickname,
            ram_mb: ram,
            gpu_preference: &gpu_preference,
            recommended_ram_mb: manifest.recommended_ram_mb,
            presence: Some(session),
            server,
            lan_agent,
        },
    )
}

/// «Закрити гру» (кнопка-бар'єр поруч із «Гра запущена»): примусово завершує дерево процесів
/// запущеної збірки й чекає, доки лаунчер звільнить стан гри. Інтерфейс, як і при звичайному
/// виході з гри, отримує подію `game-state` зі станом `exited` (без ознаки вильоту).
#[tauri::command]
pub async fn stop_instance(state: State<'_, AppState>, instance_id: String) -> Result<()> {
    check_id(&instance_id)?;
    let is_running = |state: &AppState| state.running_game().as_deref() == Some(instance_id.as_str());
    if !is_running(&state) {
        return Ok(());
    }
    // Запис прибираємо до taskkill: так фонове очікування процесу в launch::spawn знає,
    // що гру закрив гравець, і не показує вікно вильоту.
    let pid = state
        .processes
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&instance_id));
    let killed = match pid {
        Some(pid) => launch::kill_tree(pid).await,
        None => Ok(()),
    };
    for _ in 0..50 {
        if !is_running(&state) {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    // Гра досі працює — повертаємо PID, щоб можна було спробувати ще раз.
    if let Some(pid) = pid {
        if let Ok(mut map) = state.processes.lock() {
            map.entry(instance_id.clone()).or_insert(pid);
        }
    }
    killed?;
    fail(tr(
        "Гра не відповідає — спробуй закрити її ще раз",
        "The game is not responding — try closing it again",
    ))
}

/// "Ремонт" / «Відновити стандартну збірку»: повна перевірка SHA-256, докачування пошкодженого,
/// перенесення сторонніх модів і ресурс-паків у карантин і скидання `allow_extra_mods` —
/// збірка проєкту знову еталонна (бейдж «Модифікована» зникає).
/// Налаштування гравця, світи, скріншоти й мітки карт не чіпаються.
#[tauri::command]
pub async fn repair_instance(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<SyncReport> {
    check_id(&instance_id)?;
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    if state.running_game().is_some() {
        return Err(running_error());
    }
    let (config, paths) = load_ctx(&app).await?;
    phase(&app, "checking");
    if let Some(spec) = custom::load(&paths, &instance_id).await {
        // У власній збірці лаунчер не керує модами — перевіряємо лише гру й завантажувач.
        let manifest = spec.to_manifest();
        let game_dir = paths.instance_dir(&instance_id);
        launch::prepare(&app, &state.client, &paths, &manifest, &game_dir, true).await?;
        status(&app, tr("Перевірку завершено", "Check complete"));
        return Ok(SyncReport::default());
    }
    let binding = require_project(&config)?;
    let resolved = fetch_manifest_for(&app, &state, &paths, &binding, &instance_id).await?;
    let manifest = resolved.fresh.ctx(tr(
        "Для перевірки файлів потрібен інтернет: усі джерела й дзеркала недоступні",
        "Checking files requires internet: all sources and mirrors are unreachable",
    ))?;
    let owned = instance::load_state(&paths, &instance_id).await.files;
    let mut report =
        sync::sync_instance(&app, &state.client, &paths, &instance_id, &manifest, true, false, false)
            .await?;
    manifest::save_cache(&instance::manifest_cache(&paths, &instance_id), &manifest).await?;
    // Сторонні моди й ресурс-паки — у карантин (`.launcher/removed-mods/`, їх можна повернути).
    let options = RunOptions { offline: false, policy: ExtrasPolicy::Remove, owned: &owned };
    let debug = pack_debugger::run(&app, &state.client, &paths, &instance_id, &manifest, options).await?;
    report.removed = debug.removed.len();
    report.downloaded += debug.downloaded.len() + debug.replaced.len();
    let mut st = instance::load_state(&paths, &instance_id).await;
    if st.allow_extra_mods {
        st.allow_extra_mods = false;
        instance::save_state(&paths, &instance_id, &st).await?;
    }
    let game_dir = paths.instance_dir(&instance_id);
    launch::prepare(&app, &state.client, &paths, &manifest, &game_dir, true).await?;
    status(&app, tr("Перевірку завершено", "Check complete"));
    Ok(report)
}

/// «Перевірити збірку (Дебагер)»: повний звіт про mods/ встановленої збірки проєкту
/// з автоматичним виправленням (докачування — через дзеркала).
#[tauri::command]
pub async fn debug_instance(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<DebugReport> {
    check_id(&instance_id)?;
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    if state.running_game().as_deref() == Some(instance_id.as_str()) {
        return Err(running_error());
    }
    let (_, paths) = load_ctx(&app).await?;
    if custom::load(&paths, &instance_id).await.is_some() {
        return fail(tr(
            "Дебагер перевіряє лише збірки проєкту — власні збірки він не чіпає",
            "The debugger only checks project modpacks — it never touches custom ones",
        ));
    }
    let st = instance::load_state(&paths, &instance_id).await;
    let manifest = if st.installed {
        manifest::load_cached(&instance::manifest_cache(&paths, &instance_id)).await
    } else {
        None
    };
    let manifest = manifest.ctx(tr(
        "Збірку ще не встановлено — дебагеру нема з чим звіряти",
        "The modpack isn't installed yet — there's nothing to check against",
    ))?;
    phase(&app, "checking");
    // Дозволена модифікація («Я знаю, що роблю») — дебагер лише звіряє, власне гравця не чіпає.
    let policy = if st.allow_extra_mods { ExtrasPolicy::Keep } else { ExtrasPolicy::Remove };
    let options = RunOptions { offline: false, policy, owned: &st.files };
    pack_debugger::run(&app, &state.client, &paths, &instance_id, &manifest, options).await
}

/// Сторонні файли збірки проєкту — для бейджа «Модифікована» й підтвердження «Відновити стандартну збірку».
#[derive(Serialize, Default)]
pub struct ExtrasInfo {
    /// Гравець дозволив власні моди / ресурс-паки («Я знаю, що роблю»).
    pub allowed: bool,
    /// Що прибере відновлення: моди (`mods/…`) і ресурс-паки (`resourcepacks/…`).
    pub extra_mods: Vec<String>,
    pub extra_resourcepacks: Vec<String>,
}

#[tauri::command]
pub async fn instance_extras(app: AppHandle, instance_id: String) -> Result<ExtrasInfo> {
    check_id(&instance_id)?;
    let (_, paths) = load_ctx(&app).await?;
    // Автономні власні збірки не мають маніфесту проєкту — нічого не звіряємо.
    if custom::load(&paths, &instance_id).await.is_some() {
        return Ok(ExtrasInfo::default());
    }
    let st = instance::load_state(&paths, &instance_id).await;
    let (extra_mods, extra_resourcepacks) = scan_extras(&paths, &instance_id, &st).await.everything();
    Ok(ExtrasInfo {
        allowed: st.allow_extra_mods,
        extra_mods,
        extra_resourcepacks,
    })
}

#[tauri::command]
pub async fn pick_zip(window: WebviewWindow) -> Result<Option<String>> {
    system::pick_file(
        window_handle(&window),
        tr("Обери архів збірки (.zip або .mrpack)", "Choose the modpack archive (.zip or .mrpack)"),
        FileFilter {
            label: tr("Архів збірки", "Modpack archive").to_string(),
            extensions: &["zip", "mrpack"],
        },
    )
    .await
}

/// Імпорт збірки з .zip: у вибрану збірку (`instance_id`) або як нову власну збірку
/// (`instance_id` порожній). `base_path` — папка кореня збірки всередині архіву
/// (порожньо — знайти автоматично за manifest.json / mods/).
#[tauri::command]
pub async fn import_local_pack(
    app: AppHandle,
    state: State<'_, AppState>,
    zip_path: String,
    instance_id: Option<String>,
    base_path: Option<String>,
) -> Result<ImportReport> {
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    let (config, paths) = load_ctx(&app).await?;
    paths.ensure_shared_dirs().await?;

    let zip = PathBuf::from(zip_path.trim());
    // .mrpack (Modrinth App, Prism, легкий пакет друга з Terrapolis) — завжди нова збірка.
    let is_mrpack = zip.extension().is_some_and(|e| e.eq_ignore_ascii_case("mrpack"));
    if is_mrpack && zip.is_absolute() && zip.is_file() {
        if instance_id.as_deref().is_some_and(|id| !id.trim().is_empty()) {
            return fail(tr(
                ".mrpack встановлюється лише як нова збірка",
                "A .mrpack can only be installed as a new modpack",
            ));
        }
        let installed = modpack::install_local_mrpack(&app, &state.client, &paths, &zip).await?;
        let chosen = installed.instance_id.clone();
        update_config(&app, &state, move |config| {
            config.active_instance = chosen;
            Ok(())
        })
        .await?;
        return Ok(ImportReport {
            instance_id: installed.instance_id,
            name: installed.name,
            created: true,
            files: installed.files + installed.overrides,
            skipped: installed.skipped,
            ..ImportReport::default()
        });
    }
    let is_zip = zip
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("zip"))
        .unwrap_or(false);
    if !zip.is_absolute() || !zip.is_file() || !is_zip {
        return fail(tr("Обери .zip архів збірки", "Choose the modpack .zip archive"));
    }

    status(&app, tr("Перевірка архіву…", "Checking the archive…"));
    let (probe, base) = (zip.clone(), base_path.unwrap_or_default());
    let inspected = tokio::task::spawn_blocking(move || import_pack::inspect(&probe, &base)).await??;

    let target = instance_id
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty());
    let mut report = ImportReport::default();
    let (id, project_pack) = match target {
        Some(id) => {
            check_id(&id)?;
            if state.running_game().as_deref() == Some(id.as_str()) {
                return Err(running_error());
            }
            let is_custom = custom::load(&paths, &id).await.is_some();
            if !is_custom && inspected.manifest.is_none() {
                return fail(tr(
                    "В архіві немає manifest.json — без нього збірку проєкту не встановити",
                    "The archive has no manifest.json — a project modpack can't be installed without it",
                ));
            }
            if !is_custom {
                require_project(&config)?;
                // Нова збірка проєкту з архіву — теж лише онлайн (вона має бути актуальною).
                network::ensure_online(&app).await?;
            }
            (id, !is_custom)
        }
        None => {
            let manifest = inspected.manifest.as_ref().ctx(tr(
                "Щоб створити нову збірку з архіву, у ньому має бути manifest.json",
                "To create a new modpack from an archive, it must contain manifest.json",
            ))?;
            let kind = LoaderKind::parse(&manifest.loader.kind)?;
            let fallback = zip
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Imported".to_string());
            let spec = CustomSpec {
                name: if manifest.name.trim().is_empty() {
                    fallback
                } else {
                    manifest.name.trim().to_string()
                },
                minecraft_version: manifest.minecraft_version.clone(),
                loader: kind.id().to_string(),
                loader_version: manifest.loader.version.clone(),
                created: 0,
                origin: String::new(),
                ..CustomSpec::default()
            };
            report.created = true;
            (custom::create(&paths, spec).await?, false)
        }
    };
    instance::ensure_dirs(&paths, &id).await?;

    status(
        &app,
        tr(
            "Розпаковування mods/, config/, resourcepacks/, shaderpacks/…",
            "Extracting mods/, config/, resourcepacks/, shaderpacks/…",
        ),
    );
    let created = report.created;
    let (source, prefix, dir) = (zip.clone(), inspected.prefix.clone(), paths.instance_dir(&id));
    let extracted = tokio::task::spawn_blocking(move || {
        let mut report = report;
        let written = import_pack::extract(&source, &prefix, &dir, &mut report)?;
        Ok::<_, AppError>((written, report))
    })
    .await?;
    let (written, mut report) = match extracted {
        Ok(done) => done,
        Err(error) => {
            // Нова збірка з битого архіву не повинна лишатися порожньою в списку.
            if created {
                let _ = instance::delete(&paths, &id).await;
            }
            return Err(error);
        }
    };
    report.instance_id = id.clone();

    let mut st = instance::load_state(&paths, &id).await;
    if let Some(manifest) = &inspected.manifest {
        let expected: std::collections::HashMap<&str, &str> = manifest
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.sha256.as_str()))
            .collect();
        for (path, sha) in &written {
            match expected.get(path.as_str()) {
                Some(want) if want.eq_ignore_ascii_case(sha) => {
                    report.verified += 1;
                    st.files.insert(path.clone(), sha.clone());
                }
                Some(_) => report.mismatched.push(path.clone()),
                None => {}
            }
        }
        manifest::save_cache(&instance::manifest_cache(&paths, &id), manifest).await?;
        report.pack_version = manifest.version.clone();
        st.pack_version = manifest.version.clone();
    }
    st.installed = true;
    st.kept_personal = false;
    if project_pack {
        let binding = require_project(&config)?;
        let cached_name = project::load_cache(&paths, &binding)
            .await
            .and_then(|index| project::find(&index, &id).map(|entry| entry.name.clone()));
        st.project = binding.code.clone();
        st.name = cached_name
            .or_else(|| inspected.manifest.as_ref().map(|m| m.name.trim().to_string()))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| id.clone());
    } else {
        st.project.clear();
        if let Some(spec) = custom::load(&paths, &id).await {
            st.name = spec.name;
        }
    }
    instance::save_state(&paths, &id, &st).await?;
    report.name = st.name.clone();

    if report.created {
        let chosen = id.clone();
        update_config(&app, &state, move |config| {
            config.active_instance = chosen;
            Ok(())
        })
        .await?;
    }
    status(
        &app,
        &t!(
            "Збірку «{}» імпортовано з архіву: файлів — {}",
            "Modpack \"{}\" imported from the archive: {} files",
            report.name,
            report.files
        ),
    );
    Ok(report)
}

#[tauri::command]
pub async fn open_instance_folder(app: AppHandle, instance_id: String) -> Result<()> {
    check_id(&instance_id)?;
    let (_, paths) = load_ctx(&app).await?;
    system::open_folder(&paths.instance_dir(&instance_id))
}

#[tauri::command]
pub async fn list_installed(app: AppHandle) -> Result<Vec<DiskInstance>> {
    let (_, paths) = load_ctx(&app).await?;
    Ok(instance::list_on_disk(&paths).await)
}

/// Видалення збірки.
///
/// Власна збірка: `forget: false` — «Видалити» (файли з диска, а збірка лишається в списку
/// з описом та іконкою; `keep_personal` зберігає світи й скріншоти); `forget: true` —
/// «Видалити й забути» (усе з диска + зі списку та спільна копія для друзів).
/// Без `forget` — як раніше: `keep_personal` ⇒ лишити в списку, інакше забути.
#[tauri::command]
pub async fn delete_instance(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    keep_personal: Option<bool>,
    forget: Option<bool>,
) -> Result<()> {
    check_id(&instance_id)?;
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    if state.running_game().as_deref() == Some(instance_id.as_str()) {
        return Err(running_error());
    }
    let (config, paths) = load_ctx(&app).await?;
    let keep = keep_personal.unwrap_or(false);
    let spec = custom::load(&paths, &instance_id).await;
    if let Some(spec) = spec {
        let forget = forget.unwrap_or(!keep);
        if forget {
            return forget_custom(&state, &config, &paths, &instance_id, &spec).await;
        }
        let _mods = state.mods_lock.lock().await;
        return delete_custom_files(&paths, &instance_id, &spec, keep).await;
    }
    // Встановлення мода в цю ж збірку, що вже йде, має завершитися до видалення папки.
    let _mods = state.mods_lock.lock().await;
    if keep {
        instance::delete_keeping_personal(&paths, &instance_id).await
    } else {
        instance::delete(&paths, &instance_id).await
    }
}

/// «Видалити» власну збірку: файли зникають з диска, а збірка лишається в списку
/// (custom.json та іконка повертаються на місце), тож її можна встановити знову.
/// Спільна копія для друзів не чіпається.
async fn delete_custom_files(paths: &Paths, id: &str, spec: &CustomSpec, keep_personal: bool) -> Result<()> {
    let icon = tokio::fs::read(custom::icon_file(paths, id)).await.ok();
    if keep_personal {
        instance::delete_keeping_personal(paths, id).await?;
    } else {
        instance::delete(paths, id).await?;
    }
    custom::save(paths, id, spec).await?;
    if let Some(bytes) = icon.filter(|bytes| custom::check_icon(bytes).is_ok()) {
        custom::save_icon(paths, id, Some(&bytes)).await?;
    }
    Ok(())
}

/// «Забути» / «Видалити й забути»: збірка зникає зі списку разом з усією папкою,
/// а її спільна копія — з хмари (без мережі копія лишиться, але друзі її не відкриють
/// після наступної публікації інших збірок). Вибрана збірка переходить на іншу сама.
async fn forget_custom(state: &AppState, config: &Config, paths: &Paths, id: &str, spec: &CustomSpec) -> Result<()> {
    // До mods_lock: публікація бере share_lock → mods_lock, тож тут порядок той самий.
    if !spec.shared_id.is_empty() {
        let _ = share::unpublish(state, config, paths, id).await;
    }
    let _mods = state.mods_lock.lock().await;
    instance::delete(paths, id).await
}

/// «Забути» власну збірку, яку ще не завантажено (гра й завантажувач не встановлювались):
/// вона зникає зі списку. Завантажену треба спершу «Видалити» або «Видалити й забути».
#[tauri::command]
pub async fn forget_instance(app: AppHandle, state: State<'_, AppState>, instance_id: String) -> Result<()> {
    check_id(&instance_id)?;
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    if state.running_game().as_deref() == Some(instance_id.as_str()) {
        return Err(running_error());
    }
    let (config, paths) = load_ctx(&app).await?;
    let spec = custom::load(&paths, &instance_id).await.ctx(tr(
        "«Забути» доступне лише для власних збірок",
        "\"Forget\" is only available for custom modpacks",
    ))?;
    let st = instance::load_state(&paths, &instance_id).await;
    if st.installed && paths.instance_dir(&instance_id).is_dir() {
        return fail(tr(
            "Збірку вже завантажено — скористайся «Видалити» або «Видалити й забути»",
            "This modpack is already downloaded — use \"Delete\" or \"Delete and forget\"",
        ));
    }
    forget_custom(&state, &config, &paths, &instance_id, &spec).await
}

// ───────────────────────────── експорт у .zip ─────────────────────────────

/// Що потрапляє в архів експорту — той самий набір, який приймає імпорт (`import_pack`):
/// manifest.json + mods/, config/, resourcepacks/, shaderpacks/, servers.dat і, за бажанням, saves/.
const EXPORT_DIRS: [&str; 4] = ["mods", "config", "resourcepacks", "shaderpacks"];
const EXPORT_MAX_DEPTH: usize = 16;

#[derive(Serialize)]
pub struct ExportReport {
    pub path: String,
    pub files: usize,
    pub size_bytes: u64,
    pub worlds: bool,
}

/// Назва файлу за замовчуванням: назва збірки без символів, заборонених у Windows.
pub(crate) fn export_file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_matches('.').trim();
    let clean = if clean.is_empty() { "modpack" } else { clean };
    format!("{clean}.zip")
}

fn export_walk(base: &Path, dir: &Path, depth: usize, out: &mut Vec<(String, PathBuf)>) {
    if depth > EXPORT_MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            export_walk(base, &path, depth + 1, out);
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !kind.is_file() || name.ends_with(".part") || name.ends_with(".tmp") {
            continue;
        }
        let Ok(relative) = path.strip_prefix(base) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        // Ті самі правила, що й під час імпорту: лише дозволені папки, без службових файлів світу.
        if manifest::safe_relative(&relative).is_err() || manifest::is_world_junk(&relative) {
            continue;
        }
        out.push((relative, path));
    }
}

/// Пише архів через `<файл>.part` і перейменовує лише після успіху. Повертає кількість файлів.
pub(crate) fn write_export(dir: &Path, target: &Path, manifest_json: &[u8], worlds: bool) -> Result<usize> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for name in EXPORT_DIRS.iter().copied().chain(worlds.then_some("saves")) {
        export_walk(dir, &dir.join(name), 1, &mut files);
    }
    let servers = dir.join("servers.dat");
    if servers.is_file() {
        files.push(("servers.dat".to_string(), servers));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut temp = target.as_os_str().to_os_string();
    temp.push(".part");
    let temp = PathBuf::from(temp);
    let written = (|| -> Result<()> {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&temp)?);
        let deflate = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        // .jar/.zip уже стиснуті — повторне стиснення лише витрачає час.
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("manifest.json", deflate)?;
        zip.write_all(manifest_json)?;
        for (relative, path) in &files {
            let lower = relative.to_ascii_lowercase();
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let options = if lower.ends_with(".jar") || lower.ends_with(".zip") { stored } else { deflate };
            let mut source = std::fs::File::open(path)?;
            zip.start_file(relative.as_str(), options.large_file(size >= u32::MAX as u64))?;
            std::io::copy(&mut source, &mut zip)?;
        }
        zip.finish()?.sync_all()?;
        Ok(())
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    std::fs::rename(&temp, target)?;
    Ok(files.len())
}

/// «Експортувати в .zip»: власна збірка → архів, який можна імпортувати на іншому ПК
/// («Створити збірку → Використати готовий .zip»). Місце вибирає гравець у діалозі Windows.
/// `Ok(None)` — діалог закрито.
#[tauri::command]
pub async fn export_custom_instance(
    app: AppHandle,
    state: State<'_, AppState>,
    window: WebviewWindow,
    instance_id: String,
    include_worlds: Option<bool>,
) -> Result<Option<ExportReport>> {
    check_id(&instance_id)?;
    let (_, paths) = load_ctx(&app).await?;
    let spec = custom::load(&paths, &instance_id).await.ctx(tr(
        "Експортувати в .zip можна лише власні збірки",
        "Only custom modpacks can be exported to .zip",
    ))?;
    // Світи й моди не мають змінюватися просто під час пакування.
    ensure_not_running(&state, &instance_id)?;
    let dir = paths.instance_dir(&instance_id);
    if !dir.is_dir() {
        return fail(tr(
            "Збірку ще не завантажено — експортувати поки нічого",
            "The modpack isn't downloaded yet — there's nothing to export",
        ));
    }
    let picked = system::pick_save_file(
        window_handle(&window),
        tr("Куди зберегти архів збірки", "Where to save the modpack archive"),
        FileFilter {
            label: tr("Архів збірки", "Modpack archive").to_string(),
            extensions: &["zip"],
        },
        &export_file_name(&spec.name),
    )
    .await?;
    let Some(picked) = picked else {
        return Ok(None);
    };

    // Перевірка шляху: абсолютний, з розширенням .zip, у наявній папці й не всередині самої збірки.
    let mut target = PathBuf::from(picked.trim());
    let is_zip = target
        .extension()
        .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("zip"));
    if !is_zip {
        let mut name = target.into_os_string();
        name.push(".zip");
        target = PathBuf::from(name);
    }
    let parent = target.parent().map(Path::to_path_buf).unwrap_or_default();
    if !target.is_absolute() || !parent.is_dir() || target.is_dir() {
        return fail(tr(
            "Обери папку, що існує, і назву файлу .zip",
            "Choose an existing folder and a .zip file name",
        ));
    }
    let inside = match (std::fs::canonicalize(&parent), std::fs::canonicalize(&dir)) {
        (Ok(parent), Ok(dir)) => parent.starts_with(dir),
        _ => false,
    };
    if inside {
        return fail(tr(
            "Не зберігай архів усередині папки самої збірки — обери іншу папку",
            "Don't save the archive inside the modpack's own folder — choose another folder",
        ));
    }

    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    ensure_not_running(&state, &instance_id)?;
    let _mods = state.mods_lock.lock().await;
    let worlds = include_worlds.unwrap_or(false);
    status(&app, &t!("Пакування «{}» у .zip…", "Packing \"{}\" into a .zip…", spec.name));
    let manifest_json = serde_json::to_vec_pretty(&spec.to_manifest())?;
    let files = {
        let (dir, target) = (dir.clone(), target.clone());
        tokio::task::spawn_blocking(move || write_export(&dir, &target, &manifest_json, worlds)).await??
    };
    let size_bytes = tokio::fs::metadata(&target).await?.len();
    status(
        &app,
        &t!("Збірку «{}» експортовано: файлів — {}", "Modpack \"{}\" exported: {} files", spec.name, files),
    );
    Ok(Some(ExportReport {
        path: target.to_string_lossy().to_string(),
        files,
        size_bytes,
        worlds,
    }))
}

// ───────────────────────────── «Про мод» (Modrinth) ─────────────────────────────

/// Детальна інформація про проєкт Modrinth для вікна, що відкривається кліком по картці мода.
#[tauri::command]
pub async fn mod_details(state: State<'_, AppState>, project_id: String) -> Result<modrinth::ProjectDetails> {
    mods::check_api_id(&project_id)?;
    modrinth::project_details(&state.client, &project_id).await
}

/// «Відкрити на Modrinth»: адреса складається з перевірених частин (див. `system::open_modrinth`).
#[tauri::command]
pub async fn open_modrinth(kind: String, slug: String) -> Result<()> {
    system::open_modrinth(&kind, &slug)
}

// ───────────────────────────── власні збірки ─────────────────────────────

#[tauri::command]
pub async fn minecraft_versions(
    state: State<'_, AppState>,
    snapshots: Option<bool>,
    releases: Option<bool>,
    old: Option<bool>,
) -> Result<Vec<McVersion>> {
    let mut kinds = custom::VersionKinds {
        releases: releases.unwrap_or(true),
        snapshots: snapshots.unwrap_or(false),
        old: old.unwrap_or(false),
    };
    // Усі перемикачі вимкнено — порожній список нікому не допоможе: показуємо релізи.
    if !kinds.releases && !kinds.snapshots && !kinds.old {
        kinds.releases = true;
    }
    custom::minecraft_versions(&state.client, kinds).await
}

/// Завантажувач → версії Minecraft, які він підтримує (двостороння фільтрація в конструкторі).
#[tauri::command]
pub async fn loader_game_versions(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<std::collections::BTreeMap<String, Vec<String>>> {
    let (_, paths) = load_ctx(&app).await?;
    let cache = paths.projects_cache().join("loader-games.json");
    Ok(crate::loaders::supported_games(&state.client, &cache).await)
}

#[tauri::command]
pub async fn loader_versions(
    app: AppHandle,
    state: State<'_, AppState>,
    loader: String,
    minecraft_version: String,
) -> Result<Vec<LoaderVersion>> {
    if horizon::is_horizon(&loader) {
        // Список релізів GitHub кешується на диску — без нього діє ліміт анонімного API.
        let (_, paths) = load_ctx(&app).await?;
        return Ok(horizon::loader_versions(&state.client, Some(&paths), &minecraft_version).await);
    }
    custom::loader_versions(&state.client, &loader, &minecraft_version).await
}

async fn require_custom(app: &AppHandle, instance_id: &str) -> Result<(Config, Paths, CustomSpec)> {
    check_id(instance_id)?;
    let (config, paths) = load_ctx(app).await?;
    let spec = custom::load(&paths, instance_id).await.ctx(tr(
        "Контент можна додавати лише у власні збірки: склад збірки проєкту визначає її manifest.json",
        "Content can only be added to custom modpacks: a project modpack is defined by its manifest.json",
    ))?;
    Ok((config, paths, spec))
}

fn content_kind(kind: Option<&str>) -> Result<ContentKind> {
    ContentKind::parse(kind.unwrap_or(""))
}

/// Фільтр каталогу для збірки: моди — версія гри + завантажувач, ресурс-паки й шейдери — версія гри.
fn content_target(spec: &CustomSpec, kind: ContentKind) -> Result<Target> {
    if kind == ContentKind::Modpack {
        return fail("modpacks are not installed into an existing instance");
    }
    Target::content(kind, &spec.minecraft_version, &spec.loader)
}

fn api_for<'a>(state: &'a AppState, source: Option<&str>, key: Option<&'a str>) -> Result<Api<'a>> {
    Ok(Api {
        client: &state.client,
        source: Source::parse(source.unwrap_or(""))?,
        key,
    })
}

pub(crate) fn ensure_not_running(state: &AppState, instance_id: &str) -> Result<()> {
    if state.running_game().as_deref() == Some(instance_id) {
        return Err(running_error());
    }
    Ok(())
}

#[derive(Serialize)]
pub struct ModSources {
    pub modrinth: bool,
    /// Є ключ CurseForge (у налаштуваннях або змінній середовища).
    /// Завжди `false`, поки CurseForge вимкнено прапорцем `ENABLE_CURSEFORGE`.
    pub curseforge: bool,
}

#[tauri::command]
pub async fn mod_sources(app: AppHandle) -> Result<ModSources> {
    let (config, _) = load_ctx(&app).await?;
    Ok(ModSources {
        modrinth: true,
        curseforge: ENABLE_CURSEFORGE && config.curseforge_key().is_some(),
    })
}

#[tauri::command]
pub async fn mod_categories(
    app: AppHandle,
    state: State<'_, AppState>,
    source: Option<String>,
    kind: Option<String>,
) -> Result<Vec<mods::Category>> {
    let (config, _) = load_ctx(&app).await?;
    let key = config.curseforge_key();
    let api = api_for(&state, source.as_deref(), key.as_deref())?;
    mods::categories(&api, content_kind(kind.as_deref())?).await
}

#[tauri::command]
pub async fn search_mods(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    source: Option<String>,
    query: String,
    category: Option<String>,
    offset: Option<u32>,
    kind: Option<String>,
) -> Result<mods::SearchPage> {
    let (config, _, spec) = require_custom(&app, &instance_id).await?;
    let target = content_target(&spec, content_kind(kind.as_deref())?)?;
    let key = config.curseforge_key();
    let api = api_for(&state, source.as_deref(), key.as_deref())?;
    let query: String = query.chars().take(200).collect();
    mods::search(&api, &target, &query, category.as_deref(), offset.unwrap_or(0)).await
}

/// Версії файлу (мода, ресурс-пака, шейдера), сумісні з версією Minecraft і завантажувачем збірки.
#[tauri::command]
pub async fn mod_versions(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    source: Option<String>,
    project_id: String,
    kind: Option<String>,
) -> Result<Vec<mods::ModVersion>> {
    mods::check_api_id(&project_id)?;
    let (config, _, spec) = require_custom(&app, &instance_id).await?;
    let target = content_target(&spec, content_kind(kind.as_deref())?)?;
    let key = config.curseforge_key();
    let api = api_for(&state, source.as_deref(), key.as_deref())?;
    mods::versions(&api, &target, &project_id).await
}

/// Власна збірка — вміст з записами лаунчера; збірка проєкту — склад з manifest.json (лише перегляд модів).
#[tauri::command]
pub async fn list_mods(app: AppHandle, instance_id: String, kind: Option<String>) -> Result<Vec<mods::ModEntry>> {
    check_id(&instance_id)?;
    let kind = content_kind(kind.as_deref())?;
    if kind == ContentKind::Modpack {
        return Ok(Vec::new());
    }
    let (_, paths) = load_ctx(&app).await?;
    if custom::load(&paths, &instance_id).await.is_some() || kind != ContentKind::Mod {
        return Ok(mods::list(&paths, &instance_id, kind).await);
    }
    let manifest = manifest::load_cached(&instance::manifest_cache(&paths, &instance_id)).await;
    Ok(mods::list_managed(&paths, &instance_id, manifest.as_ref()).await)
}

#[tauri::command]
pub async fn install_mod(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    source: Option<String>,
    project_id: String,
    version_id: Option<String>,
    kind: Option<String>,
) -> Result<mods::InstallReport> {
    let (config, paths, spec) = require_custom(&app, &instance_id).await?;
    ensure_not_running(&state, &instance_id)?;
    mods::check_api_id(&project_id)?;
    let version_id = version_id.filter(|v| !v.is_empty());
    if let Some(version) = &version_id {
        mods::check_api_id(version)?;
    }
    let target = content_target(&spec, content_kind(kind.as_deref())?)?;
    let key = config.curseforge_key();
    let api = api_for(&state, source.as_deref(), key.as_deref())?;
    let _lock = state.mods_lock.lock().await;
    // Поки чекали на блокування, гру могли запустити.
    ensure_not_running(&state, &instance_id)?;
    mods::install(&api, &paths, &instance_id, &target, &project_id, version_id).await
}

#[tauri::command]
pub async fn set_mod_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    filename: String,
    enabled: bool,
    kind: Option<String>,
) -> Result<()> {
    let kind = content_kind(kind.as_deref())?;
    let (_, paths, _) = require_custom(&app, &instance_id).await?;
    ensure_not_running(&state, &instance_id)?;
    let _lock = state.mods_lock.lock().await;
    mods::set_enabled(&paths, &instance_id, kind, &filename, enabled).await
}

#[tauri::command]
pub async fn remove_mod(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    filename: String,
    kind: Option<String>,
) -> Result<()> {
    let kind = content_kind(kind.as_deref())?;
    let (_, paths, _) = require_custom(&app, &instance_id).await?;
    ensure_not_running(&state, &instance_id)?;
    let _lock = state.mods_lock.lock().await;
    mods::remove(&paths, &instance_id, kind, &filename).await
}

#[tauri::command]
pub async fn open_mods_folder(app: AppHandle, instance_id: String, kind: Option<String>) -> Result<()> {
    check_id(&instance_id)?;
    let kind = content_kind(kind.as_deref())?;
    let (_, paths) = load_ctx(&app).await?;
    let dir = paths.instance_dir(&instance_id).join(kind.folder());
    system::open_folder(&dir)
}

#[derive(Serialize)]
pub struct ContentStatus {
    /// У збірці є увімкнений Iris або Oculus (потрібен для шейдерпаків).
    pub shader_mod: bool,
    pub loader: String,
    pub minecraft_version: String,
}

#[tauri::command]
pub async fn content_status(app: AppHandle, instance_id: String) -> Result<ContentStatus> {
    let (_, paths, spec) = require_custom(&app, &instance_id).await?;
    Ok(ContentStatus {
        shader_mod: mods::has_shader_mod(&paths, &instance_id).await,
        loader: spec.loader,
        minecraft_version: spec.minecraft_version,
    })
}

/// «Встановити Iris / Oculus» з підказки у вкладці шейдерів (Modrinth, з залежностями).
#[tauri::command]
pub async fn install_shader_mod(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<mods::InstallReport> {
    let (_, paths, spec) = require_custom(&app, &instance_id).await?;
    ensure_not_running(&state, &instance_id)?;
    let candidates: &[&str] = match spec.loader.as_str() {
        "fabric" | "quilt" => &["iris"],
        "neoforge" => &["iris", "oculus"],
        "forge" => &["oculus"],
        horizon::LOADER => {
            return fail(tr(
                "Iris та Oculus — моди для Java Edition. Horizon (Rust) читає шейдерпаки сам, без додаткових модів.",
                "Iris and Oculus are Java Edition mods. Horizon (Rust) reads shader packs on its own, without extra mods.",
            ))
        }
        _ => {
            return fail(tr(
                "Шейдерам потрібен мод Iris або Oculus, а у ванільній збірці моди не працюють. Створи збірку на Fabric, Forge, NeoForge або Quilt.",
                "Shaders need the Iris or Oculus mod, and vanilla modpacks can't run mods. Create a Fabric, Forge, NeoForge or Quilt modpack.",
            ))
        }
    };
    let target = Target::new(&spec.minecraft_version, &spec.loader)?;
    let api = api_for(&state, Some("modrinth"), None)?;
    let _lock = state.mods_lock.lock().await;
    ensure_not_running(&state, &instance_id)?;
    let mut last = None;
    for project in candidates {
        match mods::install(&api, &paths, &instance_id, &target, project, None).await {
            Ok(report) => return Ok(report),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| AppError("no shader mod".into())))
}

// ───────────────────────────── готові збірки ─────────────────────────────

#[tauri::command]
pub async fn search_modpacks(
    app: AppHandle,
    state: State<'_, AppState>,
    source: Option<String>,
    query: String,
    category: Option<String>,
    offset: Option<u32>,
) -> Result<mods::SearchPage> {
    let (config, _) = load_ctx(&app).await?;
    let key = config.curseforge_key();
    let api = api_for(&state, source.as_deref(), key.as_deref())?;
    let query: String = query.chars().take(200).collect();
    mods::search(&api, &Target::modpacks(), &query, category.as_deref(), offset.unwrap_or(0)).await
}

#[tauri::command]
pub async fn modpack_versions(
    app: AppHandle,
    state: State<'_, AppState>,
    source: Option<String>,
    project_id: String,
) -> Result<Vec<mods::ModVersion>> {
    mods::check_api_id(&project_id)?;
    let (config, _) = load_ctx(&app).await?;
    let key = config.curseforge_key();
    let api = api_for(&state, source.as_deref(), key.as_deref())?;
    mods::versions(&api, &Target::modpacks(), &project_id).await
}

#[derive(Serialize)]
pub struct ModpackInstalled {
    pub report: ModpackReport,
    pub instance: InstanceView,
}

/// Встановлює готову збірку з Modrinth / CurseForge як нову ізольовану власну збірку.
#[tauri::command]
pub async fn install_modpack(
    app: AppHandle,
    state: State<'_, AppState>,
    source: Option<String>,
    project_id: String,
    version_id: Option<String>,
) -> Result<ModpackInstalled> {
    mods::check_api_id(&project_id)?;
    let version_id = version_id.filter(|v| !v.is_empty());
    if let Some(version) = &version_id {
        mods::check_api_id(version)?;
    }
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    let (config, paths) = load_ctx(&app).await?;
    paths.ensure_shared_dirs().await?;
    let key = config.curseforge_key();
    let api = api_for(&state, source.as_deref(), key.as_deref())?;
    let report = modpack::install(&app, &api, &paths, &project_id, version_id.as_deref()).await?;
    let chosen = report.instance_id.clone();
    update_config(&app, &state, move |config| {
        config.active_instance = chosen;
        Ok(())
    })
    .await?;
    let spec = custom::load(&paths, &report.instance_id).await.ctx("custom.json")?;
    let instance = custom_view(&paths, &report.instance_id, &spec).await;
    Ok(ModpackInstalled { report, instance })
}

// ───────────────────────────── Danger Zone ─────────────────────────────

fn ensure_idle(state: &AppState) -> Result<tokio::sync::MutexGuard<'_, ()>> {
    let guard = state.busy.try_lock().map_err(|_| busy_error())?;
    if state.running_game().is_some() {
        return Err(running_error());
    }
    Ok(guard)
}

/// «Видалити все, окрім акаунту та проєктів»: збірки, спільні файли (Java, assets, libraries),
/// кеш і технічні налаштування. Профілі, скіни та прив'язаний проєкт залишаються.
#[tauri::command]
pub async fn reset_launcher_data(app: AppHandle, state: State<'_, AppState>) -> Result<usize> {
    let _guard = ensure_idle(&state)?;
    // Дочекатися встановлення модів, що вже йде, — і не дати почати нове під час очищення.
    let _mods = state.mods_lock.lock().await;
    let (_, paths) = load_ctx(&app).await?;
    status(&app, tr("Очищення даних лаунчера…", "Clearing launcher data…"));
    let wiped = danger::wipe(danger::reset_targets(&paths)).await;
    // Налаштування скидаємо навіть після часткової помилки (наприклад, файл зайнятий антивірусом).
    update_config(&app, &state, |config| {
        *config = config.reset_technical();
        Ok(())
    })
    .await?;
    let _ = tokio::fs::remove_dir_all(updater::setup_dir()).await;
    let removed = wiped?;
    status(&app, tr("Дані лаунчера очищено", "Launcher data cleared"));
    Ok(removed)
}

/// «Видалити лаунчер повністю»: усі збірки й дані, конфіги в AppData, кеш WebView2 та сам .exe
/// (через фоновий `cmd.exe` без вікна після виходу), потім лаунчер закривається.
#[tauri::command]
pub async fn uninstall_launcher(app: AppHandle, state: State<'_, AppState>) -> Result<()> {
    let _guard = ensure_idle(&state)?;
    let _mods = state.mods_lock.lock().await;
    let (_, paths) = load_ctx(&app).await?;
    let identifier = app.config().identifier.clone();
    status(&app, tr("Видалення лаунчера…", "Uninstalling the launcher…"));

    // 1. Дані в обраній гравцем папці — лише відомі підпапки лаунчера, сама папка — якщо порожня.
    if paths.data != paths.root {
        let targets = DATA_CHILDREN.iter().map(|child| (paths.data.clone(), *child)).collect();
        danger::wipe(targets).await?;
        let _ = tokio::fs::remove_dir(&paths.data).await;
    }
    // 2. Корінь лаунчера в AppData (config.json, профілі, скіни, кеші, збірки за замовчуванням).
    // Спершу забороняємо будь-які записи конфігу, щоб відкладене збереження з інтерфейсу
    // не створило папку знову; при помилці — дозволяємо назад (лаунчер працює далі).
    {
        let _config = state.config_lock.lock().await;
        state.shutting_down.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    if let Err(error) = danger::remove_root(paths.root.clone(), &identifier).await {
        state.shutting_down.store(false, std::sync::atomic::Ordering::SeqCst);
        return Err(error);
    }
    let _ = tokio::fs::remove_dir_all(updater::setup_dir()).await;

    // 3. Те, що зайняте поки лаунчер працює (сам .exe, дані WebView2), — після виходу.
    let exe = std::env::current_exe().ctx(tr("не вдалося визначити шлях до .exe", "couldn't locate the .exe"))?;
    let uninstaller = exe
        .parent()
        .map(|dir| dir.join("uninstall.exe"))
        .filter(|path| path.is_file());
    let local = app
        .path()
        .app_local_data_dir()
        .ok()
        .filter(|dir| danger::is_launcher_root(dir, &identifier) && *dir != paths.root);
    // Корінь AppData — ще раз після виходу (на випадок, якщо щось встигло його відтворити).
    let mut dirs: Vec<&std::path::Path> = vec![paths.root.as_path()];
    if let Some(local) = &local {
        dirs.push(local.as_path());
    }
    // Debug-збірку (cargo tauri dev) не видаляємо — інакше зникне бінарник розробника.
    let release = !cfg!(debug_assertions);
    let script = danger::cleanup_script(
        release.then_some(exe.as_path()),
        uninstaller.as_deref().filter(|_| release),
        &dirs,
    );
    danger::spawn_cleanup(&script)?;

    // 4. Відповідь встигає дійти до інтерфейсу, після чого лаунчер коректно завершується.
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        handle.exit(0);
    });
    Ok(())
}

/// Нова власна збірка + стан CustomSkinLoader, що ставиться за замовчуванням
/// (`installed` | `unavailable`; `null` — Vanilla / Horizon, де Java-модів немає).
#[derive(Serialize)]
pub struct CreatedCustom {
    #[serde(flatten)]
    pub instance: InstanceView,
    pub skin_mod: Option<&'static str>,
}

/// Скільки чекати Modrinth на один мод за замовчуванням, з усіма запасними проєктами
/// (далі — м'яке «недоступно»).
const OPTIONAL_MOD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Ставить у `instances/<id>/mods/` перший із `projects`, що має файл для цієї версії Minecraft
/// і завантажувача, разом з обов'язковими бібліотеками (з Modrinth, SHA-512 перевіряється під
/// час завантаження). Помилка тут ніколи не скасовує створення збірки — лише повертає `false`.
async fn install_optional_mod(state: &AppState, paths: &Paths, id: &str, spec: &CustomSpec, projects: &[&str]) -> bool {
    let Ok(target) = Target::new(&spec.minecraft_version, &spec.loader) else {
        return false;
    };
    let deadline = tokio::time::Instant::now() + OPTIONAL_MOD_TIMEOUT;
    install_first(state, paths, id, &target, projects, deadline).await.is_some()
}

/// Перший сумісний проєкт із `projects` (мод — разом з обов'язковими бібліотеками; якщо якоїсь
/// бракує, спроба відкочується й береться наступний). Повертає slug встановленого.
pub(crate) async fn install_first<'a>(
    state: &AppState,
    paths: &Paths,
    id: &str,
    target: &Target,
    projects: &[&'a str],
    deadline: tokio::time::Instant,
) -> Option<&'a str> {
    let api = Api {
        client: &state.client,
        source: Source::Modrinth,
        key: None,
    };
    let _lock = state.mods_lock.lock().await;
    let api = &api;
    custom::first_installed(projects, move |project| async move {
        let before = mods::load_records(paths, id, ContentKind::Mod).await;
        let job = mods::install(api, paths, id, target, project, None);
        let complete = matches!(
            tokio::time::timeout_at(deadline, job).await,
            Ok(Ok(report)) if !report.installed.is_empty() && report.missing.is_empty()
        );
        if !complete {
            custom::discard_new_mods(paths, id, &before).await;
        }
        complete
    })
    .await
}

/// Нова власна збірка. Перемикачів модів у вікні створення немає: на Fabric / Forge / NeoForge /
/// Quilt CustomSkinLoader ставиться сам (див. [`custom::default_mods`]), Vanilla лишається чистою.
/// LAN без ліцензії забезпечує `lan_agent` під час запуску, а не мод. Аргументи старого
/// інтерфейсу (`includeSkinMod`, `includeLanMod`) Tauri просто ігнорує.
#[tauri::command]
pub async fn create_custom_instance(
    app: AppHandle,
    state: State<'_, AppState>,
    spec: CustomSpec,
    icon: Option<Vec<u8>>,
) -> Result<CreatedCustom> {
    let (_, paths) = load_ctx(&app).await?;
    // Іконку перевіряємо до створення: погана картинка не лишає напівстворену збірку.
    if let Some(bytes) = &icon {
        custom::check_icon(bytes)?;
    }
    paths.ensure_shared_dirs().await?;
    let id = custom::create(&paths, spec).await?;
    if let Some(bytes) = &icon {
        custom::save_icon(&paths, &id, Some(bytes)).await?;
    }
    let chosen = id.clone();
    update_config(&app, &state, move |config| {
        config.active_instance = chosen;
        Ok(())
    })
    .await?;
    let spec = custom::load(&paths, &id).await.ctx("custom.json")?;
    // Моди за замовчуванням — лише для завантажувачів; Vanilla й Horizon тихо пропускаються.
    let skin_mod = custom::install_default_mods(&spec, |projects| {
        install_optional_mod(&state, &paths, &id, &spec, projects)
    })
    .await
    .map(|installed| if installed { "installed" } else { "unavailable" });
    Ok(CreatedCustom {
        instance: custom_view(&paths, &id, &spec).await,
        skin_mod,
    })
}

/// «Іконка збірки → Обрати файл…»: нативний діалог (.png / .jpg / .webp) і сирі байти файлу
/// без JSON-масиву (`ipc::Response`). Інтерфейс сам обрізає й зменшує картинку до 128×128 PNG
/// і передає результат у `create_custom_instance` / `set_custom_icon`. Порожня відповідь — діалог закрито.
#[tauri::command]
pub async fn pick_pack_icon(window: WebviewWindow) -> Result<tauri::ipc::Response> {
    let picked = system::pick_file(
        window_handle(&window),
        tr("Обери іконку збірки", "Choose a modpack icon"),
        FileFilter {
            label: tr("Зображення", "Images").to_string(),
            extensions: &["png", "jpg", "jpeg", "webp"],
        },
    )
    .await?;
    let Some(path) = picked else {
        return Ok(tauri::ipc::Response::new(Vec::new()));
    };
    let path = PathBuf::from(path);
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp") {
        return fail(tr("Підтримуються лише .png, .jpg і .webp", "Only .png, .jpg and .webp are supported"));
    }
    if tokio::fs::metadata(&path).await?.len() > MAX_ICON_SOURCE_BYTES {
        return fail(tr("Картинка завелика (до 16 МБ)", "The image is too large (16 MB max)"));
    }
    Ok(tauri::ipc::Response::new(tokio::fs::read(&path).await?))
}

const MAX_ICON_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

/// Змінити або прибрати (`bytes: null`) іконку вже створеної власної збірки.
#[tauri::command]
pub async fn set_custom_icon(app: AppHandle, instance_id: String, bytes: Option<Vec<u8>>) -> Result<InstanceView> {
    check_id(&instance_id)?;
    let (_, paths) = load_ctx(&app).await?;
    let Some(spec) = custom::load(&paths, &instance_id).await else {
        return fail(tr("Це не власна збірка", "This is not a custom modpack"));
    };
    custom::save_icon(&paths, &instance_id, bytes.as_deref()).await?;
    Ok(custom_view(&paths, &instance_id, &spec).await)
}

/// Бейдж «Автор» власної збірки: показувати @username гравця чи «Автор невідомий».
#[tauri::command]
pub async fn set_custom_author_hidden(app: AppHandle, instance_id: String, hidden: bool) -> Result<InstanceView> {
    check_id(&instance_id)?;
    let (_, paths) = load_ctx(&app).await?;
    let Some(mut spec) = custom::load(&paths, &instance_id).await else {
        return fail(tr("Це не власна збірка", "This is not a custom modpack"));
    };
    spec.hide_author = hidden;
    custom::save(&paths, &instance_id, &spec).await?;
    Ok(custom_view(&paths, &instance_id, &spec).await)
}

/// Скільки місця звільнить видалення і скільки займають світи/скріншоти.
#[tauri::command]
pub async fn instance_disk_usage(app: AppHandle, instance_id: String) -> Result<DiskUsage> {
    check_id(&instance_id)?;
    let (_, paths) = load_ctx(&app).await?;
    Ok(instance::disk_usage(&paths, &instance_id).await)
}

#[tauri::command]
pub async fn delete_all_instances(app: AppHandle, state: State<'_, AppState>) -> Result<usize> {
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    if state.running_game().is_some() {
        return Err(running_error());
    }
    let _mods = state.mods_lock.lock().await;
    let (_, paths) = load_ctx(&app).await?;
    let mut removed = 0;
    for disk in instance::list_on_disk(&paths).await {
        if project::is_safe_id(&disk.id) {
            instance::delete(&paths, &disk.id).await?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Текст для кнопки "Скопіювати звіт для адміністратора".
#[tauri::command]
pub async fn crash_report(app: AppHandle, instance_id: String) -> Result<String> {
    check_id(&instance_id)?;
    let (config, paths) = load_ctx(&app).await?;
    let st = instance::load_state(&paths, &instance_id).await;
    let game_dir = paths.instance_dir(&instance_id);
    let manifest = manifest::load_cached(&instance::manifest_cache(&paths, &instance_id)).await;
    let last: LastExit =
        tokio::fs::read_to_string(paths.instance_meta(&instance_id).join("last_exit.json"))
            .await
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
    let log_path = instance::game_log(&paths, &instance_id);

    let mut out = String::new();
    out.push_str("=== Launcher report ===\n");
    out.push_str(&format!("Launcher: v{}\n", updater::current_version()));
    if let Some(project) = &config.project {
        out.push_str(&format!("Project: {} ({})\n", project.name, project.code));
    }
    out.push_str(&format!(
        "Modpack: {} [{}] v{}\n",
        st.name, instance_id, st.pack_version
    ));
    if let Some(m) = &manifest {
        out.push_str(&format!(
            "Minecraft: {} • {} {}\n",
            m.minecraft_version, m.loader.kind, m.loader.version
        ));
    }
    let profile = config
        .active_profile()
        .map(|p| p.nickname.clone())
        .unwrap_or_default();
    out.push_str(&format!("Nickname: {profile}\n"));
    out.push_str(&format!(
        "RAM: {} MB (PC total {} MB) • Java: {}\n",
        last.ram_mb,
        total_ram_mb(),
        last.java
    ));
    out.push_str(&format!(
        "OS: {} {} • Exit code: {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        last.code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".into())
    ));
    match &last.diagnosis {
        // Повний діагноз мовою інтерфейсу: що сталося, причина, винуватець, кроки.
        Some(diagnosis) => {
            out.push('\n');
            out.push_str(&diagnostics::report_text(diagnosis, i18n::is_en()));
        }
        None => {
            if let Some(hint) = &last.hint {
                out.push_str(&format!("Diagnosis: {hint}\n"));
            }
        }
    }

    // Характеристики ПК — лише локально, у звіті, який гравець копіює сам.
    let specs = hardware::specs().await;
    let gpu = custom::load(&paths, &instance_id)
        .await
        .map(|spec| spec.gpu_preference)
        .filter(|gpu| !gpu.is_empty())
        .unwrap_or_else(|| config.gpu_preference.clone());
    let loader = manifest
        .as_ref()
        .map(|m| format!("{} {}", m.loader.kind, m.loader.version))
        .unwrap_or_default();
    let ram = if last.ram_mb > 0 { last.ram_mb } else { clamp_ram(config.ram_mb) };
    out.push_str("\n");
    out.push_str(&hardware::report_section(
        &specs,
        &hardware::ReportContext { ram_mb: ram, gpu_preference: &gpu, instance: &st.name, loader: &loader, java: &last.java },
    ));

    let report_text = tokio::task::spawn_blocking(move || {
        let mut text = String::new();
        if let Some(native) = diagnostics::hs_err_since(&game_dir, std::time::SystemTime::UNIX_EPOCH) {
            let name = native
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            text.push_str(&format!("\n--- {name} (first 60 lines) ---\n"));
            let head: String = instance::tail_text(&native, 64 * 1024)
                .lines()
                .take(60)
                .collect::<Vec<_>>()
                .join("\n");
            text.push_str(&head);
            text.push('\n');
        }
        if let Some(report) = launch::latest_crash_report(&game_dir) {
            let name = report
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            text.push_str(&format!("\n--- crash-reports/{name} ---\n"));
            text.push_str(&instance::last_lines(
                &instance::tail_text(&report, 48 * 1024),
                120,
            ));
            text.push('\n');
        }
        text.push_str("\n--- game_output.log (last 150 lines) ---\n");
        text.push_str(&instance::last_lines(
            &instance::tail_text(&log_path, 96 * 1024),
            150,
        ));
        text
    })
    .await?;
    out.push_str(&report_text);
    Ok(out)
}

/// Діагноз останнього вильоту збірки: збережений після завершення гри, а якщо його немає
/// (стара версія лаунчера) — аналіз останніх звітів про краш і логів на диску.
#[tauri::command]
pub async fn diagnose_crash(app: AppHandle, instance_id: String) -> Result<Diagnosis> {
    check_id(&instance_id)?;
    let (config, paths) = load_ctx(&app).await?;
    let last: LastExit =
        tokio::fs::read_to_string(paths.instance_meta(&instance_id).join("last_exit.json"))
            .await
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
    if let Some(diagnosis) = last.diagnosis {
        return Ok(diagnosis);
    }
    let manifest = manifest::load_cached(&instance::manifest_cache(&paths, &instance_id)).await;
    let game_dir = paths.instance_dir(&instance_id);
    let log_path = instance::game_log(&paths, &instance_id);
    let ram_mb = if last.ram_mb > 0 { last.ram_mb } else { clamp_ram(config.ram_mb) };
    Ok(tokio::task::spawn_blocking(move || {
        let mut context = diagnostics::gather(&game_dir, &log_path, std::time::SystemTime::UNIX_EPOCH);
        context.exit_code = last.code;
        context.ram_mb = ram_mb;
        context.total_ram_mb = total_ram_mb().min(u32::MAX as u64) as u32;
        context.recommended_ram_mb = manifest.as_ref().and_then(|m| m.recommended_ram_mb);
        context.java_major = manifest.as_ref().and_then(|m| m.java_major);
        diagnostics::analyze_crash(&context)
    })
    .await?)
}

/// Помилка лаунчера (текст із будь-якої команди) → структурований діагноз для вікна помилки.
#[tauri::command]
pub async fn diagnose_error(message: String) -> Result<Diagnosis> {
    let message: String = message.chars().take(20_000).collect();
    Ok(AppError(message).diagnose())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_and_update_presses_do_not_launch_by_default() {
        assert!(!Config::default().auto_launch_after_install);
        assert!(install_or_update(true, "", "1.0.0"));
        assert!(install_or_update(false, "1.0.3", "1.0.4"));
        assert!(!install_or_update(false, "1.0.4", "1.0.4"));
        assert!(!install_or_update(false, "1.0.4", " "));
    }

    #[test]
    fn export_file_names_are_safe_for_windows() {
        assert_eq!(export_file_name("Fabric 1.21.1"), "Fabric 1.21.1.zip");
        assert_eq!(export_file_name("a/b:c*?"), "a_b_c__.zip");
        assert_eq!(export_file_name("  ..  "), "modpack.zip");
        assert_eq!(export_file_name(""), "modpack.zip");
    }

    #[test]
    fn exported_zip_round_trips_through_the_importer() {
        let base = std::env::temp_dir().join(format!("terrapolis-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("instance");
        let make = |rel: &str, bytes: &[u8]| {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        make("mods/sodium.jar", b"jar");
        make("mods/off.jar.disabled", b"jar");
        make("config/sodium.json", b"{}");
        make("resourcepacks/pack.zip", b"zip");
        make("servers.dat", b"dat");
        make("saves/World/level.dat", b"level");
        make("saves/World/session.lock", b"lock");
        make("options.txt", b"personal");
        make("screenshots/a.png", b"png");
        make(".launcher/custom.json", b"{}");
        make("mods/half.jar.part", b"part");

        let spec = CustomSpec {
            name: "My Pack".into(),
            minecraft_version: "1.21.1".into(),
            loader: "fabric".into(),
            loader_version: "0.16.10".into(),
            ..CustomSpec::default()
        };
        let manifest_json = serde_json::to_vec_pretty(&spec.to_manifest()).unwrap();
        let names = |zip_path: &Path| {
            let archive = zip::ZipArchive::new(std::fs::File::open(zip_path).unwrap()).unwrap();
            let mut names: Vec<String> = archive.file_names().map(str::to_string).collect();
            names.sort();
            names
        };

        // Без світів: лише контент збірки, без особистих і службових файлів.
        let target = base.join("out.zip");
        let files = write_export(&dir, &target, &manifest_json, false).unwrap();
        assert_eq!(files, 5);
        assert_eq!(
            names(&target),
            [
                "config/sodium.json",
                "manifest.json",
                "mods/off.jar.disabled",
                "mods/sodium.jar",
                "resourcepacks/pack.zip",
                "servers.dat"
            ]
        );
        assert!(!base.join("out.zip.part").exists());

        // Зі світами: saves/ без session.lock.
        let with_worlds = base.join("worlds.zip");
        assert_eq!(write_export(&dir, &with_worlds, &manifest_json, true).unwrap(), 6);
        assert!(names(&with_worlds).contains(&"saves/World/level.dat".to_string()));
        assert!(!names(&with_worlds).iter().any(|n| n.ends_with("session.lock")));

        // Імпорт бачить manifest.json у корені та ту саму версію гри й завантажувач.
        let inspected = import_pack::inspect(&target, "").unwrap();
        assert_eq!(inspected.prefix, "");
        let manifest = inspected.manifest.unwrap();
        assert_eq!(manifest.name, "My Pack");
        assert_eq!(manifest.minecraft_version, "1.21.1");
        assert_eq!(manifest.loader.kind, "fabric");
        assert_eq!(manifest.loader.version, "0.16.10");
        let _ = std::fs::remove_dir_all(&base);
    }
}
