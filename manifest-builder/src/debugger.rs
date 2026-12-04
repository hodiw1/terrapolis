//! Дебагер сумісності збірки: перевірка `pack/` перед публікацією.
//!
//! Розбирає метадані кожного `.jar` у `pack/mods` (`fabric.mod.json`, `quilt.mod.json`,
//! `META-INF/mods.toml`, `META-INF/neoforge.mods.toml`, `mcmod.info`) і шукає:
//! дублікати modId, моди для іншого завантажувача, невідповідність версії Minecraft,
//! відсутні залежності чи їх невідповідні версії, `breaks` / `conflicts` / `incompatible`
//! (зокрема OptiFine разом із Sodium / Rubidium / Embeddium), а також биті архіви, конфіги
//! з синтаксичними помилками, файли понад 100 МБ і порожній manifest.json.
//!
//! Критичні проблеми блокують публікацію, попередження — публікація після підтвердження.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

/// Межа GitHub для файлу в репозиторії.
pub const BIG_FILE: u64 = 100 * 1024 * 1024;
/// Найбільший файл метаданих усередині jar, який читаємо (захист від zip-бомб).
const META_LIMIT: u64 = 2 * 1024 * 1024;
/// Найбільший конфіг, який перевіряємо на синтаксис.
const CONFIG_LIMIT: u64 = 5 * 1024 * 1024;

/// Ідентифікатори, які надає сам завантажувач чи гра: залежності на них не перевіряємо.
const BUILTIN_IDS: [&str; 11] = [
    "minecraft",
    "java",
    "fabricloader",
    "fabric-loader",
    "quilt_loader",
    "forge",
    "neoforge",
    "fml",
    "javafml",
    "lowcodefml",
    "mcp",
];
/// Рендер-моди, несумісні з OptiFine.
const OPTIFINE_RIVALS: [&str; 4] = ["sodium", "rubidium", "embeddium", "magnesium"];

/* ═══════════════════════════ версії та діапазони ═══════════════════════════ */

/// Числове ядро версії: `1.20.1-beta+build.3` → `[1, 20, 1]`. `None` — немає жодної цифри
/// на початку (`${file.jarVersion}`, `*`).
pub fn version_core(raw: &str) -> Option<Vec<u64>> {
    let raw = raw.trim().trim_start_matches(['v', 'V']);
    let core = raw.split(['-', '+', ' ']).next().unwrap_or("");
    let mut out = Vec::new();
    for part in core.split('.') {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            break;
        }
        out.push(digits.parse().ok()?);
        if digits.len() != part.len() {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn cmp_core(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    for index in 0..len {
        let x = a.get(index).copied().unwrap_or(0);
        let y = b.get(index).copied().unwrap_or(0);
        if x != y {
            return x.cmp(&y);
        }
    }
    std::cmp::Ordering::Equal
}

/// Наступна версія за компонентом `index`: `bump([1, 20, 1], 1)` → `[1, 21]`.
fn bump(core: &[u64], index: usize) -> Vec<u64> {
    let mut out: Vec<u64> = core.iter().copied().take(index + 1).collect();
    while out.len() <= index {
        out.push(0);
    }
    out[index] += 1;
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Interval {
    /// (версія, включно)
    lo: Option<(Vec<u64>, bool)>,
    hi: Option<(Vec<u64>, bool)>,
}

impl Interval {
    fn exact(core: Vec<u64>) -> Self {
        Interval { lo: Some((core.clone(), true)), hi: Some((core, true)) }
    }

    fn contains(&self, version: &[u64]) -> bool {
        use std::cmp::Ordering::*;
        let lo_ok = match &self.lo {
            None => true,
            Some((lo, inclusive)) => match cmp_core(version, lo) {
                Greater => true,
                Equal => *inclusive,
                Less => false,
            },
        };
        let hi_ok = match &self.hi {
            None => true,
            Some((hi, inclusive)) => match cmp_core(version, hi) {
                Less => true,
                Equal => *inclusive,
                Greater => false,
            },
        };
        lo_ok && hi_ok
    }

    /// Звуження інтервалу ще одним порівнянням (`>=1.20 <1.21`).
    fn and(mut self, other: Interval) -> Self {
        if let Some(lo) = other.lo {
            let tighter = match &self.lo {
                None => true,
                Some(current) => cmp_core(&lo.0, &current.0).is_gt() || (cmp_core(&lo.0, &current.0).is_eq() && !lo.1),
            };
            if tighter {
                self.lo = Some(lo);
            }
        }
        if let Some(hi) = other.hi {
            let tighter = match &self.hi {
                None => true,
                Some(current) => cmp_core(&hi.0, &current.0).is_lt() || (cmp_core(&hi.0, &current.0).is_eq() && !hi.1),
            };
            if tighter {
                self.hi = Some(hi);
            }
        }
        self
    }
}

/// Діапазон версій: будь-яка з альтернатив. Порожній список — будь-яка версія.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VersionReq {
    alts: Vec<Interval>,
}

impl VersionReq {
    pub fn any() -> Self {
        VersionReq::default()
    }

    pub fn is_any(&self) -> bool {
        self.alts.is_empty()
    }

    /// `None` — версію не вдалося розібрати (перевірку пропускаємо).
    pub fn matches(&self, version: &str) -> Option<bool> {
        if self.alts.is_empty() {
            return Some(true);
        }
        let core = version_core(version)?;
        Some(self.alts.iter().any(|alt| alt.contains(&core)))
    }

    /// Об'єднання (масив діапазонів у fabric.mod.json — це «або»).
    fn or(mut self, other: VersionReq) -> Self {
        if self.is_any() || other.is_any() {
            return VersionReq::any();
        }
        self.alts.extend(other.alts);
        self
    }

    /// Діапазон у стилі Fabric / Quilt (semver): `>=1.20 <1.21`, `1.20.x`, `~1.20.1`, `^0.5`, `*`.
    pub fn fabric(raw: &str) -> Self {
        let mut alts = Vec::new();
        for alt in raw.split("||") {
            let mut interval = Interval::default();
            let mut any = true;
            for token in alt.split_whitespace() {
                match fabric_comparator(token) {
                    Some(Some(part)) => {
                        interval = interval.and(part);
                        any = false;
                    }
                    Some(None) => {}
                    // Нерозбірний запис — не вигадуємо обмежень.
                    None => return VersionReq::any(),
                }
            }
            if any {
                return VersionReq::any();
            }
            alts.push(interval);
        }
        VersionReq { alts }
    }

    /// Діапазон Maven (Forge / NeoForge): `[1.20,1.21)`, `[47,)`, `[1.20.1]`, `(,2.0]`,
    /// кілька діапазонів через кому. Версія без дужок — «рекомендована», підходить будь-яка.
    pub fn maven(raw: &str) -> Self {
        let raw = raw.trim();
        if raw.is_empty() || raw == "*" || !raw.starts_with(['[', '(']) {
            return VersionReq::any();
        }
        let mut alts = Vec::new();
        let mut rest = raw;
        while let Some(start) = rest.find(['[', '(']) {
            let Some(end_rel) = rest[start..].find([']', ')']) else {
                return VersionReq::any();
            };
            let end = start + end_rel;
            let open_inclusive = rest.as_bytes()[start] == b'[';
            let close_inclusive = rest.as_bytes()[end] == b']';
            let body = &rest[start + 1..end];
            let parts: Vec<&str> = body.split(',').map(str::trim).collect();
            let interval = match parts.as_slice() {
                [single] => match version_core(single) {
                    Some(core) => Interval::exact(core),
                    None => return VersionReq::any(),
                },
                [lo, hi] => {
                    let bound = |text: &str, inclusive: bool| -> Result<Option<(Vec<u64>, bool)>, ()> {
                        if text.is_empty() {
                            Ok(None)
                        } else {
                            version_core(text).map(|core| Some((core, inclusive))).ok_or(())
                        }
                    };
                    match (bound(lo, open_inclusive), bound(hi, close_inclusive)) {
                        (Ok(lo), Ok(hi)) => Interval { lo, hi },
                        _ => return VersionReq::any(),
                    }
                }
                _ => return VersionReq::any(),
            };
            alts.push(interval);
            rest = &rest[end + 1..];
        }
        if alts.is_empty() {
            VersionReq::any()
        } else {
            VersionReq { alts }
        }
    }
}

/// `Some(Some(interval))` — обмеження; `Some(None)` — «будь-яка» (`*`); `None` — не розібрано.
fn fabric_comparator(token: &str) -> Option<Option<Interval>> {
    let token = token.trim();
    if token.is_empty() || token == "*" || token.eq_ignore_ascii_case("x") {
        return Some(None);
    }
    let (op, rest) = [">=", "<=", ">", "<", "=", "~", "^"]
        .iter()
        .find_map(|op| token.strip_prefix(op).map(|rest| (*op, rest)))
        .unwrap_or(("", token));
    let rest = rest.trim();
    // Шаблон `1.20.x` / `1.x` / `1.20.*`.
    let parts: Vec<&str> = rest.split(['-', '+']).next().unwrap_or("").split('.').collect();
    if let Some(wild) = parts.iter().position(|p| matches!(*p, "x" | "X" | "*")) {
        if wild == 0 {
            return Some(None);
        }
        let prefix = version_core(&parts[..wild].join("."))?;
        let upper = bump(&prefix, wild - 1);
        return Some(Some(Interval { lo: Some((prefix, true)), hi: Some((upper, false)) }));
    }
    let core = version_core(rest)?;
    let interval = match op {
        ">=" => Interval { lo: Some((core, true)), hi: None },
        ">" => Interval { lo: Some((core, false)), hi: None },
        "<=" => Interval { lo: None, hi: Some((core, true)) },
        "<" => Interval { lo: None, hi: Some((core, false)) },
        "~" => {
            let index = if core.len() >= 2 { 1 } else { 0 };
            Interval { hi: Some((bump(&core, index), false)), lo: Some((core, true)) }
        }
        "^" => {
            let index = core.iter().position(|n| *n != 0).unwrap_or(core.len().saturating_sub(1));
            Interval { hi: Some((bump(&core, index), false)), lo: Some((core, true)) }
        }
        _ => Interval::exact(core),
    };
    Some(Some(interval))
}

/* ═══════════════════════════ метадані модів ═══════════════════════════ */

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Loader {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
}

impl Loader {
    pub fn label(self) -> &'static str {
        match self {
            Loader::Fabric => "Fabric",
            Loader::Quilt => "Quilt",
            Loader::Forge => "Forge",
            Loader::NeoForge => "NeoForge",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepKind {
    Required,
    Optional,
    /// `breaks` (Fabric/Quilt) або `incompatible` (NeoForge): гра не запуститься.
    Breaks,
    /// `conflicts` (Fabric) або `discouraged` (NeoForge): можливі проблеми.
    Conflicts,
}

#[derive(Clone, Debug)]
pub struct Dep {
    pub id: String,
    pub range: VersionReq,
    pub raw: String,
    pub kind: DepKind,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ModMeta {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(skip)]
    pub deps: Vec<Dep>,
    #[serde(skip)]
    pub provides: Vec<String>,
    /// Вимога до версії Minecraft: (як написано, діапазон).
    #[serde(skip)]
    pub minecraft: Option<(String, VersionReq)>,
    /// З `mcmod.info` (1.7–1.12): дані часто неточні, тож проблеми — лише попередження.
    #[serde(skip)]
    pub legacy: bool,
}

#[derive(Clone, Debug, Default)]
pub struct JarInfo {
    pub file: String,
    /// Метадані для кожного знайденого завантажувача (мультилоадерні jar мають кілька).
    pub entries: Vec<(Loader, Vec<ModMeta>)>,
    pub optifine: bool,
    /// Моди з `mcmod.info` (Forge 1.7–1.12): для старих збірок важливіші за mods.toml.
    pub legacy: Option<Vec<ModMeta>>,
    /// Помилки розбору файлів метаданих (не фатальні) і завантажувач, якого вони стосуються.
    pub problems: Vec<(Loader, String)>,
}

impl JarInfo {
    pub fn loaders(&self) -> Vec<Loader> {
        let set: BTreeSet<Loader> = self.entries.iter().map(|(loader, _)| *loader).collect();
        set.into_iter().collect()
    }

    /// Метадані, які прочитає завантажувач збірки (`None` — мод не для нього).
    /// `legacy` — збірка на Minecraft до 1.13: Forge там читає лише mcmod.info.
    pub fn mods_for(&self, pack: &str, legacy: bool) -> Option<&[ModMeta]> {
        if legacy && pack == "forge" {
            if let Some(mods) = &self.legacy {
                return Some(mods.as_slice());
            }
        }
        let order: &[Loader] = match pack {
            "fabric" => &[Loader::Fabric],
            "forge" => &[Loader::Forge],
            "neoforge" => &[Loader::NeoForge, Loader::Forge],
            "quilt" => &[Loader::Quilt, Loader::Fabric],
            _ => &[],
        };
        order
            .iter()
            .find_map(|want| self.entries.iter().find(|(loader, _)| loader == want))
            .map(|(_, mods)| mods.as_slice())
    }

    /// Головний мод jar для списку в панелі.
    pub fn primary(&self, pack: &str, legacy: bool) -> Option<&ModMeta> {
        self.mods_for(pack, legacy)
            .filter(|mods| !mods.is_empty())
            .or_else(|| self.entries.iter().map(|(_, mods)| mods.as_slice()).find(|mods| !mods.is_empty()))
            .or(self.legacy.as_deref())
            .and_then(|mods| mods.first())
    }

    /// Завантажувач, чиї метадані читає збірка (для фільтра помилок розбору).
    fn chosen(&self, pack: &str) -> Option<Loader> {
        let order: &[Loader] = match pack {
            "fabric" => &[Loader::Fabric],
            "forge" => &[Loader::Forge],
            "neoforge" => &[Loader::NeoForge, Loader::Forge],
            "quilt" => &[Loader::Quilt, Loader::Fabric],
            _ => &[],
        };
        order.iter().copied().find(|want| self.entries.iter().any(|(loader, _)| loader == want))
    }
}

fn text(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// `"id": ">=1.0"` або `"id": [">=1.0", "<0.5"]` (масив — «або»).
fn fabric_ranges(value: &Value) -> (VersionReq, String) {
    match value {
        Value::String(s) => (VersionReq::fabric(s), s.clone()),
        Value::Array(items) => {
            let raws: Vec<String> = items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
            let mut req: Option<VersionReq> = None;
            for raw in &raws {
                let next = VersionReq::fabric(raw);
                req = Some(match req {
                    None => next,
                    Some(current) => current.or(next),
                });
            }
            (req.unwrap_or_default(), raws.join(" || "))
        }
        _ => (VersionReq::any(), "*".to_string()),
    }
}

pub fn parse_fabric(text_json: &str) -> Result<ModMeta, String> {
    let value: Value = serde_json::from_str(text_json).map_err(|e| format!("fabric.mod.json: {e}"))?;
    let id = text(&value, "id");
    if id.is_empty() {
        return Err("fabric.mod.json: немає поля id".to_string());
    }
    let mut meta = ModMeta {
        name: text(&value, "name"),
        version: text(&value, "version"),
        id,
        ..ModMeta::default()
    };
    for (key, kind) in [("depends", DepKind::Required), ("breaks", DepKind::Breaks), ("conflicts", DepKind::Conflicts)] {
        let Some(map) = value.get(key).and_then(Value::as_object) else {
            continue;
        };
        for (dep_id, range) in map {
            let (req, raw) = fabric_ranges(range);
            if dep_id == "minecraft" && kind == DepKind::Required {
                meta.minecraft = Some((raw, req));
                continue;
            }
            meta.deps.push(Dep { id: dep_id.to_lowercase(), range: req, raw, kind });
        }
    }
    if let Some(list) = value.get("provides").and_then(Value::as_array) {
        meta.provides = list.iter().filter_map(|v| v.as_str()).map(str::to_lowercase).collect();
    }
    Ok(meta)
}

fn quilt_dep(item: &Value, kind: DepKind) -> Option<Dep> {
    match item {
        Value::String(id) => Some(Dep { id: id.to_lowercase(), range: VersionReq::any(), raw: "*".into(), kind }),
        Value::Object(map) => {
            let id = map.get("id")?.as_str()?.to_lowercase();
            let optional = map.get("optional").and_then(Value::as_bool) == Some(true);
            let (range, raw) = map.get("versions").map(fabric_ranges).unwrap_or((VersionReq::any(), "*".into()));
            let kind = if optional && kind == DepKind::Required { DepKind::Optional } else { kind };
            Some(Dep { id, range, raw, kind })
        }
        _ => None,
    }
}

pub fn parse_quilt(text_json: &str) -> Result<ModMeta, String> {
    let value: Value = serde_json::from_str(text_json).map_err(|e| format!("quilt.mod.json: {e}"))?;
    let loader = value.get("quilt_loader").ok_or("quilt.mod.json: немає quilt_loader")?;
    let id = text(loader, "id");
    if id.is_empty() {
        return Err("quilt.mod.json: немає поля id".to_string());
    }
    let mut meta = ModMeta {
        name: loader.get("metadata").map(|m| text(m, "name")).unwrap_or_default(),
        version: text(loader, "version"),
        id,
        ..ModMeta::default()
    };
    for (key, kind) in [("depends", DepKind::Required), ("breaks", DepKind::Breaks)] {
        for item in loader.get(key).and_then(Value::as_array).into_iter().flatten() {
            let Some(dep) = quilt_dep(item, kind) else { continue };
            if dep.id == "minecraft" && dep.kind == DepKind::Required {
                meta.minecraft = Some((dep.raw, dep.range));
            } else {
                meta.deps.push(dep);
            }
        }
    }
    for item in loader.get("provides").and_then(Value::as_array).into_iter().flatten() {
        let id = item.as_str().or_else(|| item.get("id").and_then(Value::as_str));
        if let Some(id) = id {
            meta.provides.push(id.to_lowercase());
        }
    }
    Ok(meta)
}

fn toml_text(table: &toml::Table, key: &str) -> String {
    match table.get(key) {
        Some(toml::Value::String(s)) => s.trim().to_string(),
        Some(toml::Value::Integer(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// `META-INF/mods.toml` (Forge) і `META-INF/neoforge.mods.toml` (NeoForge).
/// `jar_version` — `Implementation-Version` з MANIFEST.MF для `${file.jarVersion}`.
pub fn parse_mods_toml(source: &str, jar_version: &str) -> Result<Vec<ModMeta>, String> {
    let table: toml::Table = source.parse().map_err(|e: toml::de::Error| format!("mods.toml: {}", e.message()))?;
    let mut mods: Vec<ModMeta> = Vec::new();
    for item in table.get("mods").and_then(toml::Value::as_array).into_iter().flatten() {
        let Some(entry) = item.as_table() else { continue };
        let id = toml_text(entry, "modId").to_lowercase();
        if id.is_empty() {
            continue;
        }
        let mut version = toml_text(entry, "version");
        if version.contains("${file.jarVersion}") {
            version = jar_version.to_string();
        }
        mods.push(ModMeta { name: toml_text(entry, "displayName"), version, id, ..ModMeta::default() });
    }
    if mods.is_empty() {
        return Err("mods.toml: немає жодного [[mods]] з modId".to_string());
    }
    if let Some(deps) = table.get("dependencies").and_then(toml::Value::as_table) {
        for (owner, list) in deps {
            let owner = owner.to_lowercase();
            let index = mods.iter().position(|m| m.id == owner).unwrap_or(0);
            for item in list.as_array().into_iter().flatten() {
                let Some(dep) = item.as_table() else { continue };
                let id = toml_text(dep, "modId").to_lowercase();
                if id.is_empty() {
                    continue;
                }
                let raw = toml_text(dep, "versionRange");
                let range = VersionReq::maven(&raw);
                let kind = match toml_text(dep, "type").to_lowercase().as_str() {
                    "required" => DepKind::Required,
                    "optional" => DepKind::Optional,
                    "incompatible" => DepKind::Breaks,
                    "discouraged" => DepKind::Conflicts,
                    _ => match dep.get("mandatory").and_then(toml::Value::as_bool) {
                        Some(false) => DepKind::Optional,
                        _ => DepKind::Required,
                    },
                };
                if id == "minecraft" {
                    mods[index].minecraft = Some((raw, range));
                } else {
                    mods[index].deps.push(Dep { id, range, raw, kind });
                }
            }
        }
    }
    Ok(mods)
}

/// `mcmod.info` (Forge 1.7–1.12): масив або `{"modList": [...]}`.
pub fn parse_mcmod(source: &str) -> Result<Vec<ModMeta>, String> {
    let value: Value = serde_json::from_str(source).map_err(|e| format!("mcmod.info: {e}"))?;
    let list = match &value {
        Value::Array(items) => items.clone(),
        Value::Object(map) => map.get("modList").and_then(Value::as_array).cloned().unwrap_or_default(),
        _ => Vec::new(),
    };
    let mut mods = Vec::new();
    for item in &list {
        let id = text(item, "modid").to_lowercase();
        if id.is_empty() {
            continue;
        }
        let mut meta = ModMeta { name: text(item, "name"), version: text(item, "version"), id, legacy: true, ..ModMeta::default() };
        let mc = text(item, "mcversion");
        if let Some(core) = version_core(&mc).filter(|_| !mc.contains("${")) {
            // mcversion — одна версія; порівнюємо лише major.minor (1.12 = 1.12.x).
            let prefix: Vec<u64> = core.iter().copied().take(2).collect();
            let upper = bump(&prefix, prefix.len() - 1);
            meta.minecraft = Some((mc, VersionReq { alts: vec![Interval { lo: Some((prefix, true)), hi: Some((upper, false)) }] }));
        }
        for entry in item.get("requiredMods").and_then(Value::as_array).into_iter().flatten() {
            let Some(spec) = entry.as_str() else { continue };
            let (dep_id, raw) = spec.split_once('@').unwrap_or((spec, ""));
            let dep_id = dep_id.trim().to_lowercase();
            if dep_id.is_empty() {
                continue;
            }
            meta.deps.push(Dep { id: dep_id, range: VersionReq::maven(raw), raw: raw.to_string(), kind: DepKind::Required });
        }
        mods.push(meta);
    }
    Ok(mods)
}

fn read_entry(archive: &mut zip::ZipArchive<File>, name: &str) -> Option<Result<String, String>> {
    let entry = archive.by_name(name).ok()?;
    if entry.size() > META_LIMIT {
        return Some(Err(format!("{name}: завеликий файл метаданих")));
    }
    let mut bytes = Vec::new();
    Some(
        entry
            .take(META_LIMIT)
            .read_to_end(&mut bytes)
            .map(|_| String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_string())
            .map_err(|e| format!("{name}: {e}")),
    )
}

/// Implementation-Version з META-INF/MANIFEST.MF.
fn manifest_version(archive: &mut zip::ZipArchive<File>) -> String {
    match read_entry(archive, "META-INF/MANIFEST.MF") {
        Some(Ok(text)) => text
            .lines()
            .find_map(|line| line.strip_prefix("Implementation-Version:"))
            .map(|v| v.trim().to_string())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Відкриває jar і читає всі відомі файли метаданих. `Err` — архів пошкоджений.
pub fn read_jar(path: &Path, file: &str) -> Result<JarInfo, String> {
    let handle = File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(handle).map_err(|e| e.to_string())?;
    let mut info = JarInfo { file: file.to_string(), ..JarInfo::default() };
    info.optifine = file.to_lowercase().contains("optifine")
        || archive.file_names().any(|name| name.starts_with("optifine/") || name.starts_with("net/optifine/"));

    if let Some(result) = read_entry(&mut archive, "fabric.mod.json") {
        match result.and_then(|text| parse_fabric(&text)) {
            Ok(meta) => info.entries.push((Loader::Fabric, vec![meta])),
            Err(error) => {
                info.problems.push((Loader::Fabric, error));
                info.entries.push((Loader::Fabric, Vec::new()));
            }
        }
    }
    if let Some(result) = read_entry(&mut archive, "quilt.mod.json") {
        match result.and_then(|text| parse_quilt(&text)) {
            Ok(meta) => info.entries.push((Loader::Quilt, vec![meta])),
            Err(error) => {
                info.problems.push((Loader::Quilt, error));
                info.entries.push((Loader::Quilt, Vec::new()));
            }
        }
    }
    let jar_version = manifest_version(&mut archive);
    for (name, loader) in [("META-INF/neoforge.mods.toml", Loader::NeoForge), ("META-INF/mods.toml", Loader::Forge)] {
        if let Some(result) = read_entry(&mut archive, name) {
            match result.and_then(|text| parse_mods_toml(&text, &jar_version)) {
                Ok(mods) => info.entries.push((loader, mods)),
                Err(error) => {
                    info.problems.push((loader, error.replacen("mods.toml", name, 1)));
                    info.entries.push((loader, Vec::new()));
                }
            }
        }
    }
    if let Some(result) = read_entry(&mut archive, "mcmod.info") {
        // mcmod.info у старих модах часто невалідний JSON — сам Forge його пробачає.
        let mods = result.and_then(|text| parse_mcmod(&text)).unwrap_or_default();
        if !info.entries.iter().any(|(loader, _)| *loader == Loader::Forge) {
            info.entries.push((Loader::Forge, Vec::new()));
        }
        info.legacy = Some(mods);
    }
    // Сервіси ModLauncher / coremod без mods.toml (CustomSkinLoader Universal, бібліотеки):
    // завантажувач їх прийме, хоч modId і немає.
    let names: Vec<String> = archive.file_names().map(str::to_string).collect();
    let manifest = match read_entry(&mut archive, "META-INF/MANIFEST.MF") {
        Some(Ok(text)) => text,
        _ => String::new(),
    };
    let forge_hint = names.iter().any(|n| {
        n.starts_with("META-INF/services/net.minecraftforge.") || n == "META-INF/services/cpw.mods.modlauncher.api.ITransformationService"
    }) || ["FMLCorePlugin", "TweakClass", "FMLModType"].iter().any(|key| manifest.contains(key));
    let neoforge_hint = names.iter().any(|n| n.starts_with("META-INF/services/net.neoforged."));
    for (hint, loader) in [(forge_hint, Loader::Forge), (neoforge_hint, Loader::NeoForge)] {
        if hint && !info.entries.iter().any(|(l, _)| *l == loader) {
            info.entries.push((loader, Vec::new()));
        }
    }
    Ok(info)
}

/* ═══════════════════════════ звіт ═══════════════════════════ */

#[derive(Serialize, Clone, Debug)]
pub struct Issue {
    pub code: &'static str,
    pub title: String,
    pub title_en: String,
    pub files: Vec<String>,
    pub hint: String,
    pub hint_en: String,
}

#[derive(Serialize, Default, Debug)]
pub struct Report {
    pub critical: Vec<Issue>,
    pub warnings: Vec<Issue>,
    /// Перевірено jar у mods/ (без вимкнених).
    pub jars: usize,
    /// Знайдено модів (modId) у цих jar.
    pub mods: usize,
    pub disabled: usize,
    pub configs: usize,
}

impl Report {
    #[cfg(test)]
    pub fn ok(&self) -> bool {
        self.critical.is_empty() && self.warnings.is_empty()
    }
}

fn issue(code: &'static str, title: (String, String), files: Vec<String>, hint: (&str, &str)) -> Issue {
    Issue { code, title: title.0, title_en: title.1, files, hint: hint.0.to_string(), hint_en: hint.1.to_string() }
}

fn walk(dir: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((current, prefix)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let relative = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                stack.push((entry.path(), relative));
            } else if kind.is_file() {
                out.push((relative, entry.metadata().map(|m| m.len()).unwrap_or(0)));
            }
        }
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
}

fn mb(size: u64) -> u64 {
    size / (1024 * 1024)
}

/// Повна перевірка збірки в `base` (папка з `pack/` і `manifest.json`).
/// `minecraft` і `loader` — значення з форми метаданих (ще не збережені у manifest.json).
pub fn check(base: &Path, minecraft: &str, loader: &str) -> Report {
    let mut report = Report::default();
    let pack = base.join("pack");
    let files = walk(&pack);
    let loader = loader.trim().to_lowercase();
    let minecraft = minecraft.trim();

    // ── manifest.json ──
    match std::fs::read_to_string(base.join("manifest.json")) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value) => {
                let empty = value.get("files").and_then(Value::as_array).map_or(true, Vec::is_empty);
                if empty {
                    report.warnings.push(issue(
                        "manifest-empty",
                        ("manifest.json порожній: у ньому немає файлів".into(), "manifest.json is empty: it lists no files".into()),
                        vec!["manifest.json".into()],
                        ("Публікація заповнить його заново з вмісту pack/.", "Publishing rebuilds it from pack/."),
                    ));
                }
            }
            Err(error) => report.critical.push(issue(
                "manifest-broken",
                (format!("manifest.json пошкоджений: {error}"), format!("manifest.json is corrupted: {error}")),
                vec!["manifest.json".into()],
                (
                    "Виправ JSON вручну або віднови файл з git: у ньому зберігаються посилання на файли з GitHub Releases.",
                    "Fix the JSON by hand or restore it from git: it keeps the GitHub Releases links.",
                ),
            )),
        },
        Err(_) => report.warnings.push(issue(
            "manifest-empty",
            ("manifest.json ще не створено".into(), "manifest.json does not exist yet".into()),
            vec!["manifest.json".into()],
            ("Його створить перша публікація.", "The first publish creates it."),
        )),
    }

    if files.is_empty() {
        report.critical.push(issue(
            "pack-empty",
            ("Папка pack/ порожня".into(), "The pack/ folder is empty".into()),
            vec!["pack/".into()],
            ("Додай моди, конфіги чи інші файли збірки.", "Add mods, configs or other modpack files."),
        ));
        return report;
    }

    // ── файли: розмір, архіви, конфіги ──
    let mut big = Vec::new();
    let mut empty_jars = Vec::new();
    let mut broken_jars = Vec::new();
    let mut broken_zips = Vec::new();
    let mut bad_configs = Vec::new();
    let mut jars: Vec<JarInfo> = Vec::new();
    for (relative, size) in &files {
        let path = pack.join(relative);
        let lower = relative.to_lowercase();
        if *size >= BIG_FILE {
            big.push(format!("pack/{relative} ({} МБ)", mb(*size)));
        }
        let top_mod = lower.starts_with("mods/") && relative.matches('/').count() == 1;
        if top_mod && lower.ends_with(".jar.disabled") {
            report.disabled += 1;
            continue;
        }
        if top_mod && lower.ends_with(".jar") {
            if *size == 0 {
                empty_jars.push(format!("pack/{relative}"));
                continue;
            }
            match read_jar(&path, relative.trim_start_matches("mods/")) {
                Ok(info) => jars.push(info),
                Err(error) => broken_jars.push(format!("pack/{relative}: {error}")),
            }
            continue;
        }
        if (lower.starts_with("resourcepacks/") || lower.starts_with("shaderpacks/")) && lower.ends_with(".zip") {
            let valid = *size > 0 && File::open(&path).ok().and_then(|f| zip::ZipArchive::new(f).ok()).is_some();
            if !valid {
                broken_zips.push(format!("pack/{relative}"));
            }
            continue;
        }
        if lower.starts_with("config/") && (lower.ends_with(".json") || lower.ends_with(".toml")) && *size <= CONFIG_LIMIT {
            report.configs += 1;
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let source = String::from_utf8_lossy(&bytes);
            let source = source.trim_start_matches('\u{feff}');
            let error = if lower.ends_with(".json") {
                if source.trim().is_empty() {
                    None
                } else {
                    serde_json::from_str::<Value>(source).err().map(|e| e.to_string())
                }
            } else {
                source.parse::<toml::Table>().err().map(|e| e.message().to_string())
            };
            if let Some(error) = error {
                bad_configs.push(format!("pack/{relative}: {error}"));
            }
        }
    }
    if !big.is_empty() {
        report.critical.push(issue(
            "big-file",
            ("Файли понад 100 МБ без посилання на GitHub Releases".into(), "Files over 100 MB without a GitHub Releases link".into()),
            big,
            (
                "GitHub не прийме такий файл. Завантаж його в GitHub Releases і вкажи пряме посилання в менеджері модів (поле URL).",
                "GitHub rejects such files. Upload it to GitHub Releases and set the direct link in the mods manager (URL field).",
            ),
        ));
    }
    if !empty_jars.is_empty() || !broken_jars.is_empty() {
        let mut list = empty_jars;
        list.extend(broken_jars);
        report.critical.push(issue(
            "broken-jar",
            ("Пошкоджені або порожні .jar".into(), "Broken or empty .jar files".into()),
            list,
            (
                "Завантаж мод заново з CurseForge / Modrinth: битий архів зупинить гру ще на старті.",
                "Re-download the mod from CurseForge / Modrinth: a broken archive stops the game at startup.",
            ),
        ));
    }
    if !broken_zips.is_empty() {
        report.warnings.push(issue(
            "broken-zip",
            ("Пошкоджені або порожні .zip ресурспаків / шейдерів".into(), "Broken or empty resource / shader pack .zip files".into()),
            broken_zips,
            ("Гра такий пак просто не покаже; заміни файл.", "The game will just skip such a pack; replace the file."),
        ));
    }
    if !bad_configs.is_empty() {
        report.warnings.push(issue(
            "bad-config",
            ("Синтаксичні помилки в конфігах".into(), "Syntax errors in configs".into()),
            bad_configs,
            (
                "Мод може скинути такий конфіг до стандартного або впасти. Виправ файл у вкладці «Конфіги».",
                "The mod may reset such a config or crash. Fix it in the Configs tab.",
            ),
        ));
    }

    check_mods(&mut report, &jars, minecraft, &loader);
    report
}

fn check_mods(report: &mut Report, jars: &[JarInfo], minecraft: &str, loader: &str) {
    report.jars = jars.len();
    if jars.is_empty() {
        return;
    }
    if loader == "vanilla" {
        report.critical.push(issue(
            "loader-vanilla",
            ("У збірці Vanilla є моди".into(), "A Vanilla modpack contains mods".into()),
            jars.iter().map(|j| format!("mods/{}", j.file)).collect(),
            ("Обери завантажувач (Forge, NeoForge чи Fabric) у метаданих або прибери моди.", "Pick a loader (Forge, NeoForge or Fabric) in the metadata or remove the mods."),
        ));
        return;
    }
    let legacy = loader == "forge" && version_core(minecraft).is_some_and(|core| cmp_core(&core, &[1, 13]).is_lt());
    let pack_label = match loader {
        "fabric" => "Fabric",
        "forge" => "Forge",
        "neoforge" => "NeoForge",
        "quilt" => "Quilt",
        other => other,
    };

    // ── завантажувач ──
    let mut wrong = Vec::new();
    let mut soft = Vec::new();
    let mut unknown = Vec::new();
    let mut problems = Vec::new();
    for jar in jars {
        let chosen = jar.chosen(loader);
        problems.extend(jar.problems.iter().filter(|(l, _)| Some(*l) == chosen).map(|(_, p)| format!("mods/{}: {p}", jar.file)));
        let loaders = jar.loaders();
        if loaders.is_empty() {
            // У збірках до 1.13 coremod-и й бібліотеки без метаданих — звична річ.
            if !legacy {
                unknown.push(format!("mods/{}", jar.file));
            }
            continue;
        }
        if jar.mods_for(loader, legacy).is_some() {
            if loader == "neoforge" && !loaders.contains(&Loader::NeoForge) {
                soft.push(format!("mods/{} (Forge)", jar.file));
            }
            continue;
        }
        let names: Vec<&str> = loaders.iter().map(|l| l.label()).collect();
        wrong.push(format!("mods/{} ({})", jar.file, names.join(" / ")));
    }
    if !wrong.is_empty() {
        report.critical.push(issue(
            "loader-mismatch",
            (format!("Моди для іншого завантажувача у збірці {pack_label}"), format!("Mods for another loader in a {pack_label} modpack")),
            wrong,
            (
                "Заміни їх версіями для потрібного завантажувача або прибери. Fabric-моди не працюють на Forge і навпаки.",
                "Replace them with builds for the right loader or remove them. Fabric mods don't run on Forge and vice versa.",
            ),
        ));
    }
    if !soft.is_empty() {
        report.warnings.push(issue(
            "loader-forge-on-neoforge",
            ("Forge-моди у збірці NeoForge".into(), "Forge mods in a NeoForge modpack".into()),
            soft,
            ("NeoForge 1.20.1 їх завантажить, новіші версії — ні. Краще взяти збірки для NeoForge.", "NeoForge 1.20.1 loads them, newer versions don't. Prefer NeoForge builds."),
        ));
    }
    if !unknown.is_empty() {
        report.warnings.push(issue(
            "no-metadata",
            ("Не вдалося визначити мод (немає метаданих)".into(), "Couldn't identify the mod (no metadata)".into()),
            unknown,
            (
                "Це може бути бібліотека, coremod старої версії чи не мод узагалі. Перевір, що файл справді потрібен.",
                "It may be a library, an old coremod or not a mod at all. Make sure the file is needed.",
            ),
        ));
    }
    if !problems.is_empty() {
        report.warnings.push(issue(
            "bad-metadata",
            ("Помилки у файлах метаданих модів".into(), "Errors in mod metadata files".into()),
            problems,
            ("Завантажувач може відмовитися читати такий мод. Онови мод до свіжої версії.", "The loader may refuse such a mod. Update it to a newer build."),
        ));
    }

    // ── моди, які прочитає завантажувач збірки ──
    let active: Vec<(&JarInfo, &ModMeta)> = jars
        .iter()
        .filter_map(|jar| jar.mods_for(loader, legacy).map(|mods| (jar, mods)))
        .flat_map(|(jar, mods)| mods.iter().map(move |m| (jar, m)))
        .collect();
    report.mods = active.len();

    // дублікати modId
    let mut by_id: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (jar, meta) in &active {
        let files = by_id.entry(meta.id.as_str()).or_default();
        if !files.contains(&jar.file.as_str()) {
            files.push(jar.file.as_str());
        }
    }
    for (id, files) in &by_id {
        if files.len() > 1 {
            report.critical.push(issue(
                "duplicate-modid",
                (format!("Дублікат мода «{id}»"), format!("Duplicate mod \"{id}\"")),
                files.iter().map(|f| format!("mods/{f}")).collect(),
                ("Залиш лише одну (найновішу) версію мода — з дублікатами гра не запуститься.", "Keep only one (the newest) copy — the game won't start with duplicates."),
            ));
        }
    }

    // версія Minecraft
    let pack_core = version_core(minecraft);
    let mut mc_bad = Vec::new();
    let mut mc_soft = Vec::new();
    if let Some(pack_core) = &pack_core {
        for (jar, meta) in &active {
            let Some((raw, req)) = &meta.minecraft else { continue };
            if req.matches(minecraft) != Some(false) {
                continue;
            }
            // Той самий major.minor (1.20 vs 1.20.1) — часто лише надто суворий діапазон.
            let same_line = req.alts.iter().any(|alt| {
                let probe = alt.lo.as_ref().or(alt.hi.as_ref()).map(|(v, _)| v.clone()).unwrap_or_default();
                probe.iter().take(2).eq(pack_core.iter().take(2))
            });
            let line = format!("mods/{} — {} потребує Minecraft {raw}", jar.file, meta.id);
            if same_line || meta.legacy {
                mc_soft.push(line);
            } else {
                mc_bad.push(line);
            }
        }
    }
    if !mc_bad.is_empty() {
        report.critical.push(issue(
            "minecraft-mismatch",
            (format!("Моди для іншої версії Minecraft (збірка — {minecraft})"), format!("Mods for another Minecraft version (modpack is {minecraft})")),
            mc_bad,
            ("Завантаж версії модів саме для цієї версії Minecraft.", "Download the mod builds for this exact Minecraft version."),
        ));
    }
    if !mc_soft.is_empty() {
        report.warnings.push(issue(
            "minecraft-range",
            (format!("Діапазон версій Minecraft не включає {minecraft}"), format!("Minecraft range doesn't include {minecraft}")),
            mc_soft,
            ("Мод для сусідньої версії тієї ж гілки: може працювати, але краще взяти точну збірку.", "A build for a neighbouring version of the same line: may work, but the exact build is safer."),
        ));
    }

    // залежності й конфлікти
    let mut present: BTreeMap<String, (&str, &str)> = BTreeMap::new(); // id → (версія, файл)
    for (jar, meta) in &active {
        present.insert(meta.id.clone(), (meta.version.as_str(), jar.file.as_str()));
        for provided in &meta.provides {
            present.entry(provided.clone()).or_insert((meta.version.as_str(), jar.file.as_str()));
        }
    }
    let alias = |id: &str| -> Option<String> {
        match id {
            "fabric" => Some("fabric-api".into()),
            "fabric-api" => Some("fabric".into()),
            _ => None,
        }
    };
    let lookup = |id: &str| present.get(id).copied().or_else(|| alias(id).and_then(|a| present.get(&a).copied()));
    let mut missing = Vec::new();
    let mut missing_soft = Vec::new();
    let mut wrong_version = Vec::new();
    let mut breaks = Vec::new();
    let mut conflicts = Vec::new();
    for (jar, meta) in &active {
        for dep in &meta.deps {
            if BUILTIN_IDS.contains(&dep.id.as_str()) {
                continue;
            }
            let found = lookup(&dep.id);
            let range = if dep.raw.trim().is_empty() { "*".to_string() } else { dep.raw.clone() };
            match dep.kind {
                DepKind::Required => match found {
                    None => {
                        let line = format!("mods/{} — {} потребує «{}» {range}", jar.file, meta.id, dep.id);
                        if meta.legacy {
                            missing_soft.push(line);
                        } else {
                            missing.push(line);
                        }
                    }
                    Some((version, file)) => {
                        if dep.range.matches(version) == Some(false) {
                            wrong_version.push(format!("mods/{} — {} потребує «{}» {range}, є {version} (mods/{file})", jar.file, meta.id, dep.id));
                        }
                    }
                },
                DepKind::Breaks | DepKind::Conflicts => {
                    let Some((version, file)) = found else { continue };
                    if file == jar.file || dep.range.matches(version) == Some(false) {
                        continue;
                    }
                    let line = format!("mods/{} ({}) ↔ mods/{file} ({} {version})", jar.file, meta.id, dep.id);
                    if dep.kind == DepKind::Breaks {
                        breaks.push(line);
                    } else {
                        conflicts.push(line);
                    }
                }
                DepKind::Optional => {}
            }
        }
    }
    if !missing.is_empty() {
        report.critical.push(issue(
            "missing-dependency",
            ("Відсутні обов'язкові залежності".into(), "Missing required dependencies".into()),
            missing,
            ("Додай вказані моди (бібліотеки) у mods/ — без них гра не запуститься.", "Add the listed mods (libraries) to mods/ — the game won't start without them."),
        ));
    }
    if !missing_soft.is_empty() {
        report.warnings.push(issue(
            "missing-dependency-legacy",
            ("Можливо відсутні залежності (за mcmod.info)".into(), "Possibly missing dependencies (per mcmod.info)".into()),
            missing_soft,
            ("mcmod.info старих модів буває неточним — перевір, чи справді потрібен цей мод.", "Old mods' mcmod.info can be inaccurate — check whether the mod is really needed."),
        ));
    }
    if !wrong_version.is_empty() {
        report.warnings.push(issue(
            "dependency-version",
            ("Невідповідні версії залежностей".into(), "Dependency version mismatch".into()),
            wrong_version,
            ("Онови залежність до версії з потрібного діапазону.", "Update the dependency to a version within the required range."),
        ));
    }
    if !breaks.is_empty() {
        report.critical.push(issue(
            "breaks",
            ("Несумісні моди (breaks / incompatible)".into(), "Incompatible mods (breaks / incompatible)".into()),
            breaks,
            ("Автор мода прямо заборонив цю комбінацію: прибери один із модів.", "The mod author explicitly forbids this pair: remove one of them."),
        ));
    }
    if !conflicts.is_empty() {
        report.warnings.push(issue(
            "conflicts",
            ("Небажані поєднання модів (conflicts / discouraged)".into(), "Discouraged mod combinations (conflicts / discouraged)".into()),
            conflicts,
            ("Збірка запуститься, але можливі баги. Перевір у грі або прибери один із модів.", "The pack will start, but bugs are possible. Test in game or remove one of them."),
        ));
    }

    // OptiFine + Sodium / Rubidium / Embeddium
    let optifine: Vec<&JarInfo> = jars
        .iter()
        .filter(|jar| jar.optifine || jar.mods_for(loader, legacy).is_some_and(|mods| mods.iter().any(|m| m.id == "optifine")))
        .collect();
    if !optifine.is_empty() {
        let rivals: Vec<String> = OPTIFINE_RIVALS
            .iter()
            .filter_map(|id| present.get(*id).map(|(_, file)| format!("mods/{file} ({id})")))
            .collect();
        if !rivals.is_empty() {
            let mut files: Vec<String> = optifine.iter().map(|jar| format!("mods/{} (OptiFine)", jar.file)).collect();
            files.extend(rivals);
            report.critical.push(issue(
                "optifine-sodium",
                ("OptiFine разом із Sodium / Rubidium / Embeddium".into(), "OptiFine together with Sodium / Rubidium / Embeddium".into()),
                files,
                (
                    "Вони замінюють той самий рендер і не працюють разом. Прибери OptiFine (для шейдерів — Oculus / Iris) або рендер-мод.",
                    "Both replace the renderer and can't run together. Remove OptiFine (use Oculus / Iris for shaders) or the renderer mod.",
                ),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct TempPack(std::path::PathBuf);

    impl TempPack {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("mb-debugger-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("pack/mods")).unwrap();
            std::fs::create_dir_all(dir.join("pack/config")).unwrap();
            std::fs::write(dir.join("manifest.json"), r#"{"files":[{"path":"mods/x.jar"}]}"#).unwrap();
            TempPack(dir)
        }

        fn jar(&self, file: &str, entries: &[(&str, &str)]) {
            let out = File::create(self.0.join("pack/mods").join(file)).unwrap();
            let mut zip = zip::ZipWriter::new(out);
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, body) in entries {
                zip.start_file(*name, options).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }

        fn fabric(&self, file: &str, body: &str) {
            self.jar(file, &[("fabric.mod.json", body)]);
        }
    }

    impl Drop for TempPack {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn codes(issues: &[Issue]) -> Vec<&'static str> {
        issues.iter().map(|i| i.code).collect()
    }

    #[test]
    fn version_ranges() {
        assert_eq!(VersionReq::fabric(">=1.20 <1.21").matches("1.20.1"), Some(true));
        assert_eq!(VersionReq::fabric(">=1.20 <1.21").matches("1.21"), Some(false));
        assert_eq!(VersionReq::fabric("1.20.x").matches("1.20.4"), Some(true));
        assert_eq!(VersionReq::fabric("1.20.x").matches("1.19.2"), Some(false));
        assert_eq!(VersionReq::fabric("~1.20.1").matches("1.20.6"), Some(true));
        assert_eq!(VersionReq::fabric("~1.20.1").matches("1.21"), Some(false));
        assert_eq!(VersionReq::fabric("^0.5.2").matches("0.5.9"), Some(true));
        assert_eq!(VersionReq::fabric("^0.5.2").matches("0.6.0"), Some(false));
        assert_eq!(VersionReq::fabric("*").matches("anything"), Some(true));
        assert_eq!(VersionReq::fabric("1.20.1").matches("1.20.1"), Some(true));
        assert_eq!(VersionReq::maven("[1.20,1.21)").matches("1.20.1"), Some(true));
        assert_eq!(VersionReq::maven("[1.20,1.21)").matches("1.21"), Some(false));
        assert_eq!(VersionReq::maven("[1.20.1]").matches("1.20.1"), Some(true));
        assert_eq!(VersionReq::maven("[1.20.1]").matches("1.20.2"), Some(false));
        assert_eq!(VersionReq::maven("[47,)").matches("47.2.0"), Some(true));
        assert_eq!(VersionReq::maven("(,1.0]").matches("1.0.1"), Some(false));
        assert_eq!(VersionReq::maven("[1.0,2.0),[3.0,)").matches("3.5"), Some(true));
        assert_eq!(VersionReq::maven("[1.0,2.0),[3.0,)").matches("2.5"), Some(false));
        assert_eq!(VersionReq::maven("1.0").matches("0.1"), Some(true), "версія без дужок — будь-яка");
        assert_eq!(VersionReq::maven("[1.0,)").matches("${file.jarVersion}"), None);
        assert_eq!(version_core("v0.5.1+mc1.20.1"), Some(vec![0, 5, 1]));
    }

    #[test]
    fn duplicate_mod_ids_are_critical() {
        let pack = TempPack::new("dup");
        pack.fabric("sodium-a.jar", r#"{"id":"sodium","version":"0.5.0","depends":{"minecraft":"1.20.x"}}"#);
        pack.fabric("sodium-b.jar", r#"{"id":"sodium","version":"0.5.3","depends":{"minecraft":"1.20.x"}}"#);
        let report = check(&pack.0, "1.20.1", "fabric");
        let dup = report.critical.iter().find(|i| i.code == "duplicate-modid").expect("duplicate");
        assert_eq!(dup.files, vec!["mods/sodium-a.jar", "mods/sodium-b.jar"]);
    }

    #[test]
    fn minecraft_and_loader_mismatch() {
        let pack = TempPack::new("mc");
        pack.fabric("old.jar", r#"{"id":"old","version":"1.0","depends":{"minecraft":">=1.19 <1.20"}}"#);
        pack.fabric("near.jar", r#"{"id":"near","version":"1.0","depends":{"minecraft":"1.20.4"}}"#);
        pack.jar(
            "forgeonly.jar",
            &[("META-INF/mods.toml", "modLoader=\"javafml\"\nloaderVersion=\"[47,)\"\n[[mods]]\nmodId=\"forgeonly\"\nversion=\"1.0\"\n")],
        );
        let report = check(&pack.0, "1.20.1", "fabric");
        let critical = codes(&report.critical);
        assert!(critical.contains(&"minecraft-mismatch"), "{critical:?}");
        assert!(critical.contains(&"loader-mismatch"), "{critical:?}");
        let mc = report.critical.iter().find(|i| i.code == "minecraft-mismatch").unwrap();
        assert_eq!(mc.files.len(), 1);
        assert!(mc.files[0].starts_with("mods/old.jar"));
        // 1.20.4 при збірці 1.20.1 — та сама гілка: лише попередження.
        assert!(codes(&report.warnings).contains(&"minecraft-range"));
        let loader = report.critical.iter().find(|i| i.code == "loader-mismatch").unwrap();
        assert_eq!(loader.files, vec!["mods/forgeonly.jar (Forge)"]);

        // Той самий Forge-мод у збірці Forge — без зауважень щодо завантажувача.
        let report = check(&pack.0, "1.20.1", "forge");
        let loader = report.critical.iter().find(|i| i.code == "loader-mismatch").unwrap();
        assert!(loader.files.iter().all(|f| !f.contains("forgeonly")));
    }

    #[test]
    fn missing_and_wrong_version_dependencies() {
        let pack = TempPack::new("deps");
        pack.jar(
            "create.jar",
            &[(
                "META-INF/mods.toml",
                r#"modLoader="javafml"
loaderVersion="[47,)"
[[mods]]
modId="create"
version="0.5.1"
displayName="Create"
[[dependencies.create]]
modId="flywheel"
mandatory=true
versionRange="[0.6.10,0.6.11)"
[[dependencies.create]]
modId="minecraft"
mandatory=true
versionRange="[1.20.1,1.20.2)"
[[dependencies.create]]
modId="jei"
mandatory=false
versionRange="[1,)"
[[dependencies.create]]
modId="geckolib"
type="required"
versionRange="[4.2,)"
"#,
            )],
        );
        pack.jar(
            "flywheel.jar",
            &[("META-INF/mods.toml", "modLoader=\"javafml\"\nloaderVersion=\"[47,)\"\n[[mods]]\nmodId=\"flywheel\"\nversion=\"0.6.9\"\n")],
        );
        let report = check(&pack.0, "1.20.1", "forge");
        let missing = report.critical.iter().find(|i| i.code == "missing-dependency").expect("missing");
        assert_eq!(missing.files.len(), 1, "{:?}", missing.files);
        assert!(missing.files[0].contains("geckolib"));
        assert!(!missing.files.iter().any(|f| f.contains("jei")), "необов'язкова залежність");
        let version = report.warnings.iter().find(|i| i.code == "dependency-version").expect("version");
        assert!(version.files[0].contains("flywheel") && version.files[0].contains("0.6.9"));
        assert!(!codes(&report.critical).contains(&"minecraft-mismatch"));
    }

    #[test]
    fn breaks_conflicts_and_optifine() {
        let pack = TempPack::new("breaks");
        pack.fabric("sodium.jar", r#"{"id":"sodium","version":"0.5.3","breaks":{"optifabric":"*"},"conflicts":{"iris":"<1.6"}}"#);
        pack.fabric("optifabric.jar", r#"{"id":"optifabric","version":"1.13.0"}"#);
        pack.fabric("iris.jar", r#"{"id":"iris","version":"1.5.2"}"#);
        pack.jar("OptiFine_1.20.1_HD_U_I6.jar", &[("optifine/Config.class", "x")]);
        let report = check(&pack.0, "1.20.1", "fabric");
        let breaks = report.critical.iter().find(|i| i.code == "breaks").expect("breaks");
        assert_eq!(breaks.files, vec!["mods/sodium.jar (sodium) ↔ mods/optifabric.jar (optifabric 1.13.0)"]);
        assert!(codes(&report.warnings).contains(&"conflicts"));
        let optifine = report.critical.iter().find(|i| i.code == "optifine-sodium").expect("optifine");
        assert!(optifine.files.iter().any(|f| f.contains("OptiFine")));
        assert!(optifine.files.iter().any(|f| f.contains("sodium")));
    }

    #[test]
    fn integrity_checks() {
        let pack = TempPack::new("integrity");
        std::fs::write(pack.0.join("pack/mods/broken.jar"), b"not a zip").unwrap();
        std::fs::write(pack.0.join("pack/mods/empty.jar"), b"").unwrap();
        std::fs::write(pack.0.join("pack/mods/off.jar.disabled"), b"whatever").unwrap();
        std::fs::write(pack.0.join("pack/config/bad.json"), b"{\"a\": 1,,}").unwrap();
        std::fs::write(pack.0.join("pack/config/bad.toml"), b"key = = 1").unwrap();
        std::fs::write(pack.0.join("pack/config/good.toml"), b"key = 1").unwrap();
        std::fs::write(pack.0.join("manifest.json"), b"{\"files\": []}").unwrap();
        let report = check(&pack.0, "1.20.1", "forge");
        let broken = report.critical.iter().find(|i| i.code == "broken-jar").expect("broken");
        assert_eq!(broken.files.len(), 2);
        let configs = report.warnings.iter().find(|i| i.code == "bad-config").expect("configs");
        assert_eq!(configs.files.len(), 2);
        assert!(codes(&report.warnings).contains(&"manifest-empty"));
        assert_eq!(report.disabled, 1);
        assert_eq!(report.configs, 3);

        std::fs::write(pack.0.join("manifest.json"), b"{broken").unwrap();
        assert!(codes(&check(&pack.0, "1.20.1", "forge").critical).contains(&"manifest-broken"));
    }

    #[test]
    fn legacy_forge_and_service_jars() {
        let pack = TempPack::new("legacy");
        // 1.12.2: Forge читає mcmod.info, а не (випадковий) mods.toml.
        pack.jar(
            "geckolib-1.12.2.jar",
            &[
                ("mcmod.info", r#"[{"modid":"geckolib3","name":"GeckoLib","version":"3.0.31","mcversion":"1.12.2"}]"#),
                ("META-INF/mods.toml", "modLoader=\"javafml\"\n[[mods]]\nmodId=\"geckolib3\"\n[[dependencies.geckolib3]]\nmodId=\"minecraft\"\nmandatory=true\nversionRange=\"[1.15,1.16)\"\n"),
            ],
        );
        pack.jar("coremod.jar", &[("META-INF/MANIFEST.MF", "Manifest-Version: 1.0\nFMLCorePlugin: a.b.C\n")]);
        pack.jar("nashorn.jar", &[("org/x.class", "x")]);
        // Universal-jar: fabric.mod.json + сервіс ModLauncher для Forge.
        pack.jar(
            "csl.jar",
            &[
                ("fabric.mod.json", r#"{"id":"customskinloader","version":"15.1"}"#),
                ("META-INF/services/cpw.mods.modlauncher.api.ITransformationService", "x"),
                ("META-INF/neoforge.mods.toml", "[[broken"),
            ],
        );
        let report = check(&pack.0, "1.12.2", "forge");
        assert!(report.critical.is_empty(), "{:?}", report.critical);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let report = check(&pack.0, "1.20.1", "forge");
        assert!(!codes(&report.critical).contains(&"loader-mismatch"), "{:?}", report.critical);
        assert!(!codes(&report.warnings).contains(&"bad-metadata"), "помилка neoforge.mods.toml не стосується Forge");
    }

    #[test]
    fn clean_pack_has_no_issues() {
        let pack = TempPack::new("clean");
        pack.fabric("api.jar", r#"{"id":"fabric-api","version":"0.92.0","depends":{"minecraft":"~1.20.1"}}"#);
        pack.fabric("mod.jar", r#"{"id":"mymod","version":"1.0","depends":{"fabric":"*","fabricloader":">=0.14","minecraft":["1.20","1.20.1"]}}"#);
        let report = check(&pack.0, "1.20.1", "fabric");
        assert!(report.ok(), "{report:?}");
        assert_eq!(report.mods, 2);
        let info = read_jar(&pack.0.join("pack/mods/mod.jar"), "mod.jar").unwrap();
        assert_eq!(info.primary("fabric", false).unwrap().id, "mymod");
    }
}

/// Ручна перевірка на справжній збірці (лише читання):
/// `MB_REAL_PACK=<папка збірки> MB_REAL_MC=1.20.1 MB_REAL_LOADER=forge cargo test real_pack -- --ignored --nocapture`.
#[cfg(test)]
#[test]
#[ignore]
fn real_pack_report() {
    let Ok(base) = std::env::var("MB_REAL_PACK") else { return };
    let mc = std::env::var("MB_REAL_MC").unwrap_or_default();
    let loader = std::env::var("MB_REAL_LOADER").unwrap_or_default();
    let report = check(Path::new(&base), &mc, &loader);
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
