//! Команди інструментів власних збірок: інспектор, оновлення модів, конструктор,
//! «Гра з другом», перенесення з інших лаунчерів, легкий експорт і відомості про ПК.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State, WebviewWindow};

use crate::commands::{
    busy_error, check_id, custom_view, ensure_not_running, install_first, load_ctx, update_config, window_handle, InstanceView,
};
use crate::custom::{self, CustomSpec};
use crate::error::{fail, Context, Result};
use crate::events::status;
use crate::features::{self, ModUpdate};
use crate::hardware::{self, PcSpecs};
use crate::i18n::tr;
use crate::inspector::{self, Report};
use crate::migrate::{self, Found};
use crate::mods::{self, Api, ContentKind, Source, Target};
use crate::paths::Paths;
use crate::share::{self, LightExport};
use crate::state::AppState;
use crate::system::{self, FileFilter};
use crate::t;

/// Скільки чекати Modrinth на одну групу модів (з усіма запасними варіантами).
const GROUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

async fn custom_spec(paths: &Paths, id: &str) -> Result<CustomSpec> {
    check_id(id)?;
    custom::load(paths, id).await.ctx(tr(
        "Це доступно лише для власних збірок",
        "This is only available for custom modpacks",
    ))
}

fn needs_loader(spec: &CustomSpec) -> Result<()> {
    if custom::supports_mods(&spec.loader) {
        Ok(())
    } else if crate::horizon::is_horizon(&spec.loader) {
        fail(tr(
            "Цей інструмент працює з модами Java Edition — у збірці Horizon (Rust) вони не запускаються",
            "This tool works with Java Edition mods — they don't run in a Horizon (Rust) modpack",
        ))
    } else {
        fail(tr(
            "Для модів потрібен завантажувач (Fabric, Forge, NeoForge або Quilt) — у Vanilla їх не встановити",
            "Mods need a loader (Fabric, Forge, NeoForge or Quilt) — they can't be installed in Vanilla",
        ))
    }
}

// ───────────────────────────── відомості про ПК і відеокарта ─────────────────────────────

/// Характеристики ПК. Заодно, доки гравець не обрав відеокарту сам, вибір підлаштовується під
/// знайдені адаптери: є дискретна — «Дискретна», лише вбудована — «Авто».
#[tauri::command]
pub async fn get_pc_specs(app: AppHandle, state: State<'_, AppState>) -> Result<PcSpecs> {
    let specs = hardware::specs().await;
    let (config, _) = load_ctx(&app).await?;
    if !config.gpu_user_set && hardware::default_preference(&specs.gpus) != config.gpu_preference {
        let gpus = specs.gpus.clone();
        let _ = update_config(&app, &state, move |config| Ok(config.reconcile_gpu(&gpus))).await;
    }
    Ok(specs)
}

/// Відеокарта лише для цієї власної збірки (`""` — як у налаштуваннях лаунчера).
#[tauri::command]
pub async fn set_custom_gpu(app: AppHandle, instance_id: String, preference: String) -> Result<()> {
    let (_, paths) = load_ctx(&app).await?;
    let mut spec = custom_spec(&paths, &instance_id).await?;
    if !preference.is_empty() && !hardware::GPU_PREFERENCES.contains(&preference.as_str()) {
        return fail("unknown gpu preference");
    }
    spec.gpu_preference = preference;
    custom::save(&paths, &instance_id, &spec).await
}

// ───────────────────────────── інспектор ─────────────────────────────

async fn run_inspector(app: &AppHandle, instance_id: &str) -> Result<Report> {
    let (config, paths) = load_ctx(app).await?;
    let spec = custom_spec(&paths, instance_id).await?;
    let id = instance_id.to_string();
    let ram = config.ram_mb;
    Ok(tokio::task::spawn_blocking(move || inspector::inspect(&paths, &id, &spec.minecraft_version, &spec.loader, ram)).await?)
}

#[tauri::command]
pub async fn inspect_custom_instance(app: AppHandle, instance_id: String) -> Result<Report> {
    run_inspector(&app, &instance_id).await
}

#[derive(Serialize)]
pub struct AutofixReport {
    /// Перенесено в карантин.
    pub quarantined: Vec<String>,
    /// Докачані залежності.
    pub installed: Vec<String>,
    /// Залежності, яких не знайшлося на Modrinth.
    pub missing: Vec<String>,
    pub report: Report,
}

/// Slug-и Modrinth, під якими варто шукати залежність за її modId.
fn dependency_slugs(id: &str) -> Vec<String> {
    let lower = id.to_ascii_lowercase();
    let mut out = vec![lower.clone()];
    for alt in [lower.replace('_', "-"), lower.replace('-', "_")] {
        if !out.contains(&alt) {
            out.push(alt);
        }
    }
    out.retain(|slug| mods::check_api_id(slug).is_ok());
    out
}

#[tauri::command]
pub async fn autofix_custom_instance(app: AppHandle, state: State<'_, AppState>, instance_id: String) -> Result<AutofixReport> {
    ensure_not_running(&state, &instance_id)?;
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    let (_, paths) = load_ctx(&app).await?;
    let spec = custom_spec(&paths, &instance_id).await?;
    let report = run_inspector(&app, &instance_id).await?;

    let mut files: Vec<String> = report
        .issues
        .iter()
        .filter(|i| i.fixable && matches!(i.kind.as_str(), "loader" | "minecraft" | "duplicate" | "corrupt"))
        .map(|i| i.file.clone())
        .collect();
    files.sort();
    files.dedup();
    let mut dependencies: Vec<String> = report
        .issues
        .iter()
        .filter(|i| i.fixable && i.kind == "dependency")
        .map(|i| i.subject.clone())
        .collect();
    dependencies.sort();
    dependencies.dedup();
    if files.is_empty() && dependencies.is_empty() {
        return Ok(AutofixReport { quarantined: Vec::new(), installed: Vec::new(), missing: Vec::new(), report });
    }

    status(&app, tr("Інспектор: перенесення проблемних файлів у резервну копію…", "Inspector: moving problem files to a backup…"));
    let backup_dir = inspector::quarantine(&paths, &instance_id, &files).await?;
    let mut backup = inspector::load_backup(&backup_dir).await.unwrap_or_default();

    let mut installed = Vec::new();
    let mut missing = Vec::new();
    if let Ok(target) = Target::new(&spec.minecraft_version, &spec.loader) {
        for dependency in dependencies {
            status(&app, &t!("Інспектор: пошук «{}» на Modrinth…", "Inspector: looking for \"{}\" on Modrinth…", dependency));
            let before = mods::load_records(&paths, &instance_id, ContentKind::Mod).await;
            let slugs = dependency_slugs(&dependency);
            let candidates: Vec<&str> = slugs.iter().map(String::as_str).collect();
            let deadline = tokio::time::Instant::now() + GROUP_TIMEOUT;
            if install_first(&state, &paths, &instance_id, &target, &candidates, deadline).await.is_some() {
                installed.push(dependency);
                let after = mods::load_records(&paths, &instance_id, ContentKind::Mod).await;
                for record in after {
                    if !before.iter().any(|r| r.filename.eq_ignore_ascii_case(&record.filename)) {
                        backup.added.push(record.filename);
                    }
                }
            } else {
                missing.push(dependency);
            }
        }
    }
    inspector::save_backup(&backup_dir, &backup).await?;
    let report = run_inspector(&app, &instance_id).await?;
    Ok(AutofixReport { quarantined: backup.moved, installed, missing, report })
}

#[tauri::command]
pub async fn rollback_custom_instance(app: AppHandle, state: State<'_, AppState>, instance_id: String) -> Result<Report> {
    ensure_not_running(&state, &instance_id)?;
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    let (_, paths) = load_ctx(&app).await?;
    custom_spec(&paths, &instance_id).await?;
    {
        let _mods = state.mods_lock.lock().await;
        inspector::rollback(&paths, &instance_id).await?;
    }
    run_inspector(&app, &instance_id).await
}

// ───────────────────────────── оновлення модів ─────────────────────────────

#[tauri::command]
pub async fn check_mod_updates(app: AppHandle, state: State<'_, AppState>, instance_id: String) -> Result<Vec<ModUpdate>> {
    let (_, paths) = load_ctx(&app).await?;
    let spec = custom_spec(&paths, &instance_id).await?;
    needs_loader(&spec)?;
    let target = Target::new(&spec.minecraft_version, &spec.loader)?;
    let known: HashMap<String, String> = mods::load_records(&paths, &instance_id, ContentKind::Mod)
        .await
        .into_iter()
        .map(|r| (r.filename.to_ascii_lowercase(), r.version_number))
        .collect();
    features::check_updates(&state.client, &paths.instance_dir(&instance_id).join("mods"), &target, &known).await
}

#[derive(Deserialize)]
pub struct UpdateRequest {
    pub project_id: String,
    pub version_id: String,
    pub filename: String,
}

#[derive(Serialize)]
pub struct UpdateOutcome {
    pub updated: usize,
    pub failed: Vec<String>,
}

#[tauri::command]
pub async fn update_mods(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    updates: Vec<UpdateRequest>,
) -> Result<UpdateOutcome> {
    ensure_not_running(&state, &instance_id)?;
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    let (_, paths) = load_ctx(&app).await?;
    let spec = custom_spec(&paths, &instance_id).await?;
    needs_loader(&spec)?;
    let target = Target::new(&spec.minecraft_version, &spec.loader)?;
    let api = Api { client: &state.client, source: Source::Modrinth, key: None };
    let _mods = state.mods_lock.lock().await;
    let mut outcome = UpdateOutcome { updated: 0, failed: Vec::new() };
    let total = updates.len();
    for (index, update) in updates.into_iter().take(300).enumerate() {
        if mods::check_api_id(&update.project_id).is_err() || mods::check_api_id(&update.version_id).is_err() {
            outcome.failed.push(update.filename);
            continue;
        }
        status(&app, &t!("Оновлення модів: {} з {}…", "Updating mods: {} of {}…", index + 1, total));
        let before: Vec<String> = mods::load_records(&paths, &instance_id, ContentKind::Mod)
            .await
            .into_iter()
            .map(|r| r.filename.to_ascii_lowercase())
            .collect();
        match mods::install(&api, &paths, &instance_id, &target, &update.project_id, Some(update.version_id.clone())).await {
            Ok(report) if !report.installed.is_empty() => {
                outcome.updated += 1;
                // Мод був доданий вручну (без запису лаунчера) — стару копію прибираємо самі,
                // інакше в mods/ лишилося б дві версії.
                let records = mods::load_records(&paths, &instance_id, ContentKind::Mod).await;
                let replaced = records.iter().any(|r| r.filename.eq_ignore_ascii_case(&update.filename));
                if !replaced && !before.contains(&update.filename.to_ascii_lowercase()) {
                    let _ = mods::remove(&paths, &instance_id, ContentKind::Mod, &update.filename).await;
                }
            }
            _ => outcome.failed.push(update.filename),
        }
    }
    Ok(outcome)
}

// ───────────────────────────── конструктор і «Гра з другом» ─────────────────────────────

#[derive(Serialize, Default)]
pub struct GroupsReport {
    /// Встановлені проєкти (slug).
    pub installed: Vec<String>,
    /// Групи, для яких не знайшлося сумісної версії (перший slug групи).
    pub missing: Vec<String>,
}

async fn install_groups(
    app: &AppHandle,
    state: &AppState,
    paths: &Paths,
    id: &str,
    spec: &CustomSpec,
    groups: Vec<features::Group>,
) -> GroupsReport {
    let mut report = GroupsReport::default();
    let total = groups.len();
    for (index, group) in groups.into_iter().enumerate() {
        status(app, &t!("Встановлення модів: {} з {}…", "Installing mods: {} of {}…", index + 1, total));
        let Ok(target) = features::target_for(&group, &spec.minecraft_version, &spec.loader) else {
            report.missing.push(group.projects[0].to_string());
            continue;
        };
        let deadline = tokio::time::Instant::now() + GROUP_TIMEOUT;
        match install_first(state, paths, id, &target, &group.projects, deadline).await {
            Some(project) => report.installed.push(project.to_string()),
            None => report.missing.push(group.projects.first().copied().unwrap_or_default().to_string()),
        }
    }
    report
}

/// Модулі конструктора («performance», «interface», «map», «friends», «shaders»).
#[tauri::command]
pub async fn install_feature_modules(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    modules: Vec<String>,
) -> Result<GroupsReport> {
    ensure_not_running(&state, &instance_id)?;
    let (_, paths) = load_ctx(&app).await?;
    let spec = custom_spec(&paths, &instance_id).await?;
    needs_loader(&spec)?;
    let mut groups = Vec::new();
    for module in &modules {
        groups.extend(
            features::module_groups(module, &spec.minecraft_version, &spec.loader).ok_or_else(|| crate::error::AppError("unknown module".into()))?,
        );
    }
    Ok(install_groups(&app, &state, &paths, &instance_id, &spec, groups).await)
}

/// «Гра з другом»: тунель через інтернет, вхід без ліцензії, голосовий чат.
#[tauri::command]
pub async fn setup_coop(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    internet: bool,
    offline_friend: bool,
    voice: bool,
) -> Result<GroupsReport> {
    ensure_not_running(&state, &instance_id)?;
    let (_, paths) = load_ctx(&app).await?;
    let spec = custom_spec(&paths, &instance_id).await?;
    needs_loader(&spec)?;
    let mut report = GroupsReport::default();
    let mut groups = Vec::new();
    for (name, group) in features::coop_groups(internet, offline_friend, voice, &spec.minecraft_version, &spec.loader) {
        // Forge 1.12.2: перевірена локальна копія LAN-мода замість Modrinth.
        if name == "offline" && features::copy_local_lan_mod(&paths, &instance_id, &spec).await {
            report.installed.push("lanserverproperties".into());
            continue;
        }
        groups.push(group);
    }
    let installed = install_groups(&app, &state, &paths, &instance_id, &spec, groups).await;
    report.installed.extend(installed.installed);
    report.missing.extend(installed.missing);
    Ok(report)
}

// ───────────────────────────── перенесення з інших лаунчерів ─────────────────────────────

#[tauri::command]
pub async fn scan_local_modpacks() -> Result<Vec<Found>> {
    Ok(tokio::task::spawn_blocking(|| migrate::scan(&migrate::default_roots())).await?)
}

/// «Обрати папку вручну»: будь-яка папка збірки (Prism, CurseForge, `.minecraft`, просто mods/).
#[tauri::command]
pub async fn pick_modpack_folder(window: WebviewWindow) -> Result<Option<Found>> {
    let picked = system::pick_folder(window_handle(&window), tr("Обери папку збірки", "Choose the modpack folder")).await?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let dir = PathBuf::from(picked.trim());
    Ok(tokio::task::spawn_blocking(move || migrate::inspect_folder(&dir)).await?)
}

#[derive(Deserialize)]
pub struct ImportLocal {
    pub path: String,
    pub name: String,
    pub minecraft_version: String,
    pub loader: String,
    #[serde(default)]
    pub loader_version: String,
    #[serde(default)]
    pub copy_saves: bool,
}

/// Джерело — справжня папка поза даними самого лаунчера.
fn check_source(source: &Path, paths: &Paths) -> Result<PathBuf> {
    let bad = || fail(tr("Обери папку збірки, що існує", "Choose an existing modpack folder"));
    if !source.is_absolute() {
        return bad();
    }
    let Ok(canonical) = std::fs::canonicalize(source) else {
        return bad();
    };
    if !canonical.is_dir() {
        return bad();
    }
    let ours = [&paths.data, &paths.root].iter().filter_map(|p| std::fs::canonicalize(p).ok()).any(|p| canonical.starts_with(p));
    if ours {
        return fail(tr(
            "Це папка самого Terrapolis — обери збірку іншого лаунчера",
            "This is Terrapolis' own folder — choose a modpack from another launcher",
        ));
    }
    Ok(canonical)
}

/// Створює нову власну збірку з папки іншого лаунчера (оригінал не змінюється).
#[tauri::command]
pub async fn import_local_instance(app: AppHandle, state: State<'_, AppState>, request: ImportLocal) -> Result<InstanceView> {
    let _guard = state.busy.try_lock().map_err(|_| busy_error())?;
    let (_, paths) = load_ctx(&app).await?;
    paths.ensure_shared_dirs().await?;
    let source = check_source(Path::new(request.path.trim()), &paths)?;
    let loader = if request.loader.trim().is_empty() { "vanilla".to_string() } else { request.loader.trim().to_lowercase() };
    let mut loader_version = request.loader_version.trim().to_string();
    if loader != "vanilla" && loader_version.is_empty() {
        status(&app, tr("Пошук версії завантажувача…", "Looking up the loader version…"));
        let list = custom::loader_versions(&state.client, &loader, &request.minecraft_version).await?;
        loader_version = list
            .iter()
            .find(|v| v.recommended)
            .or_else(|| list.first())
            .map(|v| v.id.clone())
            .ctx(tr("Для цієї версії гри немає завантажувача", "There's no loader for this game version"))?;
    }
    let spec = CustomSpec {
        name: request.name,
        minecraft_version: request.minecraft_version,
        loader,
        loader_version,
        origin: tr("Перенесено з ПК", "Moved from this PC").to_string(),
        ..CustomSpec::default()
    };
    let id = custom::create(&paths, spec).await?;
    status(&app, tr("Копіювання файлів збірки…", "Copying modpack files…"));
    let target = paths.instance_dir(&id);
    let copy_saves = request.copy_saves;
    let copied = {
        let target = target.clone();
        tokio::task::spawn_blocking(move || migrate::copy_into(&source, &target, copy_saves)).await?
    };
    if let Err(error) = copied {
        let _ = crate::instance::delete(&paths, &id).await;
        return Err(error);
    }
    let chosen = id.clone();
    update_config(&app, &state, move |config| {
        config.active_instance = chosen;
        Ok(())
    })
    .await?;
    let spec = custom::load(&paths, &id).await.ctx("custom.json")?;
    Ok(custom_view(&paths, &id, &spec).await)
}

// ───────────────────────────── легкий пакет для друга ─────────────────────────────

#[tauri::command]
pub async fn export_light_pack(
    app: AppHandle,
    state: State<'_, AppState>,
    window: WebviewWindow,
    instance_id: String,
    include_extras: bool,
) -> Result<Option<LightExport>> {
    let (config, paths) = load_ctx(&app).await?;
    let spec = custom_spec(&paths, &instance_id).await?;
    ensure_not_running(&state, &instance_id)?;
    let picked = system::pick_save_file(
        window_handle(&window),
        tr("Куди зберегти пакет для друга", "Where to save the pack for a friend"),
        FileFilter { label: tr("Збірка Modrinth", "Modrinth modpack").to_string(), extensions: &["mrpack"] },
        &crate::commands::export_file_name(&spec.name).replace(".zip", ".mrpack"),
    )
    .await?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let mut target = PathBuf::from(picked.trim());
    if !target.extension().is_some_and(|e| e.eq_ignore_ascii_case("mrpack")) {
        let mut name = target.into_os_string();
        name.push(".mrpack");
        target = PathBuf::from(name);
    }
    let parent = target.parent().map(Path::to_path_buf).unwrap_or_default();
    if !target.is_absolute() || !parent.is_dir() || target.is_dir() {
        return fail(tr("Обери папку, що існує, і назву файлу", "Choose an existing folder and a file name"));
    }
    let dir = paths.instance_dir(&instance_id);
    if let (Ok(parent), Ok(dir)) = (std::fs::canonicalize(&parent), std::fs::canonicalize(&dir)) {
        if parent.starts_with(dir) {
            return fail(tr(
                "Не зберігай пакет усередині папки самої збірки — обери іншу папку",
                "Don't save the pack inside the modpack's own folder — choose another folder",
            ));
        }
    }
    status(&app, tr("Пакування легкого пакета…", "Packing the light pack…"));
    Ok(Some(share::export_mrpack(&state, &config, &paths, &instance_id, &spec, include_extras, &target).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_ids_map_to_modrinth_slugs() {
        assert_eq!(dependency_slugs("cloth-config"), ["cloth-config", "cloth_config"]);
        assert_eq!(dependency_slugs("geckolib"), ["geckolib"]);
        assert_eq!(dependency_slugs("Fabric_API"), ["fabric_api", "fabric-api"]);
        assert!(dependency_slugs("bad/id").is_empty());
    }

    #[test]
    fn import_source_must_be_outside_the_launcher() {
        let root = std::env::temp_dir().join(format!("tp-tools-{}", crate::config::new_id()));
        let outside = std::env::temp_dir().join(format!("tp-tools-src-{}", crate::config::new_id()));
        std::fs::create_dir_all(root.join("instances/x")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let paths = Paths::build(root.clone(), root.clone());
        let inside = check_source(&root.join("instances/x"), &paths).is_err();
        let ok = check_source(&outside, &paths).is_ok();
        let relative = check_source(Path::new("relative/dir"), &paths).is_err();
        let missing = check_source(&outside.join("nope"), &paths).is_err();
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
        assert!(inside && ok && relative && missing);
    }
}
