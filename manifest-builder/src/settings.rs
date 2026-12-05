//! Локальні налаштування автора на його ПК (поза будь-яким репозиторієм):
//! GitHub-токен і недавні репозиторії збірок.
//!
//! Windows: `%APPDATA%\Terrapolis Manifest Builder\settings.json` (папка профілю доступна лише
//! цьому користувачу). Інші системи: `$XDG_CONFIG_HOME/terrapolis-manifest-builder/` або
//! `~/.config/terrapolis-manifest-builder/`. `MB_CONFIG_DIR` перевизначає шлях (тести).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

const FILE: &str = "settings.json";
/// Старе місце токена — у корені репозиторію збірок.
pub const LEGACY_TOKEN: &str = ".admin-token";
const RECENT_LIMIT: usize = 8;

#[derive(Serialize, Deserialize, Default, Clone)]
struct Settings {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    token: String,
    /// Недавні репозиторії збірок (абсолютні шляхи), найсвіжіший — перший.
    #[serde(default)]
    repos: Vec<String>,
}

static LOCK: Mutex<()> = Mutex::new(());

pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MB_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("Terrapolis Manifest Builder");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("terrapolis-manifest-builder");
    }
    home().join(".config").join("terrapolis-manifest-builder")
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Куди клонувати репозиторії, підключені з панелі: `Документи\Terrapolis Packs`.
pub fn packs_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MB_PACKS_DIR") {
        return PathBuf::from(dir);
    }
    home().join("Documents").join("Terrapolis Packs")
}

fn load() -> Settings {
    std::fs::read_to_string(config_dir().join(FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save(settings: &Settings) -> Result<(), String> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("не вдалося створити {}: {e}", dir.display()))?;
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    let temp = dir.join(format!("{FILE}.part"));
    std::fs::write(&temp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&temp, dir.join(FILE)).map_err(|e| e.to_string())
}

fn update(change: impl FnOnce(&mut Settings)) -> Result<(), String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = load();
    change(&mut settings);
    save(&settings)
}

pub fn token() -> Option<String> {
    let token = load().token.trim().to_string();
    (!token.is_empty()).then_some(token)
}

pub fn set_token(token: Option<&str>) -> Result<(), String> {
    update(|s| s.token = token.unwrap_or("").trim().to_string())
}

/// Переносить токен зі старого `.admin-token` у корені репозиторію в налаштування профілю.
pub fn migrate_legacy_token(root: &Path) {
    let path = root.join(LEGACY_TOKEN);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let legacy = text.trim();
    if !legacy.is_empty() && token().is_none() && set_token(Some(legacy)).is_err() {
        return;
    }
    let _ = std::fs::remove_file(path);
}

pub fn recent_repos() -> Vec<PathBuf> {
    load().repos.into_iter().map(PathBuf::from).filter(|p| p.join(".git").exists()).collect()
}

pub fn remember_repo(root: &Path) {
    let text = root.display().to_string();
    let _ = update(|s| {
        s.repos.retain(|item| !item.eq_ignore_ascii_case(&text));
        s.repos.insert(0, text);
        s.repos.truncate(RECENT_LIMIT);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_lives_outside_the_repository() {
        let base = std::env::temp_dir().join(format!("mb-settings-{}", std::process::id()));
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::env::set_var("MB_CONFIG_DIR", base.join("config"));
        std::fs::write(repo.join(LEGACY_TOKEN), "ghp_legacytoken123\n").unwrap();

        migrate_legacy_token(&repo);
        assert_eq!(token().as_deref(), Some("ghp_legacytoken123"));
        assert!(!repo.join(LEGACY_TOKEN).exists(), "старий файл токена в репозиторії прибирається");
        assert!(!config_dir().starts_with(&repo));

        remember_repo(&repo);
        remember_repo(&repo);
        assert_eq!(recent_repos(), vec![repo.clone()]);
        set_token(None).unwrap();
        assert!(token().is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
