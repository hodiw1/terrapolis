//! Готові набори модів для власних збірок:
//! * модулі конструктора («Оптимізація», «Інтерфейс», «Мапа», «Гра з друзями», «Шейдери»);
//! * майстер «Гра з другом» (тунель через інтернет, вхід без ліцензії, голосовий чат);
//! * пакетне оновлення модів із Modrinth за хешами файлів (зі списком змін від авторів).
//!
//! Кожна «група» — це альтернативи на випадок, коли мода немає для потрібної версії гри
//! чи завантажувача (Sodium → Embeddium, Iris → Oculus): ставиться перша сумісна.

use std::collections::HashMap;
use std::path::Path;

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::custom::CustomSpec;
use crate::error::Result;
use crate::mods::{ContentKind, Target};
use crate::paths::Paths;
use crate::util::{verify_file, Checksum};

/// Група альтернатив: тип контенту й slug-и Modrinth у порядку спроб.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub kind: ContentKind,
    pub projects: Vec<&'static str>,
}

fn mods(projects: &[&'static str]) -> Group {
    Group { kind: ContentKind::Mod, projects: projects.to_vec() }
}

#[cfg(test)]
pub const MODULES: [&str; 5] = ["performance", "interface", "map", "friends", "shaders"];

/// Групи модуля конструктора. `None` — невідомий модуль.
pub fn module_groups(module: &str, minecraft_version: &str, loader: &str) -> Option<Vec<Group>> {
    Some(match module {
        "performance" => vec![
            mods(&["sodium", "embeddium"]),
            mods(&["lithium", "canary"]),
            mods(&["ferrite-core"]),
            mods(&["immediatelyfast"]),
        ],
        "interface" => vec![mods(&["jei", "emi"]), mods(&["jade"]), mods(&["appleskin"]), mods(&["mouse-tweaks"])],
        "map" => vec![mods(&["xaeros-minimap"]), mods(&["xaeros-world-map"])],
        "friends" => vec![mods(&["e4mc"]), lan_group(minecraft_version, loader)],
        "shaders" => vec![
            mods(&["iris", "oculus"]),
            Group { kind: ContentKind::Shader, projects: vec!["complementary-reimagined", "bsl-shaders"] },
        ],
        _ => return None,
    })
}

fn lan_group(minecraft_version: &str, loader: &str) -> Group {
    Group { kind: ContentKind::Mod, projects: lan_mod_projects(minecraft_version, loader) }
}

// ───────────────────────────── LAN-моди (модуль «Гра з друзями», майстер «Гра з другом») ─────────────────────────────
//
// У вікні створення збірки LAN-мода більше немає: online-mode «Відкрити для мережі» вимикає
// вбудований `crate::lan_agent` на будь-якій збірці. Моди лишаються як явний вибір у цих інструментах.

/// Моди для спільної гри по LAN з вимкненням online-mode (slug на Modrinth), у порядку спроб:
/// жоден не покриває все, тож ставиться перший, що має файл під версію гри й завантажувач.
/// `lan-server-properties` — Forge/NeoForge; `lan-properties` — Forge/NeoForge без бібліотек і Fabric
/// з Fabric API; `custom-lan` і `offlinelan` — Fabric/Quilt.
pub const LAN_MOD_PROJECTS: [&str; 4] = ["lan-server-properties", "lan-properties", "custom-lan", "offlinelan"];

/// Каскад для конкретної збірки. `lan-properties` пропускаємо там, де Modrinth пропонує файл,
/// який не запуститься: Forge 1.12 (потрібен Mixin, а в jar і залежностях його немає) та NeoForge
/// до 1.21.1 (jar вимагає NeoForge 21.1.200+).
pub fn lan_mod_projects(minecraft_version: &str, loader: &str) -> Vec<&'static str> {
    let mc = minecraft_version;
    let broken = match loader {
        "forge" => mc == "1.12" || mc.starts_with("1.12."),
        "neoforge" => mc == "1.21" || mc.starts_with("1.20."),
        _ => false,
    };
    LAN_MOD_PROJECTS
        .into_iter()
        .filter(|project| !(broken && *project == "lan-properties"))
        .collect()
}

/// Локальний LAN-мод для Minecraft 1.12.2 (Forge), якого немає на Modrinth.
const LAN_MOD_FILE: &str = "lanserverproperties-1.0.jar";
/// Копіюємо лише відомий файл: сусідня збірка могла прийти від друга чи з чужого архіву.
const LAN_MOD_SHA1: &str = "2afe8181d301fefffad17b06ef54b79ad8158a40";

/// `lanserverproperties-1.0.jar` — це Forge-мод для 1.12.2; в інших збірках він не запрацює.
fn lan_fallback_fits(minecraft_version: &str, loader: &str) -> bool {
    minecraft_version == "1.12.2" && loader == "forge"
}

/// Копія LAN-мода з `mods/` інших збірок (у debug-збірці — ще й з `manifest-builder/assets`).
async fn find_local_lan_mod(paths: &Paths) -> Option<std::path::PathBuf> {
    let mut candidates = Vec::new();
    if cfg!(debug_assertions) {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../manifest-builder/assets");
        candidates.push(assets.join(LAN_MOD_FILE));
    }
    if let Ok(mut entries) = tokio::fs::read_dir(&paths.instances).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            candidates.push(entry.path().join("mods").join(LAN_MOD_FILE));
        }
    }
    let checksum = Checksum::Sha1(LAN_MOD_SHA1.to_string());
    candidates.into_iter().find(|path| verify_file(path, &checksum))
}

/// Шлях без Modrinth: копіює локальний LAN-мод у збірку, якщо він їй підходить.
pub async fn copy_local_lan_mod(paths: &Paths, id: &str, spec: &CustomSpec) -> bool {
    if !lan_fallback_fits(&spec.minecraft_version, &spec.loader) {
        return false;
    }
    let Some(source) = find_local_lan_mod(paths).await else {
        return false;
    };
    let mods = paths.instance_dir(id).join("mods");
    tokio::fs::create_dir_all(&mods).await.is_ok()
        && tokio::fs::copy(source, mods.join(LAN_MOD_FILE)).await.is_ok()
}

/// «Гра з другом»: що поставити для обраних галочок.
pub fn coop_groups(internet: bool, offline_friend: bool, voice: bool, minecraft_version: &str, loader: &str) -> Vec<(&'static str, Group)> {
    let mut out = Vec::new();
    if internet {
        out.push(("internet", mods(&["e4mc"])));
    }
    if offline_friend {
        out.push(("offline", lan_group(minecraft_version, loader)));
    }
    if voice {
        out.push(("voice", mods(&["simple-voice-chat"])));
    }
    out
}

/// Ціль встановлення групи: моди — з фільтром за завантажувачем, шейдери — лише за версією.
pub fn target_for(group: &Group, minecraft_version: &str, loader: &str) -> Result<Target> {
    Target::content(group.kind, minecraft_version, loader)
}

// ───────────────────────────── оновлення модів ─────────────────────────────

#[derive(Deserialize, Clone, Debug)]
struct MrFile {
    url: String,
    filename: String,
    #[serde(default)]
    primary: bool,
}

#[derive(Deserialize, Clone, Debug)]
struct MrVersion {
    id: String,
    project_id: String,
    #[serde(default)]
    version_number: String,
    #[serde(default)]
    changelog: Option<String>,
    #[serde(default)]
    date_published: String,
    #[serde(default)]
    files: Vec<MrFile>,
}

#[derive(Deserialize)]
struct MrProject {
    id: String,
    title: String,
    #[serde(default)]
    icon_url: Option<String>,
}

/// Доступне оновлення одного мода.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ModUpdate {
    pub project_id: String,
    pub title: String,
    pub icon_url: Option<String>,
    /// Поточний файл у mods/.
    pub filename: String,
    pub current: String,
    pub latest: String,
    pub version_id: String,
    pub changelog: String,
    pub date: String,
}

const MAX_CHANGELOG: usize = 4000;

/// Необов'язкова відповідь: помилка мережі чи формату — порожнє значення.
async fn json_or_default<T: serde::de::DeserializeOwned + Default>(request: reqwest::RequestBuilder) -> T {
    match request.timeout(std::time::Duration::from_secs(20)).send().await.and_then(|r| r.error_for_status()) {
        Ok(response) => response.json().await.unwrap_or_default(),
        Err(_) => T::default(),
    }
}

/// Поточна версія з імені файлу, якщо лаунчер її не записав: «sodium-fabric-0.5.11+mc1.20.1.jar» → «0.5.11+mc1.20.1».
pub fn version_from_filename(filename: &str) -> String {
    let stem = filename.strip_suffix(".jar").unwrap_or(filename);
    stem.split(['-', '_'])
        .find(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()) && part.contains('.'))
        .unwrap_or("")
        .to_string()
}

/// Обрізає довгий changelog по межі рядка.
pub fn trim_changelog(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= MAX_CHANGELOG {
        return text.to_string();
    }
    let cut: String = text.chars().take(MAX_CHANGELOG).collect();
    let end = cut.rfind('\n').filter(|i| *i > MAX_CHANGELOG / 2).unwrap_or(cut.len());
    format!("{}\n…", cut[..end].trim_end())
}

/// Знаходить оновлення для `.jar` у mods/ (і доданих вручну — якщо Modrinth знає їхній хеш).
/// `known` — поточні номери версій із записів лаунчера (ім'я файлу → версія).
pub async fn check_updates(
    client: &Client,
    mods_dir: &Path,
    target: &Target,
    known: &HashMap<String, String>,
) -> Result<Vec<ModUpdate>> {
    let dir = mods_dir.to_path_buf();
    // SHA-1 усіх увімкнених .jar (блокуюче читання — в окремому потоці).
    let hashes: Vec<(String, String)> = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.to_ascii_lowercase().ends_with(".jar") || !entry.path().is_file() {
                continue;
            }
            if let Ok(Some(hash)) = crate::util::hash_file(&entry.path(), &Checksum::Sha1(String::new())) {
                out.push((hash, name));
            }
        }
        out
    })
    .await?;
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    let body = json!({
        "hashes": hashes.iter().map(|(h, _)| h).collect::<Vec<_>>(),
        "algorithm": "sha1",
        "loaders": target.loaders(),
        "game_versions": [target.minecraft_version],
    });
    let latest: HashMap<String, MrVersion> = client
        .post("https://api.modrinth.com/v2/version_files/update")
        .json(&body)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    // Поточні версії (за хешем) — щоб показати «було → стане».
    let current: HashMap<String, MrVersion> = json_or_default(
        client
            .post("https://api.modrinth.com/v2/version_files")
            .json(&json!({ "hashes": hashes.iter().map(|(h, _)| h).collect::<Vec<_>>(), "algorithm": "sha1" })),
    )
    .await;

    let mut updates: Vec<ModUpdate> = Vec::new();
    for (hash, filename) in &hashes {
        let Some(version) = latest.get(hash) else {
            continue;
        };
        let now = current.get(hash);
        if now.is_some_and(|v| v.id == version.id) {
            continue;
        }
        // Той самий файл (наприклад, Modrinth повернув версію, де лежить саме він).
        if version.files.iter().any(|f| f.filename.eq_ignore_ascii_case(filename)) {
            continue;
        }
        if !version.files.iter().any(|f| f.primary || version.files.len() == 1) || version.files.iter().all(|f| !f.url.starts_with("https://")) {
            continue;
        }
        let current_version = now
            .map(|v| v.version_number.clone())
            .or_else(|| known.get(&filename.to_ascii_lowercase()).cloned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| version_from_filename(filename));
        updates.push(ModUpdate {
            project_id: version.project_id.clone(),
            title: String::new(),
            icon_url: None,
            filename: filename.clone(),
            current: current_version,
            latest: version.version_number.clone(),
            version_id: version.id.clone(),
            changelog: trim_changelog(version.changelog.as_deref().unwrap_or("")),
            date: version.date_published.chars().take(10).collect(),
        });
    }
    if updates.is_empty() {
        return Ok(updates);
    }
    // Назви й іконки — одним запитом.
    let ids: Vec<&str> = updates.iter().map(|u| u.project_id.as_str()).collect();
    let projects: Vec<MrProject> = json_or_default(
        client
            .get("https://api.modrinth.com/v2/projects")
            .query(&[("ids", serde_json::to_string(&ids).unwrap_or_default())]),
    )
    .await;
    for update in &mut updates {
        if let Some(project) = projects.iter().find(|p| p.id == update.project_id) {
            update.title = project.title.clone();
            update.icon_url = project.icon_url.clone().filter(|u| u.starts_with("https://"));
        } else {
            update.title = update.filename.trim_end_matches(".jar").to_string();
        }
    }
    updates.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    Ok(updates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_module_has_groups_and_valid_slugs() {
        for module in MODULES {
            let groups = module_groups(module, "1.21.1", "fabric").expect(module);
            assert!(!groups.is_empty());
            for group in groups {
                assert!(!group.projects.is_empty(), "{module}");
                for project in group.projects {
                    assert!(crate::mods::check_api_id(project).is_ok(), "{project}");
                }
            }
        }
        assert!(module_groups("unknown", "1.21.1", "fabric").is_none());
        let shaders = module_groups("shaders", "1.20.1", "forge").unwrap();
        assert_eq!(shaders[1].kind, ContentKind::Shader);
    }

    #[test]
    fn coop_choices_map_to_groups() {
        let all = coop_groups(true, true, true, "1.20.1", "forge");
        let names: Vec<&str> = all.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, ["internet", "offline", "voice"]);
        assert_eq!(all[0].1.projects, ["e4mc"]);
        assert_eq!(all[2].1.projects, ["simple-voice-chat"]);
        assert_eq!(all[1].1.projects, lan_mod_projects("1.20.1", "forge"));
        assert!(coop_groups(false, false, false, "1.20.1", "forge").is_empty());
    }

    #[test]
    fn lan_properties_is_skipped_where_its_jar_cannot_load() {
        for project in LAN_MOD_PROJECTS {
            assert!(crate::mods::check_api_id(project).is_ok(), "{project}");
        }
        for (mc, loader) in [("1.12.2", "forge"), ("1.20.1", "neoforge"), ("1.20.4", "neoforge"), ("1.21", "neoforge")] {
            let projects = lan_mod_projects(mc, loader);
            assert_eq!(projects, ["lan-server-properties", "custom-lan", "offlinelan"], "{loader} {mc}");
        }
        for (mc, loader) in [("1.20.1", "forge"), ("1.21.8", "forge"), ("1.21.1", "neoforge"), ("1.21.4", "neoforge"), ("1.20.1", "fabric")] {
            assert_eq!(lan_mod_projects(mc, loader), LAN_MOD_PROJECTS, "{loader} {mc}");
        }
    }

    #[test]
    fn lan_fallback_is_only_for_forge_1_12_2() {
        assert!(lan_fallback_fits("1.12.2", "forge"));
        assert!(!lan_fallback_fits("1.12.2", "vanilla"));
        assert!(!lan_fallback_fits("1.20.1", "forge"));
        assert!(!lan_fallback_fits("1.21.1", "fabric"));
    }

    #[tokio::test]
    async fn lan_fallback_ignores_a_file_with_a_foreign_hash() {
        let root = std::env::temp_dir().join(format!("tp-lan-{}", crate::config::new_id()));
        let paths = Paths::build(root.clone(), root.clone());
        let mods = paths.instance_dir("other").join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join(LAN_MOD_FILE), b"not the real mod").unwrap();
        let found = find_local_lan_mod(&paths).await;
        let _ = std::fs::remove_dir_all(&root);
        assert!(found.is_none_or(|path| !path.starts_with(&root)));
    }

    #[test]
    fn versions_from_filenames_and_changelogs() {
        assert_eq!(version_from_filename("sodium-fabric-0.5.11+mc1.20.1.jar"), "0.5.11+mc1.20.1");
        assert_eq!(version_from_filename("jei-1.20.1-forge-15.2.0.27.jar"), "1.20.1");
        assert_eq!(version_from_filename("mod.jar"), "");
        let long = "line\n".repeat(2000);
        let cut = trim_changelog(&long);
        assert!(cut.chars().count() <= MAX_CHANGELOG + 2 && cut.ends_with('…'));
        assert_eq!(trim_changelog("  short  "), "short");
    }
}
