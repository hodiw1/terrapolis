//! Злиття `manifest.json` і `projects.json` без втрати даних.
//!
//! * Синхронізація (`git pull`) — трибічне злиття: локальні правки метаданих (опис, автор,
//!   теги, картинки, назва…) накладаються на версію з GitHub, а заповнене поле ніколи не
//!   замінюється порожнім. Технічні дані (`files`: шляхи, SHA-256, розміри) перераховуються
//!   зі сканування `pack/`.
//! * Публікація — оновлюються лише відомі поля; невідомі ключі (додані вручну чи іншими
//!   інструментами) лишаються на місці.
//! * `projects.json` — запис збірки оновлюється або додається, решта реєстру не змінюється.

use serde_json::{json, Map, Value};

/// Технічні поля: їх дає сканування `pack/` чи сама публікація, а не автор.
const TECHNICAL: [&str; 2] = ["files", "version"];

/// Порядок ключів у `manifest.json` (решта — після них, `files` — завжди в кінці).
const MANIFEST_ORDER: [&str; 15] = [
    "name",
    "version",
    "minecraft_version",
    "loader",
    "java_major",
    "recommended_ram_mb",
    "author",
    "description",
    "server_address",
    "vpn_required",
    "vpn_network_name",
    "vpn_password",
    "vpn_host_ip",
    "tags",
    "images",
];

/// Порожнє значення: `null`, пробіли, `[]`, `{}`.
pub fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.values().all(is_blank),
        _ => false,
    }
}

/// Трибічне злиття об'єктів: `head` — останній спільний стан (HEAD до `git pull`), `local` —
/// робоча копія, `remote` — свіже з GitHub. Поле береться локальне, якщо його змінили локально
/// або на GitHub воно порожнє; порожнє локальне ніколи не затирає заповнене.
fn merge_object(head: Option<&Map<String, Value>>, local: &Map<String, Value>, remote: &Map<String, Value>, skip: &[&str]) -> Map<String, Value> {
    let mut out = remote.clone();
    for (key, mine) in local {
        if skip.contains(&key.as_str()) || is_blank(mine) {
            continue;
        }
        let base = head.and_then(|h| h.get(key));
        let theirs = out.get(key);
        let merged = match (mine, theirs) {
            // Вкладені об'єкти (images, loader) — поле за полем.
            (Value::Object(mine), Some(Value::Object(theirs))) => {
                let base = base.and_then(Value::as_object);
                Value::Object(merge_object(base, mine, theirs, &[]))
            }
            _ => {
                let edited = base != Some(mine);
                if edited || theirs.map_or(true, is_blank) {
                    mine.clone()
                } else {
                    continue;
                }
            }
        };
        out.insert(key.clone(), merged);
    }
    out
}

/// Злиття `manifest.json` після `git pull`. `None` — файлу немає (у цій версії).
pub fn merge_after_pull(head: Option<&Value>, local: Option<&Value>, remote: Option<&Value>) -> Option<Value> {
    let local = local.and_then(Value::as_object);
    let remote = remote.and_then(Value::as_object);
    let head = head.and_then(Value::as_object);
    match (local, remote) {
        (None, None) => None,
        (Some(local), None) => Some(Value::Object(local.clone())),
        (None, Some(remote)) => Some(Value::Object(remote.clone())),
        (Some(local), Some(remote)) => Some(ordered(merge_object(head, local, remote, &TECHNICAL))),
    }
}

/// Ключі в звичному порядку; невідомі — після відомих, `files` — останнім.
pub fn ordered(mut map: Map<String, Value>) -> Value {
    let mut out = Map::new();
    for key in MANIFEST_ORDER {
        if let Some(value) = map.shift_remove(key) {
            out.insert(key.to_string(), value);
        }
    }
    let files = map.shift_remove("files");
    for (key, value) in map {
        out.insert(key, value);
    }
    if let Some(files) = files {
        out.insert("files".to_string(), files);
    }
    Value::Object(out)
}

/// Нові технічні дані (`files`) у наявному маніфесті; метадані не чіпаються.
pub fn with_files(manifest: &Value, files: Value) -> Value {
    let mut map = manifest.as_object().cloned().unwrap_or_default();
    map.insert("files".to_string(), files);
    ordered(map)
}

/// Публікація: поля з форми (`fields`) поверх наявного маніфесту. Порожнє поле прибирається
/// (автор очистив його у формі), невідомі ключі лишаються.
pub fn apply_fields(existing: Option<&Value>, fields: Vec<(&str, Value)>) -> Value {
    let mut map = existing.and_then(Value::as_object).cloned().unwrap_or_default();
    for (key, value) in fields {
        if is_blank(&value) {
            map.shift_remove(key);
        } else {
            map.insert(key.to_string(), value);
        }
    }
    ordered(map)
}

// ───────────────────────────── projects.json ─────────────────────────────

/// Запис збірки в реєстрі `projects.json` (формат, який читає лаунчер).
#[derive(Clone, Debug, Default)]
pub struct RegistryEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub minecraft_version: String,
    /// `"Forge 47.4.28"`, `"Fabric 0.16.5"`, `"Vanilla"`.
    pub loader: String,
    /// Потрібна версія Java (`8`, `17`, `21`).
    pub java: Option<u32>,
    pub size_mb: u64,
    pub ram_mb: Option<u32>,
    pub manifest_url: String,
    pub image: String,
    pub icon: String,
    pub author: String,
    pub author_icon: String,
    pub server: String,
    pub tags: Vec<String>,
    /// Поля Radmin VPN (`vpn_required`, `vpn_network_name`, …): порожні прибираються з запису.
    pub vpn: Vec<(&'static str, Value)>,
}

/// camelCase-синонім поля Radmin VPN (лаунчер приймає обидва; двічі одне поле — помилка розбору).
fn vpn_alias(key: &str) -> Option<&'static str> {
    match key {
        "vpn_required" => Some("vpnRequired"),
        "vpn_network_name" => Some("vpnNetworkName"),
        "vpn_password" => Some("vpnPassword"),
        "vpn_host_ip" => Some("vpnHostIp"),
        _ => None,
    }
}

/// Ключ для порівняння назв: лише літери й цифри в нижньому регістрі.
fn name_key(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// `terrapolis-myteam` → `myteam` (як лаунчер шукає проєкт у `projects.json`).
pub fn project_name(repo: &str) -> String {
    let lower = repo.to_ascii_lowercase();
    match lower.strip_prefix("terrapolis-").or_else(|| lower.strip_prefix("terrapolis_")) {
        Some(_) => repo[11..].to_string(),
        None => repo.to_string(),
    }
}

/// Встановлює значення під уже наявним синонімом ключа (`mc` / `minecraft_version`), інакше — під першим.
fn set_aliased(entry: &mut Map<String, Value>, aliases: &[&str], value: Value) {
    let key = aliases.iter().find(|alias| entry.contains_key(**alias)).unwrap_or(&aliases[0]);
    // Порожнє нове значення не затирає заповнене в реєстрі.
    if is_blank(&value) {
        return;
    }
    entry.insert(key.to_string(), value);
}

fn fill_entry(item: &mut Map<String, Value>, entry: &RegistryEntry) {
    item.insert("id".to_string(), json!(entry.id));
    set_aliased(item, &["name"], json!(entry.name));
    set_aliased(item, &["description"], json!(entry.description));
    set_aliased(item, &["version"], json!(entry.version));
    set_aliased(item, &["mc", "minecraft_version", "minecraft"], json!(entry.minecraft_version));
    set_aliased(item, &["loader"], json!(entry.loader));
    if let Some(java) = entry.java {
        set_aliased(item, &["java", "java_major", "javaMajor"], json!(java));
    }
    if entry.size_mb > 0 {
        set_aliased(item, &["sizeMb", "size_mb"], json!(entry.size_mb));
    }
    if let Some(ram) = entry.ram_mb {
        set_aliased(item, &["ramMb", "recommended_ram_mb", "recommendedRamMb"], json!(ram));
    }
    set_aliased(item, &["manifest_url", "manifest", "manifestUrl"], json!(entry.manifest_url));
    set_aliased(item, &["image"], json!(entry.image));
    set_aliased(item, &["icon"], json!(entry.icon));
    set_aliased(item, &["author"], json!(entry.author));
    set_aliased(item, &["author_icon", "authorIcon"], json!(entry.author_icon));
    set_aliased(item, &["server"], json!(entry.server));
    set_aliased(item, &["tags"], json!(entry.tags));
    // Radmin VPN: на відміну від інших полів, порожнє значення прибирає поле (адмін вимкнув VPN).
    for (key, value) in &entry.vpn {
        if let Some(alias) = vpn_alias(key) {
            item.shift_remove(alias);
        }
        if is_blank(value) {
            item.shift_remove(*key);
        } else {
            item.insert(key.to_string(), value.clone());
        }
    }
}

fn upsert_in(list: &mut Vec<Value>, entry: &RegistryEntry) {
    let existing = list.iter_mut().find(|item| {
        item.get("id").and_then(Value::as_str).is_some_and(|id| id.trim().eq_ignore_ascii_case(&entry.id))
    });
    match existing {
        Some(Value::Object(item)) => fill_entry(item, entry),
        _ => {
            let mut item = Map::new();
            fill_entry(&mut item, entry);
            list.push(Value::Object(item));
        }
    }
}

/// Додає або оновлює запис збірки в `projects.json`. Підтримує обидва формати лаунчера:
/// `{"instances": [...]}` і `{"projects": {"Назва": {"instances": [...]}}}`.
pub fn upsert_project(existing: Option<&Value>, repo: &str, entry: &RegistryEntry) -> Value {
    let mut root = existing.and_then(Value::as_object).cloned().unwrap_or_default();
    let display = project_name(repo);

    if let Some(Value::Object(projects)) = root.get_mut("projects") {
        let wanted = name_key(&display);
        let key = projects
            .iter()
            .find(|(key, value)| {
                name_key(key) == wanted || value.get("name").and_then(Value::as_str).is_some_and(|n| name_key(n) == wanted)
            })
            .map(|(key, _)| key.clone())
            .or_else(|| (projects.len() == 1).then(|| projects.keys().next().cloned()).flatten())
            .unwrap_or_else(|| display.clone());
        let project = projects.entry(key).or_insert_with(|| json!({ "instances": [] }));
        if !project.is_object() {
            *project = json!({ "instances": [] });
        }
        let map = project.as_object_mut().expect("object");
        let list = map.entry("instances").or_insert_with(|| json!([]));
        if !list.is_array() {
            *list = json!([]);
        }
        upsert_in(list.as_array_mut().expect("array"), entry);
        return Value::Object(root);
    }

    if !root.contains_key("name") {
        root.insert("name".to_string(), json!(display));
    }
    let list = root.entry("instances").or_insert_with(|| json!([]));
    if !list.is_array() {
        *list = json!([]);
    }
    upsert_in(list.as_array_mut().expect("array"), entry);
    Value::Object(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_keeps_local_metadata_and_takes_remote_files() {
        let head = json!({"name": "Pack", "version": "1.0.1", "description": "", "author": "Old", "files": [{"path": "a"}]});
        // Локально: дописали опис, змінили автора, додали теги й картинку (ще не опубліковано).
        let local = json!({"name": "Pack", "version": "1.0.1", "description": "Мій опис", "author": "Me",
            "tags": ["rpg"], "images": {"author_icon": "https://x/autor.png"}, "files": [{"path": "a"}]});
        // На GitHub: нова версія з іншими файлами й порожнім описом.
        let remote = json!({"name": "Pack", "version": "1.0.2", "description": "", "author": "Old",
            "images": {"icon": "https://x/icon.png"}, "custom": 1, "files": [{"path": "a"}, {"path": "b"}]});
        let merged = merge_after_pull(Some(&head), Some(&local), Some(&remote)).unwrap();
        assert_eq!(merged["description"], "Мій опис");
        assert_eq!(merged["author"], "Me");
        assert_eq!(merged["tags"], json!(["rpg"]));
        assert_eq!(merged["images"], json!({"icon": "https://x/icon.png", "author_icon": "https://x/autor.png"}));
        assert_eq!(merged["custom"], 1);
        // Технічне — з GitHub.
        assert_eq!(merged["version"], "1.0.2");
        assert_eq!(merged["files"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn pull_never_blanks_filled_fields_and_respects_remote_edits() {
        let head = json!({"name": "Pack", "description": "old", "author": "A"});
        // Локально нічого не міняли, на GitHub опис оновили — береться новий з GitHub.
        let local = head.clone();
        let remote = json!({"name": "Pack", "description": "new from GitHub", "author": ""});
        let merged = merge_after_pull(Some(&head), Some(&local), Some(&remote)).unwrap();
        assert_eq!(merged["description"], "new from GitHub");
        // На GitHub автор порожній, локально заповнений — зберігається.
        assert_eq!(merged["author"], "A");
        // Локально очищене поле не затирає заповнене на GitHub.
        let local = json!({"name": "Pack", "description": ""});
        let merged = merge_after_pull(Some(&head), Some(&local), Some(&remote)).unwrap();
        assert_eq!(merged["description"], "new from GitHub");
        // Файлу немає на GitHub — лишається локальний.
        assert_eq!(merge_after_pull(None, Some(&local), None), Some(local.clone()));
    }

    #[test]
    fn files_update_touches_only_technical_data() {
        let manifest = json!({"name": "P", "description": "d", "tags": ["a"], "files": [], "zzz": true});
        let out = with_files(&manifest, json!([{"path": "mods/x.jar", "sha256": "ab", "size": 3}]));
        assert_eq!(out["description"], "d");
        assert_eq!(out["tags"], json!(["a"]));
        assert_eq!(out["zzz"], true);
        assert_eq!(out["files"][0]["sha256"], "ab");
        let keys: Vec<&String> = out.as_object().unwrap().keys().collect();
        assert_eq!(keys.last().unwrap().as_str(), "files");
    }

    #[test]
    fn publish_keeps_unknown_keys_and_drops_cleared_fields() {
        let existing = json!({"name": "Old", "author": "A", "custom_field": {"x": 1}, "files": []});
        let out = apply_fields(Some(&existing), vec![("name", json!("New")), ("author", json!("")), ("tags", json!(["pvp"]))]);
        assert_eq!(out["name"], "New");
        assert!(out.get("author").is_none());
        assert_eq!(out["custom_field"], json!({"x": 1}));
        assert_eq!(out["tags"], json!(["pvp"]));
    }

    fn entry() -> RegistryEntry {
        RegistryEntry {
            id: "fazcraft".into(),
            name: "Fazcraft".into(),
            description: "desc".into(),
            version: "1.0.3".into(),
            minecraft_version: "1.20.1".into(),
            loader: "Forge 47.4.28".into(),
            java: Some(17),
            size_mb: 436,
            ram_mb: Some(6144),
            manifest_url: "https://raw.githubusercontent.com/o/terrapolis-hdteam/main/instances/fazcraft/manifest.json".into(),
            image: "https://x/bg.png".into(),
            ..RegistryEntry::default()
        }
    }

    #[test]
    fn projects_json_updates_entry_in_named_project() {
        let existing = json!({"projects": {"HDTeam": {"name": "HDTeam", "instances": [
            {"id": "Fazcraft", "name": "Old", "minecraft_version": "1.19", "sizeMb": 1, "extra": "keep"},
            {"id": "debthunt", "name": "DebtHunt"}
        ]}, "Other": {"instances": []}}});
        let out = upsert_project(Some(&existing), "terrapolis-hdteam", &entry());
        let list = out["projects"]["HDTeam"]["instances"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        let faz = &list[0];
        assert_eq!(faz["name"], "Fazcraft");
        // Синонім ключа зберігається, дубліката `mc` немає.
        assert_eq!(faz["minecraft_version"], "1.20.1");
        assert!(faz.get("mc").is_none());
        assert_eq!(faz["sizeMb"], 436);
        assert_eq!(faz["extra"], "keep");
        assert_eq!(list[1]["name"], "DebtHunt");
        assert_eq!(out["projects"]["Other"], json!({"instances": []}));
    }

    #[test]
    fn projects_json_vpn_fields_are_set_and_cleared() {
        let existing = json!({"instances": [{"id": "fazcraft", "vpnNetworkName": "Old", "vpn_password": "old"}]});
        let mut with_vpn = entry();
        with_vpn.vpn = vec![
            ("vpn_required", json!(true)),
            ("vpn_network_name", json!("Net")),
            ("vpn_password", json!("")),
            ("vpn_host_ip", json!("26.1.1.1")),
        ];
        let out = upsert_project(Some(&existing), "terrapolis-x", &with_vpn);
        let item = &out["instances"][0];
        assert_eq!(item["vpn_required"], true);
        assert_eq!(item["vpn_network_name"], "Net");
        // camelCase-синонім прибрано (інакше поле двічі), порожній пароль — видалено.
        assert!(item.get("vpnNetworkName").is_none());
        assert!(item.get("vpn_password").is_none());
        // VPN вимкнено зовсім — усі поля прибираються.
        let mut off = entry();
        off.vpn = ["vpn_required", "vpn_network_name", "vpn_password", "vpn_host_ip"].map(|k| (k, Value::Null)).to_vec();
        let cleared = upsert_project(Some(&out), "terrapolis-x", &off);
        assert!(cleared["instances"][0].as_object().unwrap().keys().all(|k| !k.starts_with("vpn")));
    }

    #[test]
    fn projects_json_is_created_or_extended() {
        let out = upsert_project(None, "terrapolis-myteam", &entry());
        assert_eq!(out["name"], "myteam");
        assert_eq!(out["instances"][0]["id"], "fazcraft");
        assert_eq!(out["instances"][0]["mc"], "1.20.1");
        assert_eq!(out["instances"][0]["ramMb"], 6144);
        assert_eq!(out["instances"][0]["java"], 17);
        // Ще одна збірка — додається, перша не змінюється.
        let mut second = entry();
        second.id = "other".into();
        second.description = String::new();
        let out = upsert_project(Some(&out), "terrapolis-myteam", &second);
        assert_eq!(out["instances"].as_array().unwrap().len(), 2);
        // Порожній опис не затирає наявний.
        let mut again = entry();
        again.description = String::new();
        let out = upsert_project(Some(&out), "terrapolis-myteam", &again);
        assert_eq!(out["instances"][0]["description"], "desc");
        assert_eq!(project_name("Terrapolis-Team"), "Team");
        assert_eq!(project_name("packs"), "packs");
    }
}
