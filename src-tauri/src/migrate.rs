//! Перенесення збірок з інших лаунчерів: TLauncher / офіційний клієнт (`.minecraft`),
//! Prism Launcher, CurseForge App, Modrinth App.
//!
//! Сканування лише читає файли. Імпорт копіює (ніколи не переносить і не змінює) моди,
//! налаштування, ресурс-паки, шейдери й — за бажанням — світи в нову ізольовану збірку
//! Terrapolis. Символьні посилання й точки з'єднання не відкриваються, а кожен відносний
//! шлях перевіряється так само, як шляхи з архівів готових збірок.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::inspector::{self, JarRead, Platform};
use crate::modpack::safe_pack_path;

/// Що копіюється зі збірки іншого лаунчера (світи — лише за згодою гравця).
pub const COPY_DIRS: [&str; 7] = ["mods", "config", "defaultconfigs", "kubejs", "resourcepacks", "shaderpacks", "scripts"];
pub const COPY_FILES: [&str; 3] = ["options.txt", "servers.dat", "optionsof.txt"];
const MAX_DEPTH: usize = 16;
const MAX_FILES: usize = 60_000;

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// `tlauncher` | `minecraft` | `prism` | `curseforge` | `modrinth` | `folder`
    pub source: String,
    pub name: String,
    /// Папка гри (де лежать mods/, saves/…).
    pub path: String,
    pub minecraft_version: String,
    /// `vanilla` | `fabric` | `forge` | `neoforge` | `quilt` (порожньо — не визначено).
    pub loader: String,
    pub loader_version: String,
    pub mods: usize,
    pub worlds: usize,
    pub size_bytes: u64,
}

// ───────────────────────────── допоміжне ─────────────────────────────

fn read_json(path: &Path) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false)
}

fn count_entries(dir: &Path, filter: impl Fn(&std::fs::DirEntry) -> bool) -> usize {
    std::fs::read_dir(dir).map(|e| e.flatten().filter(|e| filter(e)).count()).unwrap_or(0)
}

fn jar_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir.join("mods")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar")))
        .collect()
}

/// Обсяг того, що буде скопійовано (без світів — їх рахує окремий лічильник).
fn copy_size(dir: &Path, with_saves: bool) -> u64 {
    let mut files = Vec::new();
    collect(dir, with_saves, &mut files);
    files.iter().map(|(_, _, size)| size).sum()
}

/// Завантажувач за самими модами (коли лаунчер-джерело його не записав).
fn guess_loader(dir: &Path) -> String {
    let mut votes: [usize; 4] = [0; 4];
    for jar in jar_files(dir).iter().take(60) {
        if let JarRead::Meta(meta) = inspector::read_jar(jar) {
            for platform in meta.platforms {
                let slot = match platform {
                    Platform::Fabric => 0,
                    Platform::Quilt => 1,
                    Platform::Forge | Platform::ForgeLike | Platform::LegacyForge => 2,
                    Platform::NeoForge => 3,
                };
                votes[slot] += 1;
            }
        }
    }
    let names = ["fabric", "quilt", "forge", "neoforge"];
    match votes.iter().enumerate().max_by_key(|(_, v)| **v) {
        Some((index, votes)) if *votes > 0 => names[index].to_string(),
        _ if dir.join("mods").is_dir() => String::new(),
        _ => "vanilla".to_string(),
    }
}

/// Версія гри з останнього журналу: «Loading Minecraft 1.20.1 with Fabric Loader 0.15.11»,
/// «--fml.mcVersion, 1.20.1», «Setting user: …» не підходить. Порожньо — не знайдено.
pub fn version_from_log(text: &str) -> String {
    for marker in ["Loading Minecraft ", "--fml.mcVersion, ", "Minecraft Version: ", "minecraft version "] {
        if let Some(index) = text.find(marker) {
            let rest = &text[index + marker.len()..];
            let version: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect();
            if version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return version.trim_end_matches(['.', '-']).to_string();
            }
        }
    }
    String::new()
}

/// Перші 64 КБ `logs/latest.log` — версія гри пишеться на самому початку.
fn version_from_logs(dir: &Path) -> String {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(dir.join("logs").join("latest.log")) else {
        return String::new();
    };
    let mut buffer = Vec::new();
    let _ = file.take(64 * 1024).read_to_end(&mut buffer);
    version_from_log(&String::from_utf8_lossy(&buffer))
}

fn finish(mut found: Found, dir: &Path) -> Found {
    found.path = dir.to_string_lossy().to_string();
    found.mods = jar_files(dir).len();
    found.worlds = count_entries(&dir.join("saves"), |e| e.path().join("level.dat").is_file());
    found.size_bytes = copy_size(dir, false);
    if found.loader.is_empty() {
        found.loader = guess_loader(dir);
    }
    if found.minecraft_version.is_empty() {
        found.minecraft_version = version_from_logs(dir);
    }
    if found.name.trim().is_empty() {
        found.name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    }
    found
}

/// Збірка без модів і без світів — переносити нічого.
fn worth_listing(found: &Found) -> bool {
    found.mods > 0 || found.worlds > 0
}

// ───────────────────────────── лаунчери ─────────────────────────────

/// Prism / MultiMC: `instance.cfg` + `mmc-pack.json`, гра в `.minecraft/` або `minecraft/`.
pub fn read_prism(instance: &Path) -> Option<Found> {
    let cfg = std::fs::read_to_string(instance.join("instance.cfg")).ok()?;
    let name = cfg
        .lines()
        .find_map(|line| line.strip_prefix("name="))
        .unwrap_or("")
        .trim()
        .to_string();
    let mut found = Found { source: "prism".into(), name, ..Found::default() };
    if let Some(pack) = read_json(&instance.join("mmc-pack.json")) {
        for component in pack.get("components").and_then(Value::as_array).into_iter().flatten() {
            let uid = component.get("uid").and_then(Value::as_str).unwrap_or("");
            let version = component.get("version").and_then(Value::as_str).unwrap_or("").to_string();
            match uid {
                "net.minecraft" => found.minecraft_version = version,
                "net.fabricmc.fabric-loader" => (found.loader, found.loader_version) = ("fabric".into(), version),
                "org.quiltmc.quilt-loader" => (found.loader, found.loader_version) = ("quilt".into(), version),
                "net.minecraftforge" => (found.loader, found.loader_version) = ("forge".into(), version),
                "net.neoforged" => (found.loader, found.loader_version) = ("neoforge".into(), version),
                _ => {}
            }
        }
        if found.loader.is_empty() && !found.minecraft_version.is_empty() {
            found.loader = "vanilla".into();
        }
    }
    let game = [".minecraft", "minecraft"].iter().map(|d| instance.join(d)).find(|d| is_real_dir(d))?;
    Some(finish(found, &game))
}

/// CurseForge App: `minecraftinstance.json`, гра — сама папка збірки.
pub fn read_curseforge(instance: &Path) -> Option<Found> {
    let json = read_json(&instance.join("minecraftinstance.json"))?;
    let mut found = Found {
        source: "curseforge".into(),
        name: json.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
        minecraft_version: json.get("gameVersion").and_then(Value::as_str).unwrap_or("").to_string(),
        ..Found::default()
    };
    // baseModLoader.name: «forge-47.2.0», «fabric-0.15.11-1.20.1», «neoforge-21.1.77».
    let loader = json.get("baseModLoader").and_then(|l| l.get("name")).and_then(Value::as_str).unwrap_or("");
    if let Some((kind, rest)) = loader.split_once('-') {
        let kind = kind.to_ascii_lowercase();
        if ["forge", "fabric", "neoforge", "quilt"].contains(&kind.as_str()) {
            let version = match kind.as_str() {
                "fabric" | "quilt" => rest.rsplit_once('-').map(|(v, _)| v).unwrap_or(rest),
                _ => rest,
            };
            found.loader = kind;
            found.loader_version = version.to_string();
        }
    } else if !found.minecraft_version.is_empty() {
        found.loader = "vanilla".into();
    }
    Some(finish(found, instance))
}

/// Modrinth App: `profile.json` старих версій (новіші тримають опис у базі — тоді вгадуємо).
pub fn read_modrinth(profile: &Path) -> Option<Found> {
    let mut found = Found { source: "modrinth".into(), ..Found::default() };
    if let Some(json) = read_json(&profile.join("profile.json")) {
        let meta = json.get("metadata").unwrap_or(&json);
        found.name = meta.get("name").and_then(Value::as_str).unwrap_or("").to_string();
        found.minecraft_version = meta.get("game_version").and_then(Value::as_str).unwrap_or("").to_string();
        found.loader = meta.get("loader").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        found.loader_version = meta
            .get("loader_version")
            .and_then(|v| v.get("id").or(Some(v)))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
    }
    Some(finish(found, profile))
}

/// `.minecraft/versions/<id>/<id>.json`: «1.20.1-forge-47.2.0», «fabric-loader-0.15.11-1.20.1».
pub fn parse_version_id(id: &str, inherits: &str) -> (String, String, String) {
    let lower = id.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("fabric-loader-") {
        if let Some((loader, mc)) = rest.split_once('-') {
            return (mc.to_string(), "fabric".into(), loader.to_string());
        }
    }
    if let Some(rest) = lower.strip_prefix("quilt-loader-") {
        if let Some((loader, mc)) = rest.split_once('-') {
            return (mc.to_string(), "quilt".into(), loader.to_string());
        }
    }
    if let Some(rest) = lower.strip_prefix("neoforge-") {
        return (inherits.to_string(), "neoforge".into(), rest.to_string());
    }
    if let Some((mc, loader)) = lower.split_once("-forge-") {
        return (mc.to_string(), "forge".into(), loader.to_string());
    }
    if let Some((mc, loader)) = lower.split_once("-forge") {
        // «1.12.2-forge1.12.2-14.23.5.2860» (старі інсталятори).
        let version = loader.rsplit('-').next().unwrap_or("").to_string();
        return (mc.to_string(), "forge".into(), version);
    }
    let mc = if inherits.is_empty() { id.to_string() } else { inherits.to_string() };
    let loader = if lower.contains("forge") { "forge" } else if lower.contains("fabric") { "fabric" } else { "" };
    (mc, loader.to_string(), String::new())
}

/// TLauncher зберігає збірки з окремою папкою гри у `versions/<id>/`; офіційний клієнт —
/// спільна `.minecraft`.
fn scan_dot_minecraft(root: &Path, out: &mut Vec<Found>) {
    let tlauncher = root.join("TlauncherProfiles.json").is_file() || root.join("tlauncher_profiles.json").is_file();
    if let Ok(entries) = std::fs::read_dir(root.join("versions")) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !is_real_dir(&dir) || !(dir.join("mods").is_dir() || dir.join("saves").is_dir()) {
                continue;
            }
            let id = entry.file_name().to_string_lossy().to_string();
            let json = read_json(&dir.join(format!("{id}.json")));
            let inherits = json
                .as_ref()
                .and_then(|j| j.get("inheritsFrom").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let (mc, loader, loader_version) = parse_version_id(&id, &inherits);
            let found = finish(
                Found {
                    source: "tlauncher".into(),
                    name: id,
                    minecraft_version: mc,
                    loader,
                    loader_version,
                    ..Found::default()
                },
                &dir,
            );
            if worth_listing(&found) {
                out.push(found);
            }
        }
    }
    let shared = finish(
        Found { source: if tlauncher { "tlauncher" } else { "minecraft" }.into(), name: ".minecraft".into(), ..Found::default() },
        root,
    );
    if worth_listing(&shared) {
        out.push(shared);
    }
}

fn scan_children(root: &Path, read: fn(&Path) -> Option<Found>, out: &mut Vec<Found>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_real_dir(&path) {
            if let Some(found) = read(&path).filter(worth_listing) {
                out.push(found);
            }
        }
    }
}

/// Типові папки інших лаунчерів на Windows.
pub fn default_roots() -> Vec<(&'static str, PathBuf)> {
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let mut out = Vec::new();
    if let Some(appdata) = &appdata {
        out.push(("minecraft", appdata.join(".minecraft")));
        out.push(("prism", appdata.join("PrismLauncher").join("instances")));
        out.push(("prism", appdata.join("MultiMC").join("instances")));
        out.push(("modrinth", appdata.join("ModrinthApp").join("profiles")));
        out.push(("modrinth", appdata.join("com.modrinth.theseus").join("profiles")));
    }
    if let Some(home) = &home {
        out.push(("curseforge", home.join("curseforge").join("minecraft").join("Instances")));
    }
    out
}

/// Сканує типові папки (блокуюча функція — викликати через `spawn_blocking`).
pub fn scan(roots: &[(&str, PathBuf)]) -> Vec<Found> {
    let mut out = Vec::new();
    for (kind, root) in roots {
        if !is_real_dir(root) {
            continue;
        }
        match *kind {
            "minecraft" => scan_dot_minecraft(root, &mut out),
            "prism" => scan_children(root, read_prism, &mut out),
            "curseforge" => scan_children(root, read_curseforge, &mut out),
            "modrinth" => scan_children(root, read_modrinth, &mut out),
            _ => {}
        }
    }
    out
}

/// Довільна папка, яку гравець обрав сам: пробуємо відомі формати, інакше — як папку гри.
pub fn inspect_folder(dir: &Path) -> Option<Found> {
    if !is_real_dir(dir) {
        return None;
    }
    read_prism(dir)
        .or_else(|| dir.join("minecraftinstance.json").is_file().then(|| read_curseforge(dir)).flatten())
        .or_else(|| {
            let found = finish(Found { source: "folder".into(), ..Found::default() }, dir);
            Some(found)
        })
}

// ───────────────────────────── копіювання ─────────────────────────────

fn walk(base: &Path, dir: &Path, depth: usize, out: &mut Vec<(PathBuf, PathBuf, u64)>) {
    if depth > MAX_DEPTH || out.len() >= MAX_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        // Символьні посилання й точки з'єднання не відкриваємо: вони можуть вести за межі збірки.
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            walk(base, &path, depth + 1, out);
        } else if kind.is_file() {
            let Ok(relative) = path.strip_prefix(base) else {
                continue;
            };
            let text = relative.to_string_lossy().replace('\\', "/");
            let Some(safe) = safe_pack_path(&text) else {
                continue;
            };
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            out.push((path, safe, size));
        }
    }
}

/// Файли для перенесення: (джерело, безпечний відносний шлях, розмір).
fn collect(dir: &Path, with_saves: bool, out: &mut Vec<(PathBuf, PathBuf, u64)>) {
    let dirs = COPY_DIRS.iter().copied().chain(with_saves.then_some("saves"));
    for name in dirs {
        let source = dir.join(name);
        if is_real_dir(&source) {
            walk(dir, &source, 1, out);
        }
    }
    for name in COPY_FILES {
        let path = dir.join(name);
        let regular = std::fs::symlink_metadata(&path).map(|m| m.is_file()).unwrap_or(false);
        if regular {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            out.push((path, PathBuf::from(name), size));
        }
    }
}

/// Копіює вміст збірки в нову папку. Джерело лише читається. Повертає кількість файлів.
pub fn copy_into(source: &Path, target: &Path, with_saves: bool) -> crate::error::Result<usize> {
    if !is_real_dir(source) {
        return crate::error::fail(crate::i18n::tr("Папку збірки не знайдено", "The modpack folder was not found"));
    }
    let mut files = Vec::new();
    collect(source, with_saves, &mut files);
    let mut copied = 0;
    for (from, relative, _) in files {
        let to = target.join(&relative);
        if !to.starts_with(target) {
            continue;
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&from, &to)?;
        copied += 1;
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tp-migrate-{}", crate::config::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn reads_prism_curseforge_and_tlauncher_layouts() {
        let root = temp();
        let prism = root.join("prism/Better");
        write(&prism.join("instance.cfg"), "InstanceType=OneSix\nname=Better MC\n");
        write(
            &prism.join("mmc-pack.json"),
            r#"{"components":[{"uid":"net.minecraft","version":"1.20.1"},{"uid":"net.fabricmc.fabric-loader","version":"0.15.11"}]}"#,
        );
        write(&prism.join(".minecraft/mods/a.jar"), "x");
        write(&prism.join(".minecraft/saves/World/level.dat"), "x");
        let found = read_prism(&prism).unwrap();
        assert_eq!(
            (found.name.as_str(), found.minecraft_version.as_str(), found.loader.as_str(), found.loader_version.as_str()),
            ("Better MC", "1.20.1", "fabric", "0.15.11")
        );
        assert_eq!((found.mods, found.worlds), (1, 1));

        let cf = root.join("cf/RLCraft");
        write(&cf.join("minecraftinstance.json"), r#"{"name":"RLCraft","gameVersion":"1.12.2","baseModLoader":{"name":"forge-14.23.5.2860"}}"#);
        write(&cf.join("mods/b.jar"), "x");
        let found = read_curseforge(&cf).unwrap();
        assert_eq!((found.loader.as_str(), found.loader_version.as_str()), ("forge", "14.23.5.2860"));

        let dot = root.join(".minecraft");
        write(&dot.join("versions/1.20.1-forge-47.2.0/1.20.1-forge-47.2.0.json"), r#"{"inheritsFrom":"1.20.1"}"#);
        write(&dot.join("versions/1.20.1-forge-47.2.0/mods/c.jar"), "x");
        write(&dot.join("versions/1.21.1/1.21.1.json"), "{}");
        let list = scan(&[("minecraft", dot.clone())]);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(list.len(), 1, "a version without mods or worlds is not listed");
        assert_eq!((list[0].minecraft_version.as_str(), list[0].loader.as_str()), ("1.20.1", "forge"));
    }

    #[test]
    fn version_ids_and_logs() {
        assert_eq!(parse_version_id("fabric-loader-0.15.11-1.20.1", ""), ("1.20.1".into(), "fabric".into(), "0.15.11".into()));
        assert_eq!(parse_version_id("1.12.2-forge-14.23.5.2860", "1.12.2"), ("1.12.2".into(), "forge".into(), "14.23.5.2860".into()));
        assert_eq!(parse_version_id("neoforge-21.1.77", "1.21.1"), ("1.21.1".into(), "neoforge".into(), "21.1.77".into()));
        assert_eq!(parse_version_id("1.21.1", ""), ("1.21.1".into(), "".into(), "".into()));
        assert_eq!(version_from_log("[main/INFO]: Loading Minecraft 1.20.1 with Fabric Loader 0.15.11"), "1.20.1");
        assert_eq!(version_from_log("ModLauncher running: args [--fml.mcVersion, 1.20.1, --fml.forgeGroup"), "1.20.1");
        assert_eq!(version_from_log("nothing here"), "");
    }

    #[test]
    fn copy_keeps_the_source_and_skips_personal_or_unsafe_files() {
        let root = temp();
        let source = root.join("source");
        write(&source.join("mods/a.jar"), "jar");
        write(&source.join("config/a.toml"), "cfg");
        write(&source.join("saves/World/level.dat"), "world");
        write(&source.join("screenshots/s.png"), "png");
        write(&source.join("options.txt"), "opts");
        let target = root.join("target");
        let copied = copy_into(&source, &target, false).unwrap();
        let without_saves = (copied, target.join("saves").exists());
        let copied_with = copy_into(&source, &root.join("target2"), true).unwrap();
        let world = root.join("target2/saves/World/level.dat").is_file();
        let source_intact = source.join("mods/a.jar").is_file() && source.join("saves/World/level.dat").is_file();
        let screenshots = target.join("screenshots").exists();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(without_saves, (3, false));
        assert_eq!(copied_with, 4);
        assert!(world && source_intact && !screenshots);
    }
}
