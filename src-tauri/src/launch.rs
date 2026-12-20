use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::process::Command;

use crate::constants::LAUNCHER_NAME;
use crate::diagnostics::{self, Diagnosis};
use crate::error::{fail, Context, Result};
use crate::events::{phase, status, step};
use crate::horizon;
use crate::i18n::tr;
use crate::instance;
use crate::java;
use crate::loaders::{self, LoaderKind};
use crate::manifest::Manifest;
use crate::minecraft::{self, AssetsInfo};
use crate::paths::Paths;
use crate::social::{self, PlaySession};
use crate::t;
use crate::util::hide_window;
use crate::version::{merge, rules_allow, ArgValue, Argument, VersionJson};

#[derive(Clone, Serialize)]
struct GameState {
    state: String,
    instance: String,
    code: Option<i32>,
    crashed: bool,
    /// Категорія діагнозу (сумісність зі старими версіями інтерфейсу).
    hint: Option<String>,
    /// Повний діагноз: що сталося, причина, винуватець, кроки, фрагмент логу.
    diagnosis: Option<Diagnosis>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct LastExit {
    pub code: Option<i32>,
    pub crashed: bool,
    pub hint: Option<String>,
    pub ram_mb: u32,
    pub java: String,
    #[serde(default)]
    pub diagnosis: Option<Diagnosis>,
}

/// Усе, що потрібно для запуску, вже завантажене й перевірене.
pub enum Prepared {
    /// Minecraft: Java Edition (Vanilla, Fabric, Forge, NeoForge, Quilt).
    Java(Box<JavaGame>),
    /// Horizon (Rust): нативний .exe без JVM.
    Native(horizon::Installed),
}

impl Prepared {
    fn mc(&self) -> &str {
        match self {
            Prepared::Java(game) => &game.mc,
            Prepared::Native(game) => &game.mc,
        }
    }

    /// Програма, яку запускаємо: `javaw.exe` або `horizon-client.exe`.
    fn program(&self) -> &Path {
        match self {
            Prepared::Java(game) => &game.java,
            Prepared::Native(game) => &game.exe,
        }
    }

    fn java_major(&self) -> Option<u32> {
        match self {
            Prepared::Java(game) => Some(game.java_major),
            Prepared::Native(_) => None,
        }
    }
}

pub struct JavaGame {
    pub version: VersionJson,
    pub java: PathBuf,
    pub classpath: Vec<PathBuf>,
    pub client_jar: PathBuf,
    pub natives_dir: PathBuf,
    pub assets: AssetsInfo,
    pub mc: String,
    pub java_major: u32,
}

pub struct LaunchRequest<'a> {
    pub instance_id: &'a str,
    pub nickname: &'a str,
    pub ram_mb: u32,
    /// `auto` | `discrete` | `integrated` — записується для `javaw.exe` перед запуском.
    pub gpu_preference: &'a str,
    /// Рекомендований обсяг ОЗП збірки — для порад діагностики крашу.
    pub recommended_ram_mb: Option<u32>,
    /// Rich Presence: що бачать друзі, поки гра запущена (`None` — нічого не повідомляти).
    pub presence: Option<PlaySession>,
    /// «Зайти на сервер»: одразу підключитися до (host, port) після запуску.
    pub server: Option<(String, u16)>,
    /// Розпакований `terrapolis-lan-agent.jar` («Гра по LAN без ліцензії» увімкнено, див.
    /// [`crate::lan_agent`]). `None` — вимкнено або jar записати не вдалося.
    pub lan_agent: Option<PathBuf>,
}

/// Аргументи автопідключення до сервера. Minecraft 1.20+ має Quick Play
/// (`--quickPlayMultiplayer host:port`), старіші версії — `--server host --port port`.
pub fn server_args(version: &VersionJson, host: &str, port: u16) -> Vec<String> {
    let quick_play = version.arguments.as_ref().is_some_and(|arguments| {
        arguments.game.iter().any(|argument| match argument {
            Argument::Plain(text) => text == "--quickPlayMultiplayer",
            Argument::Conditional { value, .. } => match value {
                ArgValue::One(text) => text == "--quickPlayMultiplayer",
                ArgValue::Many(list) => list.iter().any(|t| t == "--quickPlayMultiplayer"),
            },
        })
    });
    if quick_play {
        let host = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
        vec!["--quickPlayMultiplayer".to_string(), format!("{host}:{port}")]
    } else {
        vec!["--server".to_string(), host.to_string(), "--port".to_string(), port.to_string()]
    }
}

/// Перевірка перед встановленням / запуском збірки проєкту: збірку, сховану для гравця
/// в адмін-панелі проєкту, запустити не можна (права — останні відомі, тож працює й офлайн).
pub fn ensure_project_access(access: Option<&crate::access::ProjectAccess>, instance_id: &str) -> Result<()> {
    crate::access::ensure_allowed(access, instance_id)
}

pub fn offline_uuid(nickname: &str) -> String {
    let mut bytes = md5::compute(format!("OfflinePlayer:{nickname}").as_bytes()).0;
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn substitute(input: &str, vars: &HashMap<&'static str, String>) -> String {
    let mut out = input.to_string();
    for (key, value) in vars {
        out = out.replace(&format!("${{{key}}}"), value);
    }
    out
}

fn expand(argument: &Argument, vars: &HashMap<&'static str, String>) -> Vec<String> {
    match argument {
        Argument::Plain(text) => vec![substitute(text, vars)],
        Argument::Conditional { rules, value } => {
            if !rules_allow(rules) {
                return Vec::new();
            }
            match value {
                ArgValue::One(text) => vec![substitute(text, vars)],
                ArgValue::Many(list) => list.iter().map(|t| substitute(t, vars)).collect(),
            }
        }
    }
}

/// Команда запуску Java-клієнта.
///
/// Minecraft Usage Guidelines: лаунчер не модифікує оригінальні бібліотеки Mojang —
/// `authlib` та решта завантажуються з libraries.minecraft.net з перевіркою SHA-1 і
/// потрапляють у classpath як є; жодного authlib-injector чи патчів файлів.
/// Офлайн-вхід працює виключно через стандартні аргументи запуску клієнта:
/// `--username`, `--uuid` (офлайн-UUID з ніка), `--accessToken 0`, `--userType legacy`.
/// Єдиний `-javaagent` — власний [`crate::lan_agent`] (якщо гравець не вимкнув його в
/// налаштуваннях): лише в пам'яті вимикає online-mode LAN-світу, нічого не змінюючи на диску.
fn java_command(paths: &Paths, game_dir: &Path, a: &JavaGame, request: &LaunchRequest) -> Result<Command> {
    let mut entries: Vec<String> = a.classpath.iter().map(|p| path_str(p)).collect();
    entries.push(path_str(&a.client_jar));
    let classpath_str = entries.join(";");

    let vars: HashMap<&'static str, String> = HashMap::from([
        ("auth_player_name", request.nickname.to_string()),
        ("version_name", a.mc.clone()),
        ("game_directory", path_str(game_dir)),
        ("assets_root", path_str(&paths.assets())),
        ("assets_index_name", a.assets.index_id.clone()),
        ("game_assets", path_str(&a.assets.game_assets)),
        ("auth_uuid", offline_uuid(request.nickname)),
        ("auth_access_token", "0".to_string()),
        ("auth_session", "0".to_string()),
        ("clientid", "0".to_string()),
        ("auth_xuid", "0".to_string()),
        ("user_type", "legacy".to_string()),
        (
            "version_type",
            a.version
                .version_type
                .clone()
                .unwrap_or_else(|| "release".to_string()),
        ),
        ("user_properties", "{}".to_string()),
        ("profile_name", request.nickname.to_string()),
        ("natives_directory", path_str(&a.natives_dir)),
        ("launcher_name", LAUNCHER_NAME.to_string()),
        ("launcher_version", env!("CARGO_PKG_VERSION").to_string()),
        ("classpath", classpath_str.clone()),
        ("classpath_separator", ";".to_string()),
        ("library_directory", path_str(&paths.libraries())),
        ("primary_jar", path_str(&a.client_jar)),
    ]);

    let mut jvm: Vec<String> = vec![
        format!("-Xmx{}M", request.ram_mb),
        format!("-Xms{}M", request.ram_mb.min(1024)),
        "-Dfile.encoding=UTF-8".to_string(),
    ];
    if let Some(arguments) = &a.version.arguments {
        for argument in &arguments.jvm {
            jvm.extend(expand(argument, &vars));
        }
    }
    if !jvm.iter().any(|x| x.starts_with("-Djava.library.path=")) {
        jvm.push(format!("-Djava.library.path={}", path_str(&a.natives_dir)));
    }
    if !jvm.iter().any(|x| x == "-cp" || x == "-classpath") {
        jvm.push("-cp".to_string());
        jvm.push(classpath_str.clone());
    }
    // Останнім із JVM-аргументів, тобто перед головним класом — однаково для Vanilla і всіх
    // завантажувачів (агент сам знаходить клас сервера за вмістом, а не за назвою).
    if let Some(agent) = &request.lan_agent {
        jvm.push(crate::lan_agent::jvm_arg(agent));
    }

    let mut game: Vec<String> = Vec::new();
    if let Some(arguments) = &a.version.arguments {
        for argument in &arguments.game {
            game.extend(expand(argument, &vars));
        }
    }
    if game.is_empty() {
        if let Some(legacy) = &a.version.minecraft_arguments {
            game.extend(
                legacy
                    .split_whitespace()
                    .map(|part| substitute(part, &vars)),
            );
        }
    }
    if let Some((host, port)) = &request.server {
        game.extend(server_args(&a.version, host, *port));
    }

    let main_class = a
        .version
        .main_class
        .clone()
        .ctx("у версії не вказано mainClass")?;

    let mut command = Command::new(&a.java);
    command.args(&jvm).arg(&main_class).args(&game).current_dir(game_dir);
    Ok(command)
}

/// Запускає гру: Java-клієнт або нативний Horizon. Логи, відеокарта й відстеження процесу спільні.
fn spawn_game(
    paths: &Paths,
    game_dir: &Path,
    log_path: &Path,
    prepared: &Prepared,
    request: &LaunchRequest,
) -> Result<tokio::process::Child> {
    let mut command = match prepared {
        Prepared::Java(game) => java_command(paths, game_dir, game, request)?,
        Prepared::Native(game) => horizon::command(game, game_dir, request.nickname, request.server.as_ref()),
    };

    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let log = std::fs::File::create(log_path)?;
    let log_err = log.try_clone()?;

    // Windows читає вибір відеокарти в момент старту процесу — записуємо його саме тут.
    if let Err(error) = crate::hardware::apply_gpu_preference(prepared.program(), request.gpu_preference) {
        eprintln!("gpu preference: {}", error.0);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    hide_window(&mut command);

    command.spawn().ctx(match prepared {
        Prepared::Java(_) => tr("не вдалося запустити Java", "failed to start Java"),
        Prepared::Native(_) => tr("не вдалося запустити Horizon", "failed to start Horizon"),
    })
}

/// Останній звіт про краш збірки (для «Скопіювати звіт»).
pub fn latest_crash_report(game_dir: &Path) -> Option<PathBuf> {
    diagnostics::crash_report_since(game_dir, SystemTime::UNIX_EPOCH)
}

pub async fn prepare(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    manifest: &Manifest,
    game_dir: &Path,
    deep: bool,
) -> Result<Prepared> {
    let mc = manifest.minecraft_version.trim().to_string();
    paths.ensure_shared_dirs().await?;
    phase(app, "preparing");

    // Horizon — окремий нативний клієнт: сам запускається без Java і .jar від Mojang, вони
    // потрібні лише для одноразової підготовки спільних ресурсів.
    if !LoaderKind::parse(&manifest.loader.kind)?.needs_java() {
        return horizon::prepare(app, client, paths, manifest, game_dir, deep).await.map(Prepared::Native);
    }

    step(app, "minecraft");
    status(
        app,
        &t!("Перевірка Minecraft {}…", "Checking Minecraft {}…", mc),
    );
    let vanilla = minecraft::load_vanilla(app, client, paths, &mc).await?;
    // Клієнт не залежить від Java, тож качаємо його в межах етапу «Minecraft».
    let client_jar = minecraft::ensure_client_jar(app, client, paths, &vanilla, &mc, deep).await?;

    let java_major = manifest
        .java_major
        .or_else(|| vanilla.java_version.as_ref().map(|j| j.major_version))
        .unwrap_or(8);
    step(app, "java");
    status(
        app,
        &t!("Перевірка Java {}…", "Checking Java {}…", java_major),
    );
    let java_path = java::ensure_java(app, client, paths, java_major).await?;

    step(app, "loader");
    let loader_name = manifest.loader.kind.trim();
    status(
        app,
        &if loader_name.is_empty() || loader_name.eq_ignore_ascii_case("vanilla") {
            tr("Завантажувач модів не потрібен (Vanilla)", "No mod loader needed (Vanilla)").to_string()
        } else {
            t!(
                "Перевірка {} {}…",
                "Checking {} {}…",
                loader_name,
                manifest.loader.version.trim()
            )
        },
    );
    let loader_id = loaders::prepare_loader(app, client, paths, manifest, &java_path).await?;

    let version = if loader_id == mc {
        vanilla
    } else {
        let child = minecraft::read_version(paths, &loader_id).await?;
        merge(vanilla, child)
    };

    let natives_dir = paths.version_dir(&version.id).join("natives");
    step(app, "libraries");
    status(app, tr("Перевірка бібліотек гри…", "Checking game libraries…"));
    let classpath =
        minecraft::install_libraries(app, client, paths, &version, &natives_dir, deep).await?;
    step(app, "assets");
    status(app, tr("Перевірка ресурсів гри…", "Checking game assets…"));
    let assets = minecraft::install_assets(app, client, paths, &version, game_dir, deep).await?;

    Ok(Prepared::Java(Box::new(JavaGame {
        version,
        java: java_path,
        classpath,
        client_jar,
        natives_dir,
        assets,
        mc,
        java_major,
    })))
}

pub fn spawn(
    app: &AppHandle,
    paths: &Paths,
    slot: Arc<Mutex<Option<String>>>,
    processes: Arc<Mutex<HashMap<String, u32>>>,
    prepared: &Prepared,
    request: &LaunchRequest,
) -> Result<()> {
    let game_dir = paths.instance_dir(request.instance_id);
    let log_path = instance::game_log(paths, request.instance_id);

    {
        let mut running = slot
            .lock()
            .map_err(|_| crate::error::AppError("game lock".into()))?;
        if running.is_some() {
            return fail(tr(
                "Гра вже запущена. Закрий її, щоб запустити знову.",
                "The game is already running. Close it to start again.",
            ));
        }
        *running = Some(request.instance_id.to_string());
    }

    step(app, "launch");
    phase(app, "launching");
    status(
        app,
        &match prepared {
            Prepared::Java(_) => t!(
                "Запуск Minecraft {} · {} · ОЗП {} МБ…",
                "Starting Minecraft {} · {} · {} MB RAM…",
                prepared.mc(),
                request.nickname,
                request.ram_mb
            ),
            Prepared::Native(_) => t!(
                "Запуск Horizon · Minecraft {} · {}…",
                "Starting Horizon · Minecraft {} · {}…",
                prepared.mc(),
                request.nickname
            ),
        },
    );
    let started = SystemTime::now();
    let spawned = spawn_game(paths, &game_dir, &log_path, prepared, request);
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            if let Ok(mut running) = slot.lock() {
                *running = None;
            }
            return Err(error);
        }
    };

    let instance_id = request.instance_id.to_string();
    // PID потрібен для «Закрити гру» (taskkill усього дерева процесів).
    let tracked = match child.id() {
        Some(pid) => match processes.lock() {
            Ok(mut map) => {
                map.insert(instance_id.clone(), pid);
                true
            }
            Err(_) => false,
        },
        None => false,
    };
    let _ = app.emit(
        "game-state",
        GameState {
            state: "running".to_string(),
            instance: instance_id.clone(),
            code: None,
            crashed: false,
            hint: None,
            diagnosis: None,
        },
    );
    status(app, tr("Гра запущена", "Game is running"));
    // Режим сну: WebView прихований, вікно згорнуте, пам'ять інтерфейсу віддана грі.
    crate::system::sleep_launcher(app);
    // Rich Presence: друзі одразу бачать збірку й живий таймер (heartbeat — позачергово).
    if let Some(session) = request.presence.clone() {
        social::game_started(app, session);
    }

    let handle = app.clone();
    let meta_dir = paths.instance_meta(&instance_id);
    let ram_mb = request.ram_mb;
    let recommended_ram_mb = request.recommended_ram_mb;
    let java_major = prepared.java_major();
    let java = prepared.program().to_string_lossy().to_string();
    tauri::async_runtime::spawn(async move {
        let code = match child.wait().await {
            Ok(exit) => exit.code(),
            Err(_) => None,
        };
        // Запис PID уже прибрала `stop_instance` — гру закрив гравець, це не виліт.
        let stopped = tracked
            && processes
                .lock()
                .map(|mut map| map.remove(&instance_id).is_none())
                .unwrap_or(false);
        let diagnosis = tokio::task::spawn_blocking(move || {
            if stopped {
                return None;
            }
            // Краш цього запуску: ненульовий код, звіт crash-reports/ або hs_err_pid*.log.
            let report = diagnostics::crash_report_since(&game_dir, started);
            let native = diagnostics::hs_err_since(&game_dir, started);
            let failed = matches!(code, Some(c) if c != 0) || report.is_some() || native.is_some();
            if !failed {
                return None;
            }
            let mut context = diagnostics::gather(&game_dir, &log_path, started);
            context.exit_code = code;
            context.ram_mb = ram_mb;
            context.total_ram_mb = crate::system::total_ram_mb().min(u32::MAX as u64) as u32;
            context.recommended_ram_mb = recommended_ram_mb;
            context.java_major = java_major;
            Some(diagnostics::analyze_crash(&context))
        })
        .await
        .unwrap_or(None);
        let crashed = diagnosis.is_some();
        let hint = diagnosis.as_ref().map(|d| d.category.clone());

        let last = LastExit {
            code,
            crashed,
            hint: hint.clone(),
            ram_mb,
            java,
            diagnosis: diagnosis.clone(),
        };
        if let Ok(text) = serde_json::to_string_pretty(&last) {
            let _ = tokio::fs::write(meta_dir.join("last_exit.json"), text).await;
        }
        if let Ok(mut running) = slot.lock() {
            *running = None;
        }
        // Гру закрито: статус друзям — знову «В мережі».
        social::game_finished(&handle);
        // Лаунчер прокидається й повертається на екран (зокрема — щоб показати діагноз вильоту).
        crate::system::wake_launcher(&handle);
        let _ = handle.emit(
            "game-state",
            GameState {
                state: "exited".to_string(),
                instance: instance_id,
                code,
                crashed,
                hint,
                diagnosis,
            },
        );
    });
    Ok(())
}

/// Примусово завершує процес гри разом із дочірніми процесами.
/// Windows: `taskkill /PID <pid> /T /F` без вікна консолі (`CREATE_NO_WINDOW`).
pub async fn kill_tree(pid: u32) -> Result<()> {
    #[cfg(windows)]
    let mut command = {
        // Повний шлях до системного taskkill.exe — щоб не підхопити однойменний файл
        // з папки лаунчера чи PATH.
        let program = std::env::var_os("SystemRoot")
            .map(|root| PathBuf::from(root).join("System32").join("taskkill.exe"))
            .filter(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from("taskkill.exe"));
        let mut command = Command::new(program);
        command.args(["/PID", &pid.to_string(), "/T", "/F"]);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("kill");
        command.args(["-KILL", &pid.to_string()]);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut command);
    let status = command
        .status()
        .await
        .ctx(tr("не вдалося закрити гру", "failed to close the game"))?;
    if status.success() {
        Ok(())
    } else {
        fail(tr(
            "не вдалося закрити гру — спробуй ще раз",
            "failed to close the game — try again",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(json: &str) -> VersionJson {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn server_join_uses_quick_play_when_supported() {
        let modern = version(
            r#"{"id":"1.21.1","arguments":{"game":["--username","${auth_player_name}",
                {"rules":[{"action":"allow","features":{"is_quick_play_multiplayer":true}}],
                 "value":["--quickPlayMultiplayer","${quick_play_multiplayer}"]}]}}"#,
        );
        assert_eq!(server_args(&modern, "mc.example.org", 25565), ["--quickPlayMultiplayer", "mc.example.org:25565"]);
        assert_eq!(server_args(&modern, "::1", 25570), ["--quickPlayMultiplayer", "[::1]:25570"]);
        let legacy = version(r#"{"id":"1.12.2","minecraftArguments":"--username ${auth_player_name}"}"#);
        assert_eq!(server_args(&legacy, "play.ua", 25570), ["--server", "play.ua", "--port", "25570"]);
    }

    fn game(json: &str) -> JavaGame {
        JavaGame {
            version: version(json),
            java: PathBuf::from("javaw.exe"),
            classpath: vec![PathBuf::from("lib.jar")],
            client_jar: PathBuf::from("client.jar"),
            natives_dir: PathBuf::from("natives"),
            assets: AssetsInfo { index_id: "17".into(), game_assets: PathBuf::from("assets") },
            mc: "1.20.1".into(),
            java_major: 17,
        }
    }

    fn args(paths: &Paths, game: &JavaGame, agent: Option<PathBuf>) -> Vec<String> {
        let request = LaunchRequest {
            instance_id: "pack",
            nickname: "Steve",
            ram_mb: 4096,
            gpu_preference: "auto",
            recommended_ram_mb: None,
            presence: None,
            server: None,
            lan_agent: agent,
        };
        let command = java_command(paths, Path::new("game"), game, &request).unwrap();
        command.as_std().get_args().map(|arg| arg.to_string_lossy().to_string()).collect()
    }

    /// Vanilla, Fabric і Forge (1.17+ з module path): `-javaagent` — серед JVM-аргументів, перед
    /// головним класом; без агента (налаштування вимкнено) — його немає зовсім.
    #[tokio::test]
    async fn lan_agent_goes_before_the_main_class_for_every_loader() {
        let root = std::env::temp_dir().join(format!("tp-launch-{}", crate::config::new_id()));
        let paths = Paths::build(root.clone(), root.clone());
        let agent = crate::lan_agent::ensure(&paths).await.expect("agent unpacked");
        let unpacked = std::fs::read(&agent).unwrap();

        let packs = [
            ("vanilla", r#"{"id":"1.20.1","mainClass":"net.minecraft.client.main.Main",
                "arguments":{"game":["--username","${auth_player_name}"],"jvm":["-cp","${classpath}"]}}"#),
            ("fabric", r#"{"id":"fabric-loader-0.16.10-1.20.1","mainClass":"net.fabricmc.loader.impl.launch.knot.KnotClient",
                "arguments":{"game":["--username","${auth_player_name}"],"jvm":["-DFabricMcEmu= net.minecraft.client.main.Main ","-cp","${classpath}"]}}"#),
            ("forge", r#"{"id":"1.20.1-forge-47.4.28","mainClass":"cpw.mods.bootstraplauncher.BootstrapLauncher",
                "arguments":{"game":["--launchTarget","forgeclient"],"jvm":["-p","${library_directory}/a.jar","--add-modules","ALL-MODULE-PATH",
                "--add-opens","java.base/java.util.jar=cpw.mods.securejarhandler","-cp","${classpath}"]}}"#),
            ("forge-1.12.2", r#"{"id":"1.12.2-forge-14.23.5.2860","mainClass":"net.minecraft.launchwrapper.Launch",
                "minecraftArguments":"--username ${auth_player_name} --tweakClass net.minecraftforge.fml.common.launcher.FMLTweaker"}"#),
        ];
        let mut checked = Vec::new();
        for (loader, json) in packs {
            let game = game(json);
            let main = game.version.main_class.clone().unwrap();
            let with = args(&paths, &game, Some(agent.clone()));
            let flag = crate::lan_agent::jvm_arg(&agent);
            let at = with.iter().position(|arg| *arg == flag);
            let main_at = with.iter().position(|arg| *arg == main);
            checked.push((loader, at.is_some() && at < main_at, with.iter().filter(|a| a.starts_with("-javaagent:")).count()));

            let without = args(&paths, &game, None);
            assert!(!without.iter().any(|arg| arg.starts_with("-javaagent:")), "{loader}: {without:?}");
            assert_eq!(without.len() + 1, with.len(), "{loader}");
        }
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(unpacked, crate::lan_agent::AGENT_JAR);
        for (loader, before_main, count) in checked {
            assert!(before_main, "{loader}: -javaagent must precede the main class");
            assert_eq!(count, 1, "{loader}");
        }
    }
}
