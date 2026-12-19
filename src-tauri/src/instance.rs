use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::paths::Paths;

/// Те, що лаунчер ніколи не видаляє і не перезаписує під час перевірки/ремонту:
/// налаштування гравця, світи, скріншоти, мітки карт.
pub const PROTECTED: [&str; 12] = [
    "options.txt",
    "optionsof.txt",
    "optionsshaders.txt",
    "saves",
    "screenshots",
    "xaero",
    "XaeroWaypoints",
    "XaeroWorldMap",
    "journeymap",
    "logs",
    "crash-reports",
    "CustomSkinLoader",
];

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct InstanceState {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub project: String,
    /// Версія збірки (з manifest.json), яку повністю встановлено.
    #[serde(default)]
    pub pack_version: String,
    #[serde(default)]
    pub installed: bool,
    /// path -> sha256, який лаунчер записав на диск. Для конфігів — щоб відрізнити
    /// "адмін оновив файл" від "гравець змінив файл".
    #[serde(default)]
    pub files: HashMap<String, String>,
    #[serde(default)]
    pub preset_applied: bool,
    /// Власний пресет графіки цієї збірки (`low` | `medium` | `high` | `ultra`);
    /// `None` — успадковує стандартний із налаштувань лаунчера.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphics_preset: Option<String>,
    /// Пресет змінили, поки гра була запущена (вона перезаписала б options.txt при виході):
    /// його буде застосовано перед наступним запуском.
    #[serde(default)]
    pub preset_pending: bool,
    /// Збірку видалено, але світи/скріншоти гравця залишено на диску.
    #[serde(default)]
    pub kept_personal: bool,
    /// «Я знаю, що роблю»: гравець дозволив власні моди й ресурс-паки в цій збірці проєкту.
    /// Pre-launch дебагер тоді не прибирає зайве й не питає (обов'язкові файли все одно звіряє).
    #[serde(default)]
    pub allow_extra_mods: bool,
}

/// Особисте гравця, яке можна залишити під час видалення збірки.
pub const PERSONAL: [&str; 10] = [
    "saves",
    "screenshots",
    "options.txt",
    "optionsof.txt",
    "optionsshaders.txt",
    "xaero",
    "XaeroWaypoints",
    "XaeroWorldMap",
    "journeymap",
    "schematics",
];

pub fn state_file(paths: &Paths, id: &str) -> PathBuf {
    paths.instance_meta(id).join("state.json")
}

pub fn manifest_cache(paths: &Paths, id: &str) -> PathBuf {
    paths.instance_meta(id).join("manifest.json")
}

pub fn game_log(paths: &Paths, id: &str) -> PathBuf {
    paths.instance_meta(id).join("game_output.log")
}

pub async fn load_state(paths: &Paths, id: &str) -> InstanceState {
    match tokio::fs::read_to_string(state_file(paths, id)).await {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => InstanceState::default(),
    }
}

pub async fn save_state(paths: &Paths, id: &str, state: &InstanceState) -> Result<()> {
    let meta = paths.instance_meta(id);
    tokio::fs::create_dir_all(&meta).await?;
    let temp = meta.join("state.json.tmp");
    tokio::fs::write(&temp, serde_json::to_string_pretty(state)?).await?;
    tokio::fs::rename(&temp, state_file(paths, id)).await?;
    Ok(())
}

pub async fn ensure_dirs(paths: &Paths, id: &str) -> Result<()> {
    let dir = paths.instance_dir(id);
    for child in [
        "mods",
        "config",
        "resourcepacks",
        "shaderpacks",
        ".launcher",
    ] {
        tokio::fs::create_dir_all(dir.join(child)).await?;
    }
    Ok(())
}

pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}

#[derive(Serialize, Clone, Debug)]
pub struct DiskInstance {
    pub id: String,
    pub name: String,
    pub project: String,
    pub pack_version: String,
    pub installed: bool,
    pub size_bytes: u64,
    pub kept_personal: bool,
}

/// Скільки місця займає збірка і скільки з цього — особисте гравця.
#[derive(Serialize, Clone, Debug, Default)]
pub struct DiskUsage {
    pub total_bytes: u64,
    pub saves_bytes: u64,
    pub saves_count: usize,
    pub screenshots_bytes: u64,
    pub screenshots_count: usize,
    pub personal_bytes: u64,
}

fn count_children(path: &Path, dirs: bool) -> usize {
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| {
                    entry
                        .file_type()
                        .map(|kind| if dirs { kind.is_dir() } else { kind.is_file() })
                        .unwrap_or(false)
                })
                .count()
        })
        .unwrap_or(0)
}

fn is_personal(name: &str) -> bool {
    PERSONAL.iter().any(|item| item.eq_ignore_ascii_case(name))
}

pub async fn disk_usage(paths: &Paths, id: &str) -> DiskUsage {
    let dir = paths.instance_dir(id);
    tokio::task::spawn_blocking(move || {
        let mut usage = DiskUsage {
            total_bytes: dir_size(&dir),
            saves_bytes: dir_size(&dir.join("saves")),
            saves_count: count_children(&dir.join("saves"), true),
            screenshots_bytes: dir_size(&dir.join("screenshots")),
            screenshots_count: count_children(&dir.join("screenshots"), false),
            personal_bytes: 0,
        };
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if is_personal(&entry.file_name().to_string_lossy()) {
                    let path = entry.path();
                    usage.personal_bytes += if path.is_dir() {
                        dir_size(&path)
                    } else {
                        entry.metadata().map(|m| m.len()).unwrap_or(0)
                    };
                }
            }
        }
        usage
    })
    .await
    .unwrap_or_default()
}

/// Видаляє все, крім світів, скріншотів і налаштувань гравця.
/// Наступне «Встановити» докачає збірку, а світи залишаться на місці.
pub async fn delete_keeping_personal(paths: &Paths, id: &str) -> Result<()> {
    let dir = paths.instance_dir(id);
    if !dir.exists() {
        return Ok(());
    }
    let previous = load_state(paths, id).await;
    let mut entries = tokio::fs::read_dir(&dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        if is_personal(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let path = entry.path();
        if entry.file_type().await?.is_dir() {
            tokio::fs::remove_dir_all(&path).await?;
        } else {
            tokio::fs::remove_file(&path).await?;
        }
    }
    let state = InstanceState {
        name: previous.name,
        project: previous.project,
        graphics_preset: previous.graphics_preset,
        kept_personal: true,
        ..InstanceState::default()
    };
    save_state(paths, id, &state).await
}

pub async fn list_on_disk(paths: &Paths) -> Vec<DiskInstance> {
    let mut out = Vec::new();
    let Ok(mut entries) = tokio::fs::read_dir(&paths.instances).await else {
        return out;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Ok(kind) = entry.file_type().await else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        if id.starts_with('.') {
            continue;
        }
        let state = load_state(paths, &id).await;
        let dir = entry.path();
        let size_bytes = tokio::task::spawn_blocking(move || dir_size(&dir))
            .await
            .unwrap_or(0);
        out.push(DiskInstance {
            name: if state.name.is_empty() {
                id.clone()
            } else {
                state.name.clone()
            },
            id,
            project: state.project,
            pack_version: state.pack_version,
            installed: state.installed,
            size_bytes,
            kept_personal: state.kept_personal && !state.installed,
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

pub async fn delete(paths: &Paths, id: &str) -> Result<()> {
    let dir = paths.instance_dir(id);
    if dir.exists() {
        tokio::fs::remove_dir_all(&dir).await?;
    }
    Ok(())
}

/// Пресет, який діє для збірки: власний, якщо він коректний, інакше стандартний із налаштувань
/// (а якщо й він зіпсований — `medium`).
pub fn effective_preset(state: &InstanceState, default: &str) -> String {
    let valid = |p: &str| crate::config::PRESETS.contains(&p);
    match state.graphics_preset.as_deref() {
        Some(own) if valid(own) => own.to_string(),
        _ if valid(default) => default.to_string(),
        _ => crate::constants::DEFAULT_PRESET.to_string(),
    }
}

/// Значення options.txt для пресетів графіки. Невідомі ключі Minecraft просто ігнорує,
/// тож набір підходить і для старих, і для нових версій.
pub fn preset_values(preset: &str) -> Vec<(&'static str, &'static str)> {
    match preset {
        "low" => vec![
            ("renderDistance", "6"),
            ("simulationDistance", "6"),
            ("graphicsMode", "0"),
            ("fancyGraphics", "false"),
            ("ao", "false"),
            ("renderClouds", "\"false\""),
            ("particles", "2"),
            ("entityShadows", "false"),
            ("biomeBlendRadius", "0"),
            ("mipmapLevels", "0"),
            ("entityDistanceScaling", "0.5"),
            ("maxFps", "60"),
        ],
        "high" => vec![
            ("renderDistance", "16"),
            ("simulationDistance", "10"),
            ("graphicsMode", "1"),
            ("fancyGraphics", "true"),
            ("ao", "true"),
            ("renderClouds", "\"true\""),
            ("particles", "0"),
            ("entityShadows", "true"),
            ("biomeBlendRadius", "2"),
            ("mipmapLevels", "4"),
            ("entityDistanceScaling", "1.0"),
            ("maxFps", "144"),
        ],
        "ultra" => vec![
            ("renderDistance", "24"),
            ("simulationDistance", "12"),
            ("graphicsMode", "2"),
            ("fancyGraphics", "true"),
            ("ao", "true"),
            ("renderClouds", "\"true\""),
            ("particles", "0"),
            ("entityShadows", "true"),
            ("biomeBlendRadius", "4"),
            ("mipmapLevels", "4"),
            ("entityDistanceScaling", "1.25"),
            ("maxFps", "260"),
        ],
        _ => vec![
            ("renderDistance", "10"),
            ("simulationDistance", "8"),
            ("graphicsMode", "1"),
            ("fancyGraphics", "true"),
            ("ao", "true"),
            ("renderClouds", "\"fast\""),
            ("particles", "1"),
            ("entityShadows", "true"),
            ("biomeBlendRadius", "1"),
            ("mipmapLevels", "2"),
            ("entityDistanceScaling", "1.0"),
            ("maxFps", "120"),
        ],
    }
}

/// Оновлює лише вказані ключі в options.txt, решту (гучність, клавіші, чутливість) не чіпає.
pub fn merge_options(dir: &Path, values: &[(&str, String)]) -> Result<()> {
    let path = dir.join("options.txt");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .map(|line| line.trim_end_matches('\r').to_string())
        .filter(|line| !line.is_empty())
        .collect();
    for (key, value) in values {
        let prefix = format!("{key}:");
        let replacement = format!("{key}:{value}");
        match lines.iter_mut().find(|line| line.starts_with(&prefix)) {
            Some(line) => *line = replacement,
            None => lines.push(replacement),
        }
    }
    std::fs::create_dir_all(dir)?;
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(&path, text)?;
    Ok(())
}

pub async fn apply_preset(paths: &Paths, id: &str, preset: &str) -> Result<()> {
    let dir = paths.instance_dir(id);
    let values: Vec<(&str, String)> = preset_values(preset)
        .into_iter()
        .map(|(k, v)| (k, v.to_string()))
        .collect();
    tokio::task::spawn_blocking(move || merge_options(&dir, &values)).await??;
    Ok(())
}

/// Результат зміни пресету збірки (для інтерфейсу).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct PresetChange {
    /// Власний пресет збірки; порожньо — успадковує стандартний.
    pub preset: String,
    /// Пресет, який діє для збірки зараз.
    pub effective: String,
    /// Значення вже записано в options.txt.
    pub applied: bool,
    /// Буде застосовано перед наступним запуском (гра запущена або збірку ще не встановлено).
    pub pending: bool,
}

/// Зберігає власний пресет збірки (`None` — успадкувати стандартний) і одразу застосовує
/// його до options.txt встановленої збірки. Якщо гра зараз запущена (вона перезапише
/// options.txt при виході) або збірку ще не встановлено — пресет застосується перед запуском.
pub async fn set_preset(
    paths: &Paths,
    id: &str,
    own: Option<String>,
    default: &str,
    game_running: bool,
) -> Result<PresetChange> {
    let mut state = load_state(paths, id).await;
    state.graphics_preset = own;
    let effective = effective_preset(&state, default);
    let can_apply = state.installed && !game_running && paths.instance_dir(id).is_dir();
    if can_apply {
        apply_preset(paths, id, &effective).await?;
        state.preset_applied = true;
        state.preset_pending = false;
    } else {
        state.preset_pending = true;
    }
    save_state(paths, id, &state).await?;
    Ok(PresetChange {
        preset: state.graphics_preset.clone().unwrap_or_default(),
        effective,
        applied: can_apply,
        pending: state.preset_pending,
    })
}

/// Перед стартом гри: новий options.txt отримує пресет збірки й мову гри; пресет, змінений,
/// поки гра була запущена (чи до встановлення), застосовується зараз. Інакше options.txt
/// не чіпаємо — гравець керує налаштуваннями в самій грі.
pub async fn prepare_options(paths: &Paths, id: &str, default_preset: &str, game_lang: &str) -> Result<()> {
    let fresh = !paths.instance_dir(id).join("options.txt").exists();
    let mut state = load_state(paths, id).await;
    if !fresh && !state.preset_pending {
        return Ok(());
    }
    apply_preset(paths, id, &effective_preset(&state, default_preset)).await?;
    if fresh {
        apply_lang(paths, id, game_lang).await?;
    }
    state.preset_applied = true;
    state.preset_pending = false;
    save_state(paths, id, &state).await
}

pub async fn apply_lang(paths: &Paths, id: &str, lang: &str) -> Result<()> {
    let dir = paths.instance_dir(id);
    let values = vec![("lang", lang.to_string())];
    tokio::task::spawn_blocking(move || merge_options(&dir, &values)).await??;
    Ok(())
}

pub fn tail_text(path: &Path, max_bytes: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let length = file.metadata().map(|m| m.len()).unwrap_or(0);
    if length > max_bytes {
        let _ = file.seek(SeekFrom::Start(length - max_bytes));
    }
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).to_string()
}

pub fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(count);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths() -> (PathBuf, Paths) {
        let root = std::env::temp_dir().join(format!("tp-preset-{}-{}", std::process::id(), crate::config::new_id()));
        (root.clone(), Paths::build(root.clone(), root))
    }

    async fn installed(paths: &Paths, id: &str) {
        std::fs::create_dir_all(paths.instance_dir(id)).unwrap();
        let state = InstanceState { name: id.into(), installed: true, ..InstanceState::default() };
        save_state(paths, id, &state).await.unwrap();
    }

    fn option(paths: &Paths, id: &str, key: &str) -> Option<String> {
        let text = std::fs::read_to_string(paths.instance_dir(id).join("options.txt")).ok()?;
        text.lines().find_map(|l| l.strip_prefix(&format!("{key}:")).map(str::to_string))
    }

    #[test]
    fn own_preset_wins_over_the_default() {
        let mut state = InstanceState::default();
        assert_eq!(effective_preset(&state, "high"), "high");
        assert_eq!(effective_preset(&state, "broken"), "medium");
        state.graphics_preset = Some("ultra".into());
        assert_eq!(effective_preset(&state, "low"), "ultra");
        state.graphics_preset = Some("rtx-on".into());
        assert_eq!(effective_preset(&state, "low"), "low");
        // Старий state.json без поля читається, а збірка без власного пресету його не пише.
        let old: InstanceState = serde_json::from_str(r#"{"name":"pack","installed":true,"preset_applied":true}"#).unwrap();
        assert_eq!(old.graphics_preset, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("graphics_preset"));
    }

    #[tokio::test]
    async fn each_instance_keeps_its_own_preset() {
        let (root, paths) = temp_paths();
        installed(&paths, "alpha").await;
        installed(&paths, "beta").await;
        // Гравець налаштував гучність і чутливість — пресет їх не чіпає.
        std::fs::write(paths.instance_dir("alpha").join("options.txt"), "soundCategory_master:0.3\nmouseSensitivity:0.8\nrenderDistance:12\n").unwrap();

        let a = set_preset(&paths, "alpha", Some("low".into()), "medium", false).await.unwrap();
        let b = set_preset(&paths, "beta", Some("ultra".into()), "medium", false).await.unwrap();
        assert_eq!((a.preset.as_str(), a.effective.as_str(), a.applied), ("low", "low", true));
        assert_eq!((b.preset.as_str(), b.effective.as_str(), b.applied), ("ultra", "ultra", true));
        assert_eq!(option(&paths, "alpha", "renderDistance").as_deref(), Some("6"));
        assert_eq!(option(&paths, "beta", "renderDistance").as_deref(), Some("24"));
        assert_eq!(option(&paths, "alpha", "soundCategory_master").as_deref(), Some("0.3"));
        assert_eq!(option(&paths, "alpha", "mouseSensitivity").as_deref(), Some("0.8"));

        // Збережено окремо для кожної збірки.
        assert_eq!(load_state(&paths, "alpha").await.graphics_preset.as_deref(), Some("low"));
        assert_eq!(load_state(&paths, "beta").await.graphics_preset.as_deref(), Some("ultra"));

        // Скидання — збірка знову успадковує стандартний пресет.
        let reset = set_preset(&paths, "beta", None, "high", false).await.unwrap();
        assert_eq!((reset.preset.as_str(), reset.effective.as_str()), ("", "high"));
        assert_eq!(option(&paths, "beta", "renderDistance").as_deref(), Some("16"));
        assert_eq!(load_state(&paths, "alpha").await.graphics_preset.as_deref(), Some("low"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn preset_changed_while_running_is_applied_before_next_launch() {
        let (root, paths) = temp_paths();
        installed(&paths, "pack").await;
        std::fs::write(paths.instance_dir("pack").join("options.txt"), "renderDistance:12\nlang:en_us\n").unwrap();

        let change = set_preset(&paths, "pack", Some("ultra".into()), "medium", true).await.unwrap();
        assert!(!change.applied && change.pending);
        assert_eq!(option(&paths, "pack", "renderDistance").as_deref(), Some("12"));

        prepare_options(&paths, "pack", "medium", "uk_ua").await.unwrap();
        assert_eq!(option(&paths, "pack", "renderDistance").as_deref(), Some("24"));
        // Мова гри в наявному options.txt не змінюється.
        assert_eq!(option(&paths, "pack", "lang").as_deref(), Some("en_us"));
        assert!(!load_state(&paths, "pack").await.preset_pending);

        // Далі лаунчер не перезаписує налаштування, змінені в самій грі.
        std::fs::write(paths.instance_dir("pack").join("options.txt"), "renderDistance:9\n").unwrap();
        prepare_options(&paths, "pack", "medium", "uk_ua").await.unwrap();
        assert_eq!(option(&paths, "pack", "renderDistance").as_deref(), Some("9"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn fresh_instance_gets_its_own_preset_and_language() {
        let (root, paths) = temp_paths();
        let change = set_preset(&paths, "new", Some("low".into()), "high", false).await.unwrap();
        assert!(!change.applied && change.pending);
        std::fs::create_dir_all(paths.instance_dir("new")).unwrap();
        prepare_options(&paths, "new", "high", "uk_ua").await.unwrap();
        assert_eq!(option(&paths, "new", "renderDistance").as_deref(), Some("6"));
        assert_eq!(option(&paths, "new", "lang").as_deref(), Some("uk_ua"));
        let _ = std::fs::remove_dir_all(root);
    }
}
