//! Команди керування збіркою (у дусі TLauncher, нативно): сервери (`servers.dat`), світи,
//! скріншоти, консоль гри, швидкі папки та безпечне очищення.

use serde::Serialize;
use tauri::{AppHandle, State, WebviewWindow};

use crate::commands::{check_id, ensure_not_running, load_ctx, window_handle};
use crate::error::{fail, Result};
use crate::i18n::tr;
use crate::instance;
use crate::manage::{self, BackupReport, CleanReport, LogChunk, Screenshot, WorldInfo, QUICK_FOLDERS};
use crate::paths::Paths;
use crate::servers::{self, ServerEntry, ServerInput};
use crate::state::AppState;
use crate::system::{self, FileFilter};

async fn instance_paths(app: &AppHandle, instance_id: &str) -> Result<(Paths, std::path::PathBuf)> {
    check_id(instance_id)?;
    let (_, paths) = load_ctx(app).await?;
    let dir = paths.instance_dir(instance_id);
    Ok((paths, dir))
}

async fn blocking<T: Send + 'static>(job: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(job).await?
}

// ───────────────────────────── сервери ─────────────────────────────

#[tauri::command]
pub async fn instance_servers(app: AppHandle, instance_id: String) -> Result<Vec<ServerEntry>> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    servers::load(&dir).await
}

/// Гра під час виходу сама переписує `servers.dat`, тож поки вона запущена — лише перегляд.
#[tauri::command]
pub async fn save_instance_servers(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    servers: Vec<ServerInput>,
) -> Result<Vec<ServerEntry>> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    ensure_not_running(&state, &instance_id)?;
    servers::save(&dir, &servers).await
}

// ───────────────────────────── світи ─────────────────────────────

#[tauri::command]
pub async fn instance_worlds(app: AppHandle, instance_id: String) -> Result<Vec<WorldInfo>> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    blocking(move || Ok(manage::list_worlds(&dir))).await
}

#[tauri::command]
pub async fn backup_world(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    folder: String,
) -> Result<BackupReport> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    if state.running_game().as_deref() == Some(instance_id.as_str()) {
        return fail(tr(
            "Закрий гру, щоб зробити цілісну резервну копію світу",
            "Close the game to make a consistent world backup",
        ));
    }
    blocking(move || manage::backup_world(&dir, &folder)).await
}

#[tauri::command]
pub async fn open_world_folder(app: AppHandle, instance_id: String, folder: String) -> Result<()> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    system::open_folder(&manage::world_dir(&dir, &folder)?)
}

// ───────────────────────────── скріншоти ─────────────────────────────

#[tauri::command]
pub async fn instance_screenshots(app: AppHandle, instance_id: String) -> Result<Vec<Screenshot>> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    blocking(move || {
        let list = manage::list_screenshots(&dir);
        manage::prune_thumbs(&dir, list.len() + 50);
        Ok(list)
    })
    .await
}

#[tauri::command]
pub async fn screenshot_thumb(app: AppHandle, instance_id: String, name: String) -> Result<String> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    blocking(move || manage::screenshot_thumb(&dir, &name)).await
}

#[tauri::command]
pub async fn screenshot_full(app: AppHandle, instance_id: String, name: String) -> Result<String> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    blocking(move || manage::screenshot_full(&dir, &name)).await
}

// ───────────────────────────── папки й очищення ─────────────────────────────

#[tauri::command]
pub async fn open_instance_subfolder(app: AppHandle, instance_id: String, folder: String) -> Result<()> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    if !QUICK_FOLDERS.contains(&folder.as_str()) {
        return fail("unknown folder");
    }
    system::open_folder(&dir.join(folder))
}

#[tauri::command]
pub async fn clean_instance(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    cache: bool,
    configs: bool,
    options: bool,
) -> Result<CleanReport> {
    let (_, dir) = instance_paths(&app, &instance_id).await?;
    ensure_not_running(&state, &instance_id)?;
    let _guard = state.busy.try_lock().map_err(|_| crate::commands::busy_error())?;
    blocking(move || Ok(manage::clean(&dir, cache, configs, options))).await
}

// ───────────────────────────── консоль гри ─────────────────────────────

#[derive(Serialize)]
pub struct GameLog {
    #[serde(flatten)]
    pub chunk: LogChunk,
    /// Гра з цієї збірки зараз запущена.
    pub running: bool,
}

/// Новий шматок журналу гри (stdout + stderr процесу Java) від `offset`; без `offset` — хвіст.
#[tauri::command]
pub async fn game_log(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    offset: Option<u64>,
) -> Result<GameLog> {
    let (paths, _) = instance_paths(&app, &instance_id).await?;
    let path = instance::game_log(&paths, &instance_id);
    let chunk = blocking(move || manage::read_log(&path, offset)).await?;
    Ok(GameLog {
        chunk,
        running: state.running_game().as_deref() == Some(instance_id.as_str()),
    })
}

/// «Зберегти лог»: копія журналу гри у вибране місце.
#[tauri::command]
pub async fn save_game_log(window: WebviewWindow, app: AppHandle, instance_id: String) -> Result<Option<String>> {
    let (paths, _) = instance_paths(&app, &instance_id).await?;
    let source = instance::game_log(&paths, &instance_id);
    if !source.is_file() {
        return fail(tr("Журнал гри ще порожній — запусти збірку", "The game log is empty — launch the modpack first"));
    }
    let picked = system::pick_save_file(
        window_handle(&window),
        tr("Куди зберегти журнал гри", "Where to save the game log"),
        FileFilter {
            label: tr("Журнал", "Log").to_string(),
            extensions: &["log", "txt"],
        },
        "minecraft-console.log",
    )
    .await?;
    let Some(picked) = picked else { return Ok(None) };
    tokio::fs::copy(&source, &picked).await?;
    Ok(Some(picked))
}
