//! Видимість збірок проєкту для учасника — «Адмін-панель» проєкту (`docs/supabase_schema.sql`:
//! `project_settings`, `project_members`, RPC `sync_project_membership` і `admin_*`).
//!
//! Це керування списком збірок у лаунчері, а не захист файлів: збірки лежать у репозиторії
//! проєкту. Власні (`Custom`) збірки й збірки інших проєктів фільтр не чіпає ніколи.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, State};

use crate::commands::load_ctx;
use crate::config::{Config, ProjectBinding};
use crate::custom::is_uuid;
use crate::error::{fail, Result};
use crate::i18n::tr;
use crate::paths::Paths;
use crate::project::{self, ProjectIndex};
use crate::social::{self, rpc_as};
use crate::state::AppState;

pub const ROLE_ADMIN: &str = "admin";
pub const ROLE_MEMBER: &str = "member";
pub const MODE_WHITELIST: &str = "whitelist";
pub const MODE_BLACKLIST: &str = "blacklist";
const MAX_PACKS: usize = 200;

/// Права гравця в проєкті — відповідь `sync_project_membership` (і її кеш на диску).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectAccess {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub default_mode: String,
    #[serde(default)]
    pub default_allowed_packs: Vec<String>,
    #[serde(default)]
    pub custom_override: bool,
    #[serde(default)]
    pub allowed_packs: Vec<String>,
    #[serde(default)]
    pub denied_packs: Vec<String>,
}

fn contains(list: &[String], id: &str) -> bool {
    list.iter().any(|item| item.trim().eq_ignore_ascii_case(id))
}

impl ProjectAccess {
    pub fn is_admin(&self) -> bool {
        self.role == ROLE_ADMIN
    }

    /// Чи бачить гравець збірку `id` цього проєкту. Адмін бачить усе. Індивідуальні права:
    /// `whitelist` → лише `allowed_packs`, `blacklist` → усе, крім `denied_packs`.
    /// Без них — правила проєкту: `whitelist` → лише `default_allowed_packs`, інакше всі.
    /// Невідомий режим вважається відкритим (`blacklist`), щоб нічого не зникало через збій.
    pub fn allows(&self, id: &str) -> bool {
        if self.is_admin() {
            return true;
        }
        let whitelist = self.default_mode == MODE_WHITELIST;
        if self.custom_override {
            if whitelist {
                contains(&self.allowed_packs, id)
            } else {
                !contains(&self.denied_packs, id)
            }
        } else if whitelist {
            contains(&self.default_allowed_packs, id)
        } else {
            true
        }
    }

    /// Прибирає з індексу проєкту збірки, яких гравець не бачить. Повертає, скільки сховано.
    pub fn filter(&self, index: &mut ProjectIndex) -> usize {
        let before = index.instances.len();
        index.instances.retain(|entry| self.allows(&entry.id));
        before - index.instances.len()
    }
}

/// Код проєкту для бази: нижній регістр (`HDTeam` → `hdteam`).
pub fn project_key(binding: &ProjectBinding) -> String {
    binding.code.trim().to_lowercase()
}

fn cache_file(paths: &Paths, binding: &ProjectBinding, account_id: &str) -> std::path::PathBuf {
    paths
        .projects_cache()
        .join("access")
        .join(format!("{}--{}.json", project::slug(&binding.code), account_id))
}

/// Останні відомі права цього акаунта в проєкті (офлайн / Supabase недоступний).
pub async fn cached(paths: &Paths, config: &Config, binding: &ProjectBinding) -> Option<ProjectAccess> {
    if !is_uuid(&config.account_id) {
        return None;
    }
    let text = tokio::fs::read_to_string(cache_file(paths, binding, &config.account_id)).await.ok()?;
    serde_json::from_str(&text).ok()
}

async fn save_cached(paths: &Paths, binding: &ProjectBinding, account_id: &str, access: &ProjectAccess) {
    let path = cache_file(paths, binding, account_id);
    if let Some(parent) = path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if let Ok(text) = serde_json::to_string_pretty(access) {
        let _ = tokio::fs::write(&path, text).await;
    }
}

/// Реєстрація в проєкті + свіжі права (`sync_project_membership`). Supabase недоступний чи
/// відхилив запит — останні збережені права. `None` — прав немає (немає акаунта, схему
/// адмін-панелі ще не розгорнуто): тоді список збірок не фільтрується, як і раніше.
pub async fn refresh(state: &AppState, config: &Config, paths: &Paths, binding: &ProjectBinding) -> Option<ProjectAccess> {
    let Some(auth) = config.online_account() else {
        return cached(paths, config, binding).await;
    };
    let body = json!({ "p_project_code": project_key(binding) });
    match rpc_as(&state.client, &auth, "sync_project_membership", body).await {
        Ok(value) => match serde_json::from_value::<ProjectAccess>(value) {
            Ok(access) => {
                save_cached(paths, binding, &auth.0, &access).await;
                Some(access)
            }
            Err(_) => cached(paths, config, binding).await,
        },
        Err(error) if error.code() == "schema_missing" => {
            let _ = tokio::fs::remove_file(cache_file(paths, binding, &auth.0)).await;
            None
        }
        Err(_) => cached(paths, config, binding).await,
    }
}

/// Запуск / встановлення збірки проєкту, схованої для гравця, блокується (див. `launch.rs`).
pub fn ensure_allowed(access: Option<&ProjectAccess>, instance_id: &str) -> Result<()> {
    match access {
        Some(access) if !access.allows(instance_id) => fail(tr(
            "Ця збірка недоступна для твого акаунта в проєкті — звернись до адміністратора",
            "This modpack isn't available to your account in this project — contact the administrator",
        )),
        _ => Ok(()),
    }
}

// ───────────────────────────── адмін-панель ─────────────────────────────

fn require_binding(config: &Config) -> Result<ProjectBinding> {
    match config.project.clone() {
        Some(binding) => Ok(binding),
        None => fail(tr("Спершу підключи проєкт", "Connect a project first")),
    }
}

/// Безпечні id збірок без повторів (не більше 200).
pub fn clean_packs(packs: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in packs.iter().map(|p| p.trim().to_lowercase()) {
        if project::is_safe_id(&id) && !out.contains(&id) && out.len() < MAX_PACKS {
            out.push(id);
        }
    }
    out
}

fn check_target(user_id: &str) -> Result<()> {
    if is_uuid(user_id) {
        Ok(())
    } else {
        fail(tr("Некоректний гравець", "Invalid player"))
    }
}

async fn admin_call(app: &AppHandle, state: &AppState, name: &str, mut body: Value) -> Result<Value> {
    let (config, _) = load_ctx(app).await?;
    let binding = require_binding(&config)?;
    if let Value::Object(map) = &mut body {
        map.insert("p_project_code".into(), Value::String(project_key(&binding)));
    }
    social::call(app, state, name, body).await
}

/// Налаштування проєкту й усі учасники — лише для адміна (перевіряє база).
#[tauri::command]
pub async fn admin_project_panel(app: AppHandle, state: State<'_, AppState>) -> Result<Value> {
    admin_call(&app, &state, "admin_get_project_panel", json!({})).await
}

#[tauri::command]
pub async fn admin_set_project_defaults(
    app: AppHandle,
    state: State<'_, AppState>,
    mode: String,
    packs: Vec<String>,
) -> Result<Value> {
    if mode != MODE_WHITELIST && mode != MODE_BLACKLIST {
        return fail(tr("Невідомий режим доступу", "Unknown access mode"));
    }
    let body = json!({ "p_default_mode": mode, "p_default_allowed_packs": clean_packs(&packs) });
    admin_call(&app, &state, "admin_set_project_defaults", body).await
}

#[tauri::command]
pub async fn admin_set_member_packs(
    app: AppHandle,
    state: State<'_, AppState>,
    user_id: String,
    custom_override: bool,
    allowed: Vec<String>,
    denied: Vec<String>,
) -> Result<Value> {
    check_target(&user_id)?;
    let body = json!({
        "p_target_user_id": user_id,
        "p_custom_override": custom_override,
        "p_allowed_packs": clean_packs(&allowed),
        "p_denied_packs": clean_packs(&denied),
    });
    admin_call(&app, &state, "admin_set_member_packs", body).await
}

#[tauri::command]
pub async fn admin_set_member_role(
    app: AppHandle,
    state: State<'_, AppState>,
    user_id: String,
    role: String,
) -> Result<Value> {
    check_target(&user_id)?;
    if role != ROLE_ADMIN && role != ROLE_MEMBER {
        return fail(tr("Невідома роль", "Unknown role"));
    }
    let body = json!({ "p_target_user_id": user_id, "p_role": role });
    admin_call(&app, &state, "admin_set_member_role", body).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::InstanceEntry;

    const PACKS: [&str; 6] = ["politagora-odyssey", "debthunt", "ghost-remont", "knock-knock", "phasma", "terraparty"];

    fn index() -> ProjectIndex {
        ProjectIndex {
            name: "HDTeam".into(),
            instances: PACKS
                .iter()
                .map(|id| InstanceEntry { id: id.to_string(), name: id.to_string(), ..InstanceEntry::default() })
                .collect(),
            ..ProjectIndex::default()
        }
    }

    fn visible(access: &ProjectAccess) -> Vec<String> {
        let mut index = index();
        access.filter(&mut index);
        index.instances.into_iter().map(|e| e.id).collect()
    }

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    fn member(mode: &str) -> ProjectAccess {
        ProjectAccess {
            role: ROLE_MEMBER.into(),
            default_mode: mode.into(),
            default_allowed_packs: list(&["politagora-odyssey"]),
            ..ProjectAccess::default()
        }
    }

    #[test]
    fn whitelist_default_shows_only_starter_packs() {
        assert_eq!(visible(&member(MODE_WHITELIST)), list(&["politagora-odyssey"]));
    }

    #[test]
    fn blacklist_default_shows_everything() {
        assert_eq!(visible(&member(MODE_BLACKLIST)), list(&PACKS));
    }

    #[test]
    fn custom_override_whitelist_uses_allowed_packs() {
        let access = ProjectAccess {
            custom_override: true,
            allowed_packs: list(&["DebtHunt", "phasma"]),
            denied_packs: list(&["politagora-odyssey"]),
            ..member(MODE_WHITELIST)
        };
        assert_eq!(visible(&access), list(&["debthunt", "phasma"]));
    }

    #[test]
    fn custom_override_blacklist_hides_denied_packs() {
        let access = ProjectAccess {
            custom_override: true,
            denied_packs: list(&["debthunt"]),
            ..member(MODE_BLACKLIST)
        };
        let shown = visible(&access);
        assert_eq!(shown.len(), PACKS.len() - 1);
        assert!(!shown.contains(&"debthunt".to_string()));
    }

    #[test]
    fn admin_sees_all_packs() {
        let access = ProjectAccess {
            role: ROLE_ADMIN.into(),
            custom_override: true,
            ..member(MODE_WHITELIST)
        };
        assert_eq!(visible(&access), list(&PACKS));
        assert!(ensure_allowed(Some(&access), "debthunt").is_ok());
    }

    #[test]
    fn launch_is_blocked_for_hidden_packs() {
        let access = member(MODE_WHITELIST);
        assert!(ensure_allowed(Some(&access), "debthunt").is_err());
        assert!(ensure_allowed(Some(&access), "politagora-odyssey").is_ok());
        // Прав немає (немає акаунта / схема не розгорнута) — нічого не блокується.
        assert!(ensure_allowed(None, "debthunt").is_ok());
    }

    #[test]
    fn unknown_mode_is_open() {
        assert_eq!(visible(&member("")), list(&PACKS));
    }

    #[test]
    fn pack_ids_are_cleaned() {
        assert_eq!(
            clean_packs(&list(&[" DebtHunt ", "debthunt", "../x", "", "phasma"])),
            list(&["debthunt", "phasma"])
        );
    }

    #[tokio::test]
    async fn cached_access_is_used_offline() {
        let root = std::env::temp_dir().join(format!("tp-access-{}-{}", std::process::id(), crate::config::new_id()));
        let paths = Paths::build(root.clone(), root.clone());
        let binding = ProjectBinding { code: "HDTeam".into(), name: "HDTeam".into(), index_url: String::new() };
        let mut config = Config::default();
        config.account_id = "11111111-2222-3333-4444-555555555555".into();
        assert!(cached(&paths, &config, &binding).await.is_none());
        let access = member(MODE_WHITELIST);
        save_cached(&paths, &binding, &config.account_id, &access).await;
        assert_eq!(cached(&paths, &config, &binding).await, Some(access));
        let _ = std::fs::remove_dir_all(root);
    }
}
