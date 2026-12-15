use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::AppHandle;
use tokio::process::Command;

use crate::constants::HORIZON_MINECRAFT_VERSION;
use crate::custom::{fetch_text, xml_versions, NeoVersions};
use crate::error::{fail, Context, Result};
use crate::events::status;
use crate::manifest::Manifest;
use crate::paths::Paths;
use crate::t;
use crate::util::{download_file, fetch_json, hide_window, noop, read_zip_text, Checksum};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LoaderKind {
    Vanilla,
    Fabric,
    Forge,
    NeoForge,
    Quilt,
    /// Horizon (Rust): нативний клієнт без Java, запускається через `horizon.rs`.
    Horizon,
}

impl LoaderKind {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_lowercase().as_str() {
            "" | "vanilla" => Ok(LoaderKind::Vanilla),
            "fabric" => Ok(LoaderKind::Fabric),
            "forge" => Ok(LoaderKind::Forge),
            "neoforge" | "neo-forge" | "neo_forge" => Ok(LoaderKind::NeoForge),
            "quilt" => Ok(LoaderKind::Quilt),
            "horizon" => Ok(LoaderKind::Horizon),
            other => fail(format!("невідомий завантажувач у маніфесті: {other}")),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            LoaderKind::Vanilla => "vanilla",
            LoaderKind::Fabric => "fabric",
            LoaderKind::Forge => "forge",
            LoaderKind::NeoForge => "neoforge",
            LoaderKind::Quilt => "quilt",
            LoaderKind::Horizon => "horizon",
        }
    }

    /// Чи запускається гра через Java (профіль версії, classpath, клієнтський .jar).
    pub fn needs_java(self) -> bool {
        self != LoaderKind::Horizon
    }
}

// ───────────────────────────── підтримувані версії гри ─────────────────────────────

/// Нова версія Minecraft має з'явитися в завантажувача швидко, але не ціною запитів
/// при кожному відкритті конструктора.
const GAMES_TTL_SECS: u64 = 60 * 60;

/// Версії Minecraft, які підтримує завантажувач, і коли їх отримано (Unix-час).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Games {
    at: u64,
    versions: Vec<String>,
}

#[derive(Deserialize)]
struct MetaGame {
    version: String,
}

/// Версія Minecraft за версією NeoForge — обернене до `custom::neoforge_prefix`:
/// 21.1.5 → 1.21.1, 21.0.3 → 1.21, 26.1.0.19 → 26.1, 26.1.2.7 → 26.1.2.
fn neoforge_game(version: &str) -> Option<String> {
    if version.contains('+') {
        return None;
    }
    let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
    let (major, minor) = (parts.next()??, parts.next()??);
    match major {
        20..=25 if minor == 0 => Some(format!("1.{major}")),
        20..=25 => Some(format!("1.{major}.{minor}")),
        26.. => match parts.next()?? {
            0 => Some(format!("{major}.{minor}")),
            patch => Some(format!("{major}.{minor}.{patch}")),
        },
        _ => None,
    }
}

async fn fetch_games(client: &Client, kind: LoaderKind) -> Result<Vec<String>> {
    let mut games: Vec<String> = match kind {
        LoaderKind::Fabric | LoaderKind::Quilt => {
            let url = if kind == LoaderKind::Quilt {
                "https://meta.quiltmc.org/v3/versions/game"
            } else {
                "https://meta.fabricmc.net/v2/versions/game"
            };
            let list: Vec<MetaGame> = fetch_json(client, url).await?;
            list.into_iter().map(|game| game.version).collect()
        }
        LoaderKind::Forge => {
            let url = "https://maven.minecraftforge.net/net/minecraftforge/forge/maven-metadata.xml";
            xml_versions(&fetch_text(client, url).await?)
                .iter()
                .filter_map(|version| version.split_once('-').map(|(game, _)| game.to_string()))
                .collect()
        }
        LoaderKind::NeoForge => {
            let url = "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";
            let list: NeoVersions = fetch_json(client, url).await?;
            // Для 1.20.1 NeoForge виходив під окремим артефактом `forge`.
            let legacy = std::iter::once("1.20.1".to_string());
            legacy.chain(list.versions.iter().filter_map(|version| neoforge_game(version))).collect()
        }
        LoaderKind::Vanilla | LoaderKind::Horizon => Vec::new(),
    };
    games.sort();
    games.dedup();
    if games.is_empty() {
        return fail("loader has no game versions");
    }
    Ok(games)
}

/// Які версії Minecraft підтримує кожен завантажувач (для фільтрів конструктора збірок). Дані —
/// з кешу на диску; застарілі оновлюються, а без мережі діють далі. Завантажувача без жодних
/// даних у відповіді немає: інтерфейс тоді його не відсіює. Vanilla працює з будь-якою версією.
pub async fn supported_games(client: &Client, cache: &Path) -> BTreeMap<String, Vec<String>> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let cached: BTreeMap<String, Games> = tokio::fs::read_to_string(cache)
        .await
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let kinds = [LoaderKind::Fabric, LoaderKind::Forge, LoaderKind::NeoForge, LoaderKind::Quilt];
    let loaded = futures_util::future::join_all(kinds.map(|kind| {
        let known = cached.get(kind.id()).filter(|games| !games.versions.is_empty()).cloned();
        async move {
            let fresh = known.as_ref().is_some_and(|games| now.saturating_sub(games.at) < GAMES_TTL_SECS);
            if fresh {
                return (kind, known, false);
            }
            match fetch_games(client, kind).await {
                Ok(versions) => (kind, Some(Games { at: now, versions }), true),
                Err(error) => {
                    eprintln!("{} game versions: {}", kind.id(), error.0);
                    (kind, known, false)
                }
            }
        }
    }))
    .await;

    let updated = loaded.iter().any(|(_, _, updated)| *updated);
    let games: BTreeMap<String, Games> =
        loaded.into_iter().filter_map(|(kind, games, _)| Some((kind.id().to_string(), games?))).collect();
    if updated {
        if let Some(parent) = cache.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        if let Ok(text) = serde_json::to_string(&games) {
            let _ = tokio::fs::write(cache, text).await;
        }
    }
    let mut out: BTreeMap<String, Vec<String>> = games.into_iter().map(|(loader, games)| (loader, games.versions)).collect();
    out.insert(LoaderKind::Horizon.id().to_string(), vec![HORIZON_MINECRAFT_VERSION.to_string()]);
    out
}

pub async fn prepare_loader(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    manifest: &Manifest,
    java: &Path,
) -> Result<String> {
    let kind = LoaderKind::parse(&manifest.loader.kind)?;
    let mc = manifest.minecraft_version.trim();
    let loader_version = manifest.loader.version.trim();

    if kind == LoaderKind::Vanilla {
        return Ok(mc.to_string());
    }
    if loader_version.is_empty() {
        return fail("у маніфесті не вказано версію завантажувача");
    }
    if !kind.needs_java() {
        return fail("Horizon не має профілю Java-версії");
    }

    match kind {
        LoaderKind::Fabric | LoaderKind::Quilt => {
            prepare_fabric_like(app, client, paths, kind, mc, loader_version).await
        }
        _ => prepare_forge_like(app, client, paths, kind, mc, loader_version, java).await,
    }
}

/// Fabric і Quilt: профіль версії готовий на їхньому meta-сервері, інсталятор не потрібен.
async fn prepare_fabric_like(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    kind: LoaderKind,
    mc: &str,
    loader_version: &str,
) -> Result<String> {
    let (id, url, label) = if kind == LoaderKind::Quilt {
        (
            format!("quilt-loader-{loader_version}-{mc}"),
            format!("https://meta.quiltmc.org/v3/versions/loader/{mc}/{loader_version}/profile/json"),
            "Quilt",
        )
    } else {
        (
            format!("fabric-loader-{loader_version}-{mc}"),
            format!("https://meta.fabricmc.net/v2/versions/loader/{mc}/{loader_version}/profile/json"),
            "Fabric",
        )
    };
    let json_path = paths.version_json(&id);
    if !json_path.is_file() {
        status(
            app,
            &t!(
                "Встановлення {} {}…",
                "Installing {} {}…",
                label,
                loader_version
            ),
        );
        download_file(client, &url, &json_path, &Checksum::None, &noop).await?;
    }
    Ok(id)
}

fn installer_url(kind: LoaderKind, mc: &str, loader_version: &str) -> String {
    match kind {
        LoaderKind::NeoForge => {
            if mc == "1.20.1" {
                format!(
                    "https://maven.neoforged.net/releases/net/neoforged/forge/{mc}-{loader_version}/forge-{mc}-{loader_version}-installer.jar"
                )
            } else {
                format!(
                    "https://maven.neoforged.net/releases/net/neoforged/neoforge/{loader_version}/neoforge-{loader_version}-installer.jar"
                )
            }
        }
        _ => format!(
            "https://maven.minecraftforge.net/net/minecraftforge/forge/{mc}-{loader_version}/forge-{mc}-{loader_version}-installer.jar"
        ),
    }
}

fn installer_version_id(installer: &Path) -> Result<String> {
    if let Some(text) = read_zip_text(installer, "version.json")? {
        let value: Value = serde_json::from_str(&text)?;
        if let Some(id) = value.get("id").and_then(|v| v.as_str()) {
            return Ok(id.to_string());
        }
    }
    if let Some(text) = read_zip_text(installer, "install_profile.json")? {
        let value: Value = serde_json::from_str(&text)?;
        if let Some(id) = value.pointer("/versionInfo/id").and_then(|v| v.as_str()) {
            return Ok(id.to_string());
        }
    }
    fail("не вдалося визначити ідентифікатор версії в інсталяторі")
}

fn tail(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = chars.len().saturating_sub(limit);
    chars[start..].iter().collect()
}

async fn prepare_forge_like(
    app: &AppHandle,
    client: &Client,
    paths: &Paths,
    kind: LoaderKind,
    mc: &str,
    loader_version: &str,
    java: &Path,
) -> Result<String> {
    let label = if kind == LoaderKind::NeoForge {
        "neoforge"
    } else {
        "forge"
    };
    let marker = paths
        .cache
        .join(format!("loader-{label}-{mc}-{loader_version}.id"));
    if let Ok(saved) = tokio::fs::read_to_string(&marker).await {
        let id = saved.trim().to_string();
        if !id.is_empty() && paths.version_json(&id).is_file() {
            status(app, &t!("{} вже встановлено", "{} is already installed", id));
            return Ok(id);
        }
    }

    tokio::fs::create_dir_all(&paths.cache).await?;
    let installer = paths
        .cache
        .join(format!("{label}-{mc}-{loader_version}-installer.jar"));
    if !installer.is_file() {
        status(
            app,
            &t!(
                "Завантаження інсталятора {}…",
                "Downloading {} installer…",
                label
            ),
        );
        let url = installer_url(kind, mc, loader_version);
        download_file(client, &url, &installer, &Checksum::None, &noop).await?;
    }

    let profiles = paths.mc.join("launcher_profiles.json");
    if !profiles.exists() {
        tokio::fs::write(&profiles, r#"{"profiles":{},"settings":{},"version":3}"#).await?;
    }

    status(
        app,
        &t!(
            "Встановлення {} (це може тривати кілька хвилин)…",
            "Installing {} (this may take a few minutes)…",
            label
        ),
    );
    let mut command = Command::new(java);
    command
        .arg("-jar")
        .arg(&installer)
        .arg("--installClient")
        .arg(&paths.mc)
        .current_dir(&paths.mc)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_window(&mut command);
    let output = command
        .output()
        .await
        .ctx("не вдалося запустити інсталятор")?;
    if !output.status.success() {
        let _ = tokio::fs::remove_file(&installer).await;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return fail(format!(
            "інсталятор {label} завершився з помилкою: {}",
            tail(&format!("{stdout}\n{stderr}"), 900)
        ));
    }

    let id = installer_version_id(&installer)?;
    if !paths.version_json(&id).is_file() {
        return fail(format!("інсталятор не створив версію {id}"));
    }
    tokio::fs::write(&marker, &id).await?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom::neoforge_prefix;

    #[test]
    fn neoforge_versions_map_to_the_game_and_back() {
        for (version, game) in [
            ("20.2.3-beta", "1.20.2"),
            ("21.0.167", "1.21"),
            ("21.1.268", "1.21.1"),
            ("21.10.64", "1.21.10"),
            ("26.1.0.19-beta", "26.1"),
            ("26.1.2.130", "26.1.2"),
            ("26.3.0.119", "26.3"),
        ] {
            assert_eq!(neoforge_game(version).as_deref(), Some(game));
            assert!(version.starts_with(&neoforge_prefix(game)), "{version} {game}");
        }
        // Збірки для 26.1.2 не потрапляють у список 26.1.
        assert!(!"26.1.2.130".starts_with(&neoforge_prefix("26.1")));
        for other in ["0.25w14craftmine.3-beta", "26.1.0.0-alpha.1+snapshot-1", "", "x"] {
            assert_eq!(neoforge_game(other), None, "{other}");
        }
    }

    #[tokio::test]
    async fn supported_games_come_from_fresh_cache_without_requests() {
        let dir = std::env::temp_dir().join(format!("terrapolis-games-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cache = dir.join("loader-games.json");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let games: BTreeMap<&str, Games> = ["fabric", "forge", "neoforge", "quilt"]
            .map(|loader| (loader, Games { at: now, versions: vec![format!("{loader}-game")] }))
            .into();
        std::fs::write(&cache, serde_json::to_string(&games).unwrap()).unwrap();

        let map = supported_games(&Client::new(), &cache).await;
        assert_eq!(map["fabric"], ["fabric-game"]);
        assert_eq!(map["quilt"], ["quilt-game"]);
        assert_eq!(map["horizon"], [HORIZON_MINECRAFT_VERSION]);
        assert!(!map.contains_key("vanilla"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
