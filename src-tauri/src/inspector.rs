//! Інспектор власної збірки (Preflight): перевірка `mods/` до запуску гри.
//!
//! Читає метадані кожного `.jar` (`fabric.mod.json`, `quilt.mod.json`, `META-INF/mods.toml`,
//! `META-INF/neoforge.mods.toml`, `mcmod.info`) і знаходить:
//! * мод для іншого завантажувача (Forge-мод у Fabric-збірці);
//! * мод для іншої версії Minecraft;
//! * дублікати одного `modId`;
//! * пошкоджені архіви;
//! * відсутні обов'язкові залежності;
//! * замало виділеної ОЗП для такої кількості модів.
//!
//! Автовиправлення переносить проблемні файли в карантин
//! `instances/<id>/.launcher/backups/<час>/` разом із їхніми записами менеджера контенту;
//! «Відкотити» повертає все назад і прибирає докачані бібліотеки.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{fail, Result};
use crate::i18n::tr;
use crate::modpack::safe_pack_path;
use crate::mods::{self, ContentKind, ModRecord};
use crate::paths::Paths;

pub const BACKUPS: &str = "backups";
const NESTED_LIMIT: u64 = 16 * 1024 * 1024;
const META_LIMIT: u64 = 1024 * 1024;

// ───────────────────────────── метадані .jar ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
    /// `mods.toml` без явної залежності від forge/neoforge.
    ForgeLike,
    /// `mcmod.info` — Forge до 1.13.
    LegacyForge,
}

/// Діапазон версій Minecraft у синтаксисі файлу метаданих.
#[derive(Clone, Debug, PartialEq)]
pub enum McRange {
    /// Fabric / Quilt: `>=1.20 <1.20.3`, `1.21.x`, `~1.20.1`, масив = «або».
    Semver(Vec<String>),
    /// Forge / NeoForge (Maven): `[1.20,1.20.3)`.
    Maven(String),
    /// `mcmod.info`: точна версія або префікс.
    Legacy(String),
}

#[derive(Clone, Debug, Default)]
pub struct JarMeta {
    /// Основний id першим, далі `provides`.
    pub ids: Vec<String>,
    pub name: String,
    pub version: String,
    pub platforms: Vec<Platform>,
    pub minecraft: Vec<(Platform, McRange)>,
    /// Обов'язкові залежності: (платформа, id).
    pub depends: Vec<(Platform, String)>,
    /// id модів, вкладених у jar (Fabric API, Quilted Fabric API, jar-in-jar).
    pub nested: Vec<String>,
}

pub enum JarRead {
    Meta(JarMeta),
    /// Звичайна бібліотека без метаданих мода.
    Library,
    Corrupt(String),
}

fn lenient_json(bytes: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    serde_json::from_str(text).ok().or_else(|| {
        // Деякі автори лишають у fabric.mod.json сирі переноси рядків усередині рядків.
        let cleaned: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        serde_json::from_str(&cleaned).ok()
    })
}

fn str_of(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or("").trim().to_string()
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(list)) => list.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

/// Ці «залежності» дає сам завантажувач або JVM — їх не треба шукати в mods/.
fn is_builtin(id: &str) -> bool {
    matches!(
        id.to_ascii_lowercase().as_str(),
        "minecraft" | "java" | "fabricloader" | "fabric-loader" | "quilt_loader" | "quilt_base" | "forge" | "neoforge"
            | "fml" | "javafml" | "mcp" | "minecraftforge" | "lowcodefml" | "mixinextras" | "mixin"
    )
}

fn parse_fabric(value: &Value, meta: &mut JarMeta) {
    let id = str_of(value.get("id"));
    if id.is_empty() {
        return;
    }
    meta.ids.push(id);
    meta.ids.extend(strings(value.get("provides")));
    meta.name = str_of(value.get("name"));
    meta.version = str_of(value.get("version"));
    meta.platforms.push(Platform::Fabric);
    if let Some(Value::Object(depends)) = value.get("depends") {
        for (dep, range) in depends {
            if dep == "minecraft" {
                meta.minecraft.push((Platform::Fabric, McRange::Semver(strings(Some(range)))));
            } else if !is_builtin(dep) {
                meta.depends.push((Platform::Fabric, dep.clone()));
            }
        }
    }
}

fn parse_quilt(value: &Value, meta: &mut JarMeta) {
    let Some(loader) = value.get("quilt_loader") else {
        return;
    };
    let id = str_of(loader.get("id"));
    if id.is_empty() {
        return;
    }
    if !meta.ids.contains(&id) {
        meta.ids.insert(0, id);
    }
    for provided in loader.get("provides").and_then(Value::as_array).into_iter().flatten() {
        let id = provided.as_str().map(str::to_string).unwrap_or_else(|| str_of(provided.get("id")));
        if !id.is_empty() {
            meta.ids.push(id);
        }
    }
    if meta.version.is_empty() {
        meta.version = str_of(loader.get("version"));
    }
    meta.platforms.push(Platform::Quilt);
    for dep in loader.get("depends").and_then(Value::as_array).into_iter().flatten() {
        let (id, optional, versions) = match dep {
            Value::String(id) => (id.clone(), false, Vec::new()),
            object => (
                str_of(object.get("id")),
                object.get("optional").and_then(Value::as_bool).unwrap_or(false),
                strings(object.get("versions")),
            ),
        };
        if id == "minecraft" {
            if !versions.is_empty() {
                meta.minecraft.push((Platform::Quilt, McRange::Semver(versions)));
            }
        } else if !optional && !id.is_empty() && !is_builtin(&id) {
            meta.depends.push((Platform::Quilt, id));
        }
    }
}

/// Мінімальний розбір TOML `mods.toml`: таблиці `[[mods]]` і `[[dependencies.<id>]]`.
fn parse_mods_toml(text: &str, neoforge_file: bool, meta: &mut JarMeta) {
    #[derive(Default)]
    struct Dep {
        id: String,
        required: Option<bool>,
        range: String,
    }
    let mut section = String::new();
    let mut ids: Vec<String> = Vec::new();
    let mut deps: Vec<Dep> = Vec::new();
    let mut version = String::new();
    let mut name = String::new();
    let mut in_multiline = false;
    for raw in text.lines() {
        let line = raw.trim();
        if in_multiline {
            if line.contains("'''") || line.contains("\"\"\"") {
                in_multiline = false;
            }
            continue;
        }
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            // «[[mods]] #mandatory» — коментар після заголовка таблиці.
            let header = line.split('#').next().unwrap_or(line).trim();
            section = header.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            if section.starts_with("dependencies.") {
                deps.push(Dep { required: None, ..Dep::default() });
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if (value.starts_with("'''") || value.starts_with("\"\"\"")) && value.len() >= 3 && !value[3..].contains(&value[..3]) {
            in_multiline = true;
            continue;
        }
        let value = value.split(" #").next().unwrap_or(value).trim().trim_matches(|c| c == '"' || c == '\'').to_string();
        if section == "mods" {
            match key {
                "modId" => ids.push(value),
                "version" if version.is_empty() => version = value,
                "displayName" if name.is_empty() => name = value,
                _ => {}
            }
        } else if section.starts_with("dependencies.") {
            if let Some(dep) = deps.last_mut() {
                match key {
                    "modId" => dep.id = value,
                    "mandatory" => dep.required = Some(value == "true"),
                    "type" => dep.required = Some(value.eq_ignore_ascii_case("required")),
                    "versionRange" => dep.range = value,
                    _ => {}
                }
            }
        }
    }
    if ids.is_empty() {
        return;
    }
    let depends_on = |loader: &str| deps.iter().any(|d| d.id.eq_ignore_ascii_case(loader));
    let platform = if neoforge_file || depends_on("neoforge") {
        Platform::NeoForge
    } else if depends_on("forge") {
        Platform::Forge
    } else {
        Platform::ForgeLike
    };
    for id in ids {
        if !meta.ids.contains(&id) {
            meta.ids.push(id);
        }
    }
    if meta.version.is_empty() {
        meta.version = version;
    }
    if meta.name.is_empty() {
        meta.name = name;
    }
    if !meta.platforms.contains(&platform) {
        meta.platforms.push(platform);
    }
    for dep in deps {
        if dep.id.is_empty() {
            continue;
        }
        if dep.id == "minecraft" {
            if !dep.range.is_empty() {
                meta.minecraft.push((platform, McRange::Maven(dep.range)));
            }
        } else if dep.required.unwrap_or(false) && !is_builtin(&dep.id) {
            meta.depends.push((platform, dep.id));
        }
    }
}

fn parse_mcmod(value: &Value, meta: &mut JarMeta) {
    let list = match value {
        Value::Array(list) => list.clone(),
        object => object.get("modList").and_then(Value::as_array).cloned().unwrap_or_default(),
    };
    let mut found = false;
    for entry in &list {
        let id = str_of(entry.get("modid"));
        if id.is_empty() {
            continue;
        }
        found = true;
        if !meta.ids.contains(&id) {
            meta.ids.push(id);
        }
        if meta.name.is_empty() {
            meta.name = str_of(entry.get("name"));
        }
        if meta.version.is_empty() {
            meta.version = str_of(entry.get("version"));
        }
        let mc = str_of(entry.get("mcversion"));
        if !mc.is_empty() {
            meta.minecraft.push((Platform::LegacyForge, McRange::Legacy(mc)));
        }
        for dep in strings(entry.get("requiredMods")) {
            let id = dep.split('@').next().unwrap_or("").trim().to_string();
            if !id.is_empty() && !is_builtin(&id) {
                meta.depends.push((Platform::LegacyForge, id));
            }
        }
    }
    if found && !meta.platforms.contains(&Platform::LegacyForge) {
        meta.platforms.push(Platform::LegacyForge);
    }
}

fn read_entry<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>, name: &str, limit: u64) -> Option<Vec<u8>> {
    let entry = archive.by_name(name).ok()?;
    if entry.size() > limit {
        return None;
    }
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry.take(limit).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// id модів у вкладених jar (лише один рівень — цього досить для Fabric API і QFAPI).
fn nested_ids<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>, files: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for file in files.iter().take(200) {
        let Some(bytes) = read_entry(archive, file, NESTED_LIMIT) else {
            continue;
        };
        let Ok(mut inner) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else {
            continue;
        };
        let mut meta = JarMeta::default();
        if let Some(value) = read_entry(&mut inner, "fabric.mod.json", META_LIMIT).and_then(|b| lenient_json(&b)) {
            parse_fabric(&value, &mut meta);
        }
        if let Some(value) = read_entry(&mut inner, "quilt.mod.json", META_LIMIT).and_then(|b| lenient_json(&b)) {
            parse_quilt(&value, &mut meta);
        }
        out.extend(meta.ids);
    }
    out
}

pub fn read_jar_from<R: Read + std::io::Seek>(reader: R) -> JarRead {
    let mut archive = match zip::ZipArchive::new(reader) {
        Ok(archive) => archive,
        Err(error) => return JarRead::Corrupt(error.to_string()),
    };
    let mut meta = JarMeta::default();
    let mut nested_files: Vec<String> = Vec::new();
    if let Some(bytes) = read_entry(&mut archive, "fabric.mod.json", META_LIMIT) {
        match lenient_json(&bytes) {
            Some(value) => {
                parse_fabric(&value, &mut meta);
                for jar in value.get("jars").and_then(Value::as_array).into_iter().flatten() {
                    nested_files.push(str_of(jar.get("file")));
                }
            }
            None => return JarRead::Corrupt("fabric.mod.json".into()),
        }
    }
    if let Some(value) = read_entry(&mut archive, "quilt.mod.json", META_LIMIT).and_then(|b| lenient_json(&b)) {
        parse_quilt(&value, &mut meta);
        let jars = value.get("quilt_loader").and_then(|l| l.get("jars")).and_then(Value::as_array);
        for jar in jars.into_iter().flatten() {
            nested_files.push(jar.as_str().map(str::to_string).unwrap_or_else(|| str_of(jar.get("file"))));
        }
    }
    if let Some(bytes) = read_entry(&mut archive, "META-INF/neoforge.mods.toml", META_LIMIT) {
        parse_mods_toml(&String::from_utf8_lossy(&bytes), true, &mut meta);
    }
    if let Some(bytes) = read_entry(&mut archive, "META-INF/mods.toml", META_LIMIT) {
        parse_mods_toml(&String::from_utf8_lossy(&bytes), false, &mut meta);
    }
    if let Some(value) = read_entry(&mut archive, "mcmod.info", META_LIMIT).and_then(|b| lenient_json(&b)) {
        parse_mcmod(&value, &mut meta);
    }
    // Forge jar-in-jar: META-INF/jarjar/metadata.json.
    if let Some(value) = read_entry(&mut archive, "META-INF/jarjar/metadata.json", META_LIMIT).and_then(|b| lenient_json(&b)) {
        for jar in value.get("jars").and_then(Value::as_array).into_iter().flatten() {
            if let Some(artifact) = jar.get("identifier").and_then(|i| i.get("artifact")).and_then(Value::as_str) {
                meta.nested.push(artifact.to_string());
            }
        }
    }
    // Сервіси ModLauncher і coremod-и (CustomSkinLoader Universal): Forge/NeoForge приймуть
    // такий jar, навіть якщо в ньому лише fabric.mod.json.
    let names: Vec<String> = archive.file_names().map(str::to_string).collect();
    let manifest = read_entry(&mut archive, "META-INF/MANIFEST.MF", META_LIMIT)
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .unwrap_or_default();
    let forge_hint = names.iter().any(|n| {
        n.starts_with("META-INF/services/net.minecraftforge.") || n == "META-INF/services/cpw.mods.modlauncher.api.ITransformationService"
    }) || ["FMLCorePlugin", "TweakClass", "FMLModType"].iter().any(|key| manifest.contains(key));
    let neoforge_hint = names.iter().any(|n| n.starts_with("META-INF/services/net.neoforged."));
    if !meta.ids.is_empty() {
        let hinted = [
            (forge_hint, Platform::ForgeLike),
            (forge_hint, Platform::LegacyForge),
            (neoforge_hint, Platform::NeoForge),
        ];
        for (hint, platform) in hinted {
            if hint && !meta.platforms.contains(&platform) {
                meta.platforms.push(platform);
            }
        }
    }
    nested_files.retain(|f| !f.is_empty());
    if !nested_files.is_empty() {
        let ids = nested_ids(&mut archive, &nested_files);
        meta.nested.extend(ids);
    }
    if meta.ids.is_empty() {
        return JarRead::Library;
    }
    JarRead::Meta(meta)
}

pub fn read_jar(path: &Path) -> JarRead {
    match std::fs::File::open(path) {
        Ok(file) => read_jar_from(std::io::BufReader::new(file)),
        Err(error) => JarRead::Corrupt(error.to_string()),
    }
}

// ───────────────────────────── версії Minecraft ─────────────────────────────

/// Числові частини релізної версії: «1.20.1» → [1, 20, 1]. Снапшоти — `None`.
fn release_parts(version: &str) -> Option<Vec<u64>> {
    let core = version.trim().split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    core.split('.').map(|p| p.parse().ok()).collect()
}

fn cmp_parts(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    for i in 0..len {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x.cmp(&y);
        }
    }
    std::cmp::Ordering::Equal
}

/// Один компаратор Fabric/Quilt-діапазону. `None` — не вдалося розібрати.
fn semver_term(mc: &[u64], term: &str) -> Option<bool> {
    use std::cmp::Ordering::*;
    let term = term.trim();
    if term.is_empty() || term == "*" {
        return Some(true);
    }
    let (op, rest) = [">=", "<=", ">", "<", "=", "~", "^"]
        .iter()
        .find_map(|op| term.strip_prefix(op).map(|rest| (*op, rest.trim())))
        .unwrap_or(("", term));
    // x-діапазон: 1.20.x / 1.20.*
    let core = rest.split(['-', '+']).next().unwrap_or(rest);
    let pieces: Vec<&str> = core.split('.').collect();
    if let Some(wild) = pieces.iter().position(|p| *p == "x" || *p == "X" || *p == "*") {
        let prefix: Option<Vec<u64>> = pieces[..wild].iter().map(|p| p.parse().ok()).collect();
        let prefix = prefix?;
        return Some(mc.len() >= prefix.len() && mc[..prefix.len()] == prefix[..]);
    }
    let bound = release_parts(rest)?;
    let order = cmp_parts(mc, &bound);
    Some(match op {
        ">=" => order != Less,
        "<=" => order != Greater,
        ">" => order == Greater,
        "<" => order == Less,
        "~" => {
            // ~1.20.1 → >=1.20.1 <1.21
            let upper = vec![bound.first().copied().unwrap_or(0), bound.get(1).copied().unwrap_or(0) + 1];
            order != Less && cmp_parts(mc, &upper) == Less
        }
        "^" => {
            let upper = vec![bound.first().copied().unwrap_or(0) + 1];
            order != Less && cmp_parts(mc, &upper) == Less
        }
        _ => order == Equal,
    })
}

fn semver_matches(mc: &[u64], alternatives: &[String]) -> Option<bool> {
    if alternatives.is_empty() {
        return Some(true);
    }
    let mut unknown = false;
    for alternative in alternatives {
        for any in alternative.split("||") {
            let mut all = Some(true);
            for term in any.split_whitespace() {
                match semver_term(mc, term) {
                    Some(true) => {}
                    Some(false) => {
                        all = Some(false);
                        break;
                    }
                    None => all = None,
                }
            }
            match all {
                Some(true) => return Some(true),
                None => unknown = true,
                Some(false) => {}
            }
        }
    }
    if unknown {
        None
    } else {
        Some(false)
    }
}

/// Maven-діапазон Forge: `[1.20,1.20.3)`, `[1.20.1]`, `[1.19,1.20),[1.21,)`. Без дужок — м'яка вимога.
fn maven_matches(mc: &[u64], range: &str) -> Option<bool> {
    let range = range.trim();
    if range.contains('$') {
        return None;
    }
    if range.is_empty() || range == "*" || !range.starts_with(['[', '(']) {
        return Some(true);
    }
    let mut rest = range;
    let mut unknown = false;
    while let Some(start) = rest.find(['[', '(']) {
        let after = &rest[start..];
        let Some(end) = after.find([']', ')']) else {
            return None;
        };
        let body = &after[1..end];
        let (open, close) = (&after[..1], &after[end..=end]);
        let result = if let Some((low, high)) = body.split_once(',') {
            let low_ok = match low.trim() {
                "" => Some(true),
                low => release_parts(low).map(|b| {
                    let o = cmp_parts(mc, &b);
                    if open == "[" { o.is_ge() } else { o.is_gt() }
                }),
            };
            let high_ok = match high.trim() {
                "" => Some(true),
                high => release_parts(high).map(|b| {
                    let o = cmp_parts(mc, &b);
                    if close == "]" { o.is_le() } else { o.is_lt() }
                }),
            };
            match (low_ok, high_ok) {
                (Some(a), Some(b)) => Some(a && b),
                _ => None,
            }
        } else {
            release_parts(body).map(|b| cmp_parts(mc, &b).is_eq())
        };
        match result {
            Some(true) => return Some(true),
            None => unknown = true,
            Some(false) => {}
        }
        rest = &after[end + 1..];
    }
    if unknown {
        None
    } else {
        Some(false)
    }
}

fn legacy_matches(mc: &[u64], declared: &str) -> Option<bool> {
    let declared = declared.trim();
    if declared.contains('$') || declared.is_empty() {
        return None;
    }
    if declared.starts_with(['[', '(']) {
        return maven_matches(mc, declared);
    }
    let mut any = false;
    for part in declared.split(',') {
        let Some(bound) = release_parts(part) else {
            return None;
        };
        any = true;
        if mc.len() >= bound.len() && mc[..bound.len()] == bound[..] {
            return Some(true);
        }
    }
    any.then_some(false)
}

/// Чи підходить мод цій версії Minecraft. `None` — не вдалося визначити (снапшот, шаблон).
pub fn minecraft_matches(mc: &str, range: &McRange) -> Option<bool> {
    let parts = release_parts(mc)?;
    match range {
        McRange::Semver(list) => semver_matches(&parts, list),
        McRange::Maven(text) => maven_matches(&parts, text),
        McRange::Legacy(text) => legacy_matches(&parts, text),
    }
}

/// Чи може цей завантажувач збірки завантажити мод для `platform`.
pub fn platform_fits(loader: &str, mc: &str, platform: Platform) -> bool {
    let legacy = release_parts(mc).is_some_and(|p| cmp_parts(&p, &[1, 13]).is_lt());
    let before_neo_split = release_parts(mc).is_some_and(|p| cmp_parts(&p, &[1, 20, 5]).is_lt());
    match (loader, platform) {
        ("fabric", Platform::Fabric) => true,
        ("quilt", Platform::Fabric | Platform::Quilt) => true,
        ("forge", Platform::Forge | Platform::ForgeLike) => !legacy,
        ("forge", Platform::LegacyForge) => legacy,
        ("neoforge", Platform::NeoForge) => true,
        // NeoForge 1.20.1 — це форк Forge; до 1.20.5 NeoForge теж читав mods.toml.
        ("neoforge", Platform::ForgeLike) => before_neo_split,
        ("neoforge", Platform::Forge) => mc == "1.20.1",
        _ => false,
    }
}

// ───────────────────────────── звіт ─────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Issue {
    /// `loader` | `minecraft` | `duplicate` | `corrupt` | `dependency` | `ram`
    pub kind: String,
    /// `error` | `warning`
    pub severity: String,
    /// Файл у mods/ (для `dependency` — мод, якому бракує залежності).
    #[serde(default)]
    pub file: String,
    /// Назва мода або id відсутньої залежності.
    #[serde(default)]
    pub subject: String,
    /// Подробиці: завантажувачі мода, потрібна версія, id залежності, рекомендована ОЗП…
    #[serde(default)]
    pub detail: String,
    /// Автовиправлення вміє це полагодити.
    pub fixable: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Report {
    pub mods: usize,
    pub errors: usize,
    pub warnings: usize,
    pub issues: Vec<Issue>,
    /// Є резервна копія, яку можна відкотити.
    pub can_rollback: bool,
    /// Відбиток mods/ (імена, розміри, час зміни) — для кешу.
    #[serde(default)]
    pub fingerprint: String,
}

struct Scanned {
    file: String,
    modified: u64,
    read: JarRead,
}

fn platform_label(platform: Platform) -> &'static str {
    match platform {
        Platform::Fabric => "Fabric",
        Platform::Quilt => "Quilt",
        Platform::Forge | Platform::ForgeLike | Platform::LegacyForge => "Forge",
        Platform::NeoForge => "NeoForge",
    }
}

fn range_label(range: &McRange) -> String {
    match range {
        McRange::Semver(list) => list.join(" | "),
        McRange::Maven(text) | McRange::Legacy(text) => text.clone(),
    }
}

/// Рекомендована ОЗП (МБ) за кількістю модів.
pub fn recommended_ram(mods: usize) -> Option<u32> {
    match mods {
        0..=30 => None,
        31..=80 => Some(4096),
        81..=150 => Some(6144),
        _ => Some(8192),
    }
}

fn version_key(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

/// Аналіз уже прочитаних jar — чиста функція, щоб її легко було тестувати.
fn analyze(jars: Vec<Scanned>, mc: &str, loader: &str, ram_mb: u32) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut usable: Vec<(&Scanned, &JarMeta)> = Vec::new();
    for jar in &jars {
        match &jar.read {
            JarRead::Corrupt(reason) => issues.push(Issue {
                kind: "corrupt".into(),
                severity: "error".into(),
                file: jar.file.clone(),
                subject: jar.file.clone(),
                detail: reason.chars().take(160).collect(),
                fixable: true,
            }),
            JarRead::Library => {}
            JarRead::Meta(meta) => {
                let name = if meta.name.is_empty() { meta.ids[0].clone() } else { meta.name.clone() };
                if !meta.platforms.iter().any(|p| platform_fits(loader, mc, *p)) {
                    let mut labels: Vec<&str> = meta.platforms.iter().map(|p| platform_label(*p)).collect();
                    labels.dedup();
                    issues.push(Issue {
                        kind: "loader".into(),
                        severity: "error".into(),
                        file: jar.file.clone(),
                        subject: name,
                        detail: labels.join(", "),
                        fixable: true,
                    });
                    continue;
                }
                let relevant: Vec<&McRange> = meta
                    .minecraft
                    .iter()
                    .filter(|(p, _)| platform_fits(loader, mc, *p))
                    .map(|(_, r)| r)
                    .collect();
                if let Some(range) = relevant.iter().find(|r| minecraft_matches(mc, r) == Some(false)) {
                    if !relevant.iter().any(|r| minecraft_matches(mc, r) != Some(false)) {
                        issues.push(Issue {
                            kind: "minecraft".into(),
                            severity: "error".into(),
                            file: jar.file.clone(),
                            subject: name,
                            detail: range_label(range),
                            fixable: true,
                        });
                        continue;
                    }
                }
                usable.push((jar, meta));
            }
        }
    }

    // Дублікати: лишаємо найновішу версію (за версією мода, далі — за часом зміни файлу).
    let mut by_id: HashMap<String, Vec<(&Scanned, &JarMeta)>> = HashMap::new();
    for (jar, meta) in &usable {
        by_id.entry(meta.ids[0].to_ascii_lowercase()).or_default().push((jar, meta));
    }
    let mut dropped: HashSet<String> = HashSet::new();
    let mut ids: Vec<&String> = by_id.keys().collect();
    ids.sort();
    for id in ids {
        let group = &by_id[id];
        if group.len() < 2 {
            continue;
        }
        let keep = group
            .iter()
            .max_by(|a, b| {
                version_key(&a.1.version)
                    .cmp(&version_key(&b.1.version))
                    .then(a.0.modified.cmp(&b.0.modified))
                    .then(b.0.file.cmp(&a.0.file))
            })
            .map(|(jar, _)| jar.file.clone())
            .unwrap_or_default();
        for (jar, meta) in group {
            if jar.file != keep {
                dropped.insert(jar.file.clone());
                issues.push(Issue {
                    kind: "duplicate".into(),
                    severity: "error".into(),
                    file: jar.file.clone(),
                    subject: if meta.name.is_empty() { meta.ids[0].clone() } else { meta.name.clone() },
                    detail: keep.clone(),
                    fixable: true,
                });
            }
        }
    }

    // Залежності: усе, що дають моди, які лишаються (з provides і вкладеними jar).
    let mut provided: HashSet<String> = HashSet::new();
    for (jar, meta) in &usable {
        if dropped.contains(&jar.file) {
            continue;
        }
        provided.extend(meta.ids.iter().map(|id| id.to_ascii_lowercase()));
        provided.extend(meta.nested.iter().map(|id| id.to_ascii_lowercase()));
    }
    let mut reported: HashSet<(String, String)> = HashSet::new();
    for (jar, meta) in &usable {
        if dropped.contains(&jar.file) {
            continue;
        }
        for (platform, dep) in &meta.depends {
            if !platform_fits(loader, mc, *platform) {
                continue;
            }
            let mut key = dep.to_ascii_lowercase();
            if provided.contains(&key) {
                continue;
            }
            // Модулі Fabric API («fabric-resource-loader-v0») постачає сам fabric-api:
            // без нього звітуємо одну залежність — fabric-api.
            if key.starts_with("fabric-") && !matches!(key.as_str(), "fabric-language-kotlin" | "fabric-api") {
                if provided.contains("fabric-api") {
                    continue;
                }
                key = "fabric-api".to_string();
            }
            if !reported.insert((jar.file.clone(), key.clone())) {
                continue;
            }
            issues.push(Issue {
                kind: "dependency".into(),
                severity: "error".into(),
                file: jar.file.clone(),
                subject: key.clone(),
                detail: if meta.name.is_empty() { meta.ids[0].clone() } else { meta.name.clone() },
                fixable: mods::check_api_id(&key).is_ok(),
            });
        }
    }

    if let Some(recommended) = recommended_ram(jars.len()) {
        if ram_mb < recommended {
            issues.push(Issue {
                kind: "ram".into(),
                severity: "warning".into(),
                file: String::new(),
                subject: format!("{ram_mb}"),
                detail: format!("{recommended}"),
                fixable: false,
            });
        }
    }
    issues
}

fn mods_dir(paths: &Paths, id: &str) -> PathBuf {
    paths.instance_dir(id).join("mods")
}

fn modified_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Увімкнені `.jar` у mods/: (ім'я, шлях, розмір, час зміни), за іменем.
fn list_jars(dir: &Path) -> Vec<(String, PathBuf, u64, u64)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() && name.to_ascii_lowercase().ends_with(".jar") {
            out.push((name, entry.path(), meta.len(), modified_secs(&meta)));
        }
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
}

fn fingerprint(jars: &[(String, PathBuf, u64, u64)], mc: &str, loader: &str, ram_mb: u32) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(format!("v1|{mc}|{loader}|{ram_mb}\n"));
    for (name, _, size, modified) in jars {
        hasher.update(format!("{name}|{size}|{modified}\n"));
    }
    hex::encode(&hasher.finalize()[..12])
}

fn cache_file(paths: &Paths, id: &str) -> PathBuf {
    paths.instance_meta(id).join("inspector.json")
}

/// Перевіряє збірку (блокуюча функція — викликати через `spawn_blocking`).
pub fn inspect(paths: &Paths, id: &str, mc: &str, loader: &str, ram_mb: u32) -> Report {
    let jars = list_jars(&mods_dir(paths, id));
    let print = fingerprint(&jars, mc, loader, ram_mb);
    let can_rollback = latest_backup(paths, id).is_some();
    if let Some(mut cached) = std::fs::read_to_string(cache_file(paths, id))
        .ok()
        .and_then(|text| serde_json::from_str::<Report>(&text).ok())
        .filter(|report| report.fingerprint == print)
    {
        cached.can_rollback = can_rollback;
        return cached;
    }
    let count = jars.len();
    let scanned: Vec<Scanned> = jars
        .into_iter()
        .map(|(file, path, _, modified)| Scanned { read: read_jar(&path), file, modified })
        .collect();
    // Horizon не запускає .jar-моди, тож їхні метадані й залежності не перевіряємо.
    let issues = if loader == "vanilla" || crate::horizon::is_horizon(loader) { Vec::new() } else { analyze(scanned, mc, loader, ram_mb) };
    let report = Report {
        mods: count,
        errors: issues.iter().filter(|i| i.severity == "error").count(),
        warnings: issues.iter().filter(|i| i.severity == "warning").count(),
        issues,
        can_rollback,
        fingerprint: print,
    };
    if let Ok(text) = serde_json::to_string(&report) {
        let _ = std::fs::create_dir_all(paths.instance_meta(id));
        let _ = std::fs::write(cache_file(paths, id), text);
    }
    report
}

// ───────────────────────────── карантин і відкат ─────────────────────────────

/// Опис резервної копії: що перенесено з mods/ і що докачано автовиправленням.
#[derive(Serialize, Deserialize, Default, Debug)]
pub struct Backup {
    /// Імена файлів, перенесених із mods/ у цю копію.
    pub moved: Vec<String>,
    /// Записи менеджера контенту перенесених файлів.
    #[serde(default)]
    pub records: Vec<ModRecord>,
    /// Файли, які автовиправлення докачало в mods/ (відкат їх прибирає).
    #[serde(default)]
    pub added: Vec<String>,
}

fn backups_dir(paths: &Paths, id: &str) -> PathBuf {
    paths.instance_meta(id).join(BACKUPS)
}

/// Найновіша резервна копія (`backups/<секунди>`).
pub fn latest_backup(paths: &Paths, id: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(backups_dir(paths, id)).ok()?;
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let stamp: u64 = name.parse().ok()?;
            e.path().join("backup.json").is_file().then_some((stamp, e.path()))
        })
        .max_by_key(|(stamp, _)| *stamp)
        .map(|(_, path)| path)
}

/// Ім'я файлу з backup.json — лише одне безпечне ім'я `.jar` без шляху.
fn safe_jar_name(name: &str) -> Option<String> {
    let path = safe_pack_path(name)?;
    let lower = name.to_ascii_lowercase();
    (path.components().count() == 1 && lower.ends_with(".jar")).then(|| name.to_string())
}

/// Переносить файли з mods/ у нову резервну копію. Повертає її шлях.
pub async fn quarantine(paths: &Paths, id: &str, files: &[String]) -> Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let dir = backups_dir(paths, id).join(stamp.to_string());
    tokio::fs::create_dir_all(&dir).await?;
    let source = mods_dir(paths, id);
    let mut backup = Backup::default();
    for file in files {
        let Some(name) = safe_jar_name(file) else {
            continue;
        };
        if tokio::fs::rename(source.join(&name), dir.join(&name)).await.is_ok() {
            backup.moved.push(name);
        }
    }
    let mut records = mods::load_records(paths, id, ContentKind::Mod).await;
    let moved: HashSet<String> = backup.moved.iter().map(|n| n.to_ascii_lowercase()).collect();
    backup.records = records.iter().filter(|r| moved.contains(&r.filename.to_ascii_lowercase())).cloned().collect();
    records.retain(|r| !moved.contains(&r.filename.to_ascii_lowercase()));
    mods::save_records(paths, id, ContentKind::Mod, &records).await?;
    save_backup(&dir, &backup).await?;
    Ok(dir)
}

pub async fn save_backup(dir: &Path, backup: &Backup) -> Result<()> {
    tokio::fs::write(dir.join("backup.json"), serde_json::to_vec_pretty(backup)?).await?;
    Ok(())
}

pub async fn load_backup(dir: &Path) -> Option<Backup> {
    let text = tokio::fs::read_to_string(dir.join("backup.json")).await.ok()?;
    serde_json::from_str(&text).ok()
}

/// Повертає найновішу резервну копію: перенесені файли — назад у mods/ (наявні не
/// перезаписуються), докачані — прибирає. Повертає кількість повернутих файлів.
pub async fn rollback(paths: &Paths, id: &str) -> Result<usize> {
    let Some(dir) = latest_backup(paths, id) else {
        return fail(tr("Немає змін, які можна відкотити", "There are no changes to roll back"));
    };
    let backup = load_backup(&dir).await.unwrap_or_default();
    let target = mods_dir(paths, id);
    tokio::fs::create_dir_all(&target).await?;
    for added in backup.added.iter().filter_map(|n| safe_jar_name(n)) {
        let _ = mods::remove(paths, id, ContentKind::Mod, &added).await;
    }
    let mut restored = 0;
    for name in backup.moved.iter().filter_map(|n| safe_jar_name(n)) {
        let destination = target.join(&name);
        if destination.exists() {
            continue;
        }
        if tokio::fs::rename(dir.join(&name), &destination).await.is_ok() {
            restored += 1;
        }
    }
    let mut records = mods::load_records(paths, id, ContentKind::Mod).await;
    for record in backup.records {
        if safe_jar_name(&record.filename).is_some()
            && target.join(&record.filename).is_file()
            && !records.iter().any(|r| r.filename.eq_ignore_ascii_case(&record.filename))
        {
            records.push(record);
        }
    }
    mods::save_records(paths, id, ContentKind::Mod, &records).await?;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn jar(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            for (name, bytes) in files {
                zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    fn meta_of(bytes: Vec<u8>) -> JarMeta {
        match read_jar_from(std::io::Cursor::new(bytes)) {
            JarRead::Meta(meta) => meta,
            JarRead::Library => panic!("library"),
            JarRead::Corrupt(e) => panic!("corrupt: {e}"),
        }
    }

    const MODS_TOML: &str = r#"modLoader="javafml" #mandatory
loaderVersion="[47,)"
license="MIT"
[[mods]]
modId="jei"
version="15.2.0.27"
displayName="Just Enough Items"
description='''
Item and recipe viewing mod.
[[mods]] inside a description must be ignored
'''
[[dependencies.jei]]
    modId="forge"
    mandatory=true
    versionRange="[47.1.3,)"
[[dependencies.jei]]
    modId="minecraft"
    mandatory=true
    versionRange="[1.20.1,1.20.2)"
[[dependencies.jei]]
    modId="architectury"
    type="required"
    versionRange="[9,)"
[[dependencies.jei]]
    modId="jade"
    mandatory=false
"#;

    #[test]
    fn reads_every_metadata_format() {
        let fabric = meta_of(jar(&[(
            "fabric.mod.json",
            br#"{"id":"sodium","name":"Sodium","version":"0.5.11","provides":["indium-compat"],
                "depends":{"fabricloader":">=0.15","minecraft":["1.21","1.21.1"],"fabric-api":"*","java":">=21"}}"#,
        )]));
        assert_eq!(fabric.ids, ["sodium", "indium-compat"]);
        assert_eq!(fabric.platforms, [Platform::Fabric]);
        assert_eq!(fabric.depends, [(Platform::Fabric, "fabric-api".to_string())]);
        assert_eq!(fabric.minecraft, [(Platform::Fabric, McRange::Semver(vec!["1.21".into(), "1.21.1".into()]))]);

        let forge = meta_of(jar(&[("META-INF/mods.toml", MODS_TOML.as_bytes())]));
        assert_eq!(forge.ids, ["jei"]);
        assert_eq!(forge.name, "Just Enough Items");
        assert_eq!(forge.platforms, [Platform::Forge]);
        assert_eq!(forge.minecraft, [(Platform::Forge, McRange::Maven("[1.20.1,1.20.2)".into()))]);
        assert_eq!(forge.depends, [(Platform::Forge, "architectury".to_string())]);

        let neo = meta_of(jar(&[(
            "META-INF/neoforge.mods.toml",
            b"[[mods]]\nmodId=\"jade\"\n[[dependencies.jade]]\nmodId=\"neoforge\"\ntype=\"required\"\n",
        )]));
        assert_eq!(neo.platforms, [Platform::NeoForge]);

        let quilt = meta_of(jar(&[(
            "quilt.mod.json",
            br#"{"quilt_loader":{"id":"qsl_mod","version":"1.0","depends":[{"id":"minecraft","versions":">=1.20"},"quilted_fabric_api",{"id":"modmenu","optional":true}]}}"#,
        )]));
        assert_eq!(quilt.platforms, [Platform::Quilt]);
        assert_eq!(quilt.depends, [(Platform::Quilt, "quilted_fabric_api".to_string())]);

        let legacy = meta_of(jar(&[("mcmod.info", br#"[{"modid":"lanserverproperties","name":"Lan Server Properties","mcversion":"1.12.2"}]"#)]));
        assert_eq!(legacy.platforms, [Platform::LegacyForge]);
        assert_eq!(legacy.minecraft, [(Platform::LegacyForge, McRange::Legacy("1.12.2".into()))]);
    }

    #[test]
    fn nested_fabric_modules_count_as_provided() {
        let inner = jar(&[("fabric.mod.json", br#"{"id":"fabric-resource-loader-v0","version":"1"}"#)]);
        let outer = meta_of(jar(&[
            ("fabric.mod.json", br#"{"id":"fabric-api","version":"0.92","jars":[{"file":"META-INF/jars/rl.jar"}]}"#),
            ("META-INF/jars/rl.jar", &inner),
        ]));
        assert_eq!(outer.nested, ["fabric-resource-loader-v0"]);
    }

    #[test]
    fn universal_jars_and_commented_headers() {
        let csl = meta_of(jar(&[
            ("fabric.mod.json", br#"{"id":"customskinloader","version":"15.1"}"#),
            ("META-INF/services/cpw.mods.modlauncher.api.ITransformationService", b"x"),
            ("META-INF/services/net.neoforged.neoforgespi.locating.IModLocator", b"x"),
        ]));
        for (loader, mc) in [("fabric", "1.21.1"), ("forge", "1.20.1"), ("forge", "1.12.2"), ("neoforge", "1.21.1")] {
            assert!(csl.platforms.iter().any(|p| platform_fits(loader, mc, *p)), "{loader} {mc}");
        }
        let toml = "[[mods]] #mandatory
modId = \"modernfix\" #mandatory
[[dependencies.modernfix]] #optional
modId = \"forge\" #mandatory
mandatory = true
";
        let modernfix = meta_of(jar(&[("META-INF/mods.toml", toml.as_bytes())]));
        assert_eq!((modernfix.ids.as_slice(), modernfix.platforms.as_slice()), (&["modernfix".to_string()][..], &[Platform::Forge][..]));
    }

    #[test]
    fn corrupt_and_plain_jars() {
        assert!(matches!(read_jar_from(std::io::Cursor::new(b"not a zip".to_vec())), JarRead::Corrupt(_)));
        assert!(matches!(read_jar_from(std::io::Cursor::new(jar(&[("a/B.class", b"x")]))), JarRead::Library));
    }

    #[test]
    fn fabric_ranges() {
        let semver = |list: &[&str]| McRange::Semver(list.iter().map(|s| s.to_string()).collect());
        assert_eq!(minecraft_matches("1.20.1", &semver(&[">=1.20 <1.20.3"])), Some(true));
        assert_eq!(minecraft_matches("1.20.4", &semver(&[">=1.20 <1.20.3"])), Some(false));
        assert_eq!(minecraft_matches("1.21.1", &semver(&["1.21", "1.21.1"])), Some(true));
        assert_eq!(minecraft_matches("1.21", &semver(&["1.21.x"])), Some(true));
        assert_eq!(minecraft_matches("1.20.6", &semver(&["~1.20.1"])), Some(true));
        assert_eq!(minecraft_matches("1.21", &semver(&["~1.20.1"])), Some(false));
        assert_eq!(minecraft_matches("1.21.4", &semver(&[">=1.21.2-"])), Some(true));
        assert_eq!(minecraft_matches("1.19.2", &semver(&["1.19.2 || 1.20.1"])), Some(true));
        assert_eq!(minecraft_matches("1.18.2", &semver(&["*"])), Some(true));
        assert_eq!(minecraft_matches("24w14a", &semver(&["1.21"])), None, "snapshots are not judged");
    }

    #[test]
    fn maven_and_legacy_ranges() {
        let maven = |s: &str| McRange::Maven(s.into());
        assert_eq!(minecraft_matches("1.20.1", &maven("[1.20,1.20.3)")), Some(true));
        assert_eq!(minecraft_matches("1.20.3", &maven("[1.20,1.20.3)")), Some(false));
        assert_eq!(minecraft_matches("1.21.1", &maven("[1.21,)")), Some(true));
        assert_eq!(minecraft_matches("1.20.1", &maven("[1.20.1]")), Some(true));
        assert_eq!(minecraft_matches("1.21", &maven("[1.19,1.20),[1.21,1.22)")), Some(true));
        assert_eq!(minecraft_matches("1.20.1", &maven("1.19")), Some(true), "soft requirement");
        assert_eq!(minecraft_matches("1.20.1", &maven("${mc_range}")), None);
        assert_eq!(minecraft_matches("1.12.2", &McRange::Legacy("1.12.2".into())), Some(true));
        assert_eq!(minecraft_matches("1.12.2", &McRange::Legacy("1.12".into())), Some(true));
        assert_eq!(minecraft_matches("1.16.5", &McRange::Legacy("1.12.2".into())), Some(false));
    }

    #[test]
    fn loaders_accept_compatible_platforms() {
        assert!(platform_fits("quilt", "1.20.1", Platform::Fabric));
        assert!(!platform_fits("fabric", "1.20.1", Platform::Forge));
        assert!(platform_fits("neoforge", "1.20.1", Platform::Forge));
        assert!(!platform_fits("neoforge", "1.21.1", Platform::Forge));
        assert!(platform_fits("forge", "1.12.2", Platform::LegacyForge));
        assert!(!platform_fits("forge", "1.20.1", Platform::LegacyForge));
    }

    fn scanned(file: &str, modified: u64, meta: JarMeta) -> Scanned {
        Scanned { file: file.into(), modified, read: JarRead::Meta(meta) }
    }

    fn fabric_mod(id: &str, version: &str, mc: &str, depends: &[&str]) -> JarMeta {
        JarMeta {
            ids: vec![id.into()],
            version: version.into(),
            platforms: vec![Platform::Fabric],
            minecraft: vec![(Platform::Fabric, McRange::Semver(vec![mc.into()]))],
            depends: depends.iter().map(|d| (Platform::Fabric, d.to_string())).collect(),
            ..JarMeta::default()
        }
    }

    #[test]
    fn finds_every_kind_of_problem() {
        let mut forge_only = fabric_mod("create", "0.5", "*", &[]);
        forge_only.platforms = vec![Platform::Forge];
        forge_only.minecraft.clear();
        let jars = vec![
            scanned("sodium-old.jar", 1, fabric_mod("sodium", "0.5.8", "1.20.1", &[])),
            scanned("sodium-new.jar", 2, fabric_mod("sodium", "0.5.11", "1.20.1", &[])),
            scanned("create.jar", 1, forge_only),
            scanned("future.jar", 1, fabric_mod("future", "1", ">=1.21", &[])),
            scanned("rei.jar", 1, fabric_mod("rei", "12", "1.20.1", &["cloth-config", "fabric-api", "fabric-key-binding-api-v1"])),
            Scanned { file: "broken.jar".into(), modified: 1, read: JarRead::Corrupt("eof".into()) },
        ];
        let issues = analyze(jars, "1.20.1", "fabric", 2048);
        let kinds: Vec<(&str, &str)> = issues.iter().map(|i| (i.kind.as_str(), i.file.as_str())).collect();
        assert!(kinds.contains(&("corrupt", "broken.jar")));
        assert!(kinds.contains(&("loader", "create.jar")));
        assert!(kinds.contains(&("minecraft", "future.jar")));
        assert!(kinds.contains(&("duplicate", "sodium-old.jar")), "the older version goes");
        assert!(!kinds.contains(&("duplicate", "sodium-new.jar")));
        let deps: Vec<&str> = issues.iter().filter(|i| i.kind == "dependency").map(|i| i.subject.as_str()).collect();
        assert_eq!(deps, ["cloth-config", "fabric-api"], "fabric modules are reported via fabric-api itself");
        assert!(!issues.iter().any(|i| i.kind == "ram"), "few mods — no RAM warning");
    }

    #[test]
    fn ram_warning_for_big_packs() {
        let jars: Vec<Scanned> = (0..90).map(|i| scanned(&format!("m{i}.jar"), 1, fabric_mod(&format!("m{i}"), "1", "*", &[]))).collect();
        let issues = analyze(jars, "1.20.1", "fabric", 3072);
        let ram = issues.iter().find(|i| i.kind == "ram").expect("ram issue");
        assert_eq!((ram.severity.as_str(), ram.detail.as_str()), ("warning", "6144"));
    }

    #[tokio::test]
    async fn quarantine_and_rollback_round_trip() {
        let root = std::env::temp_dir().join(format!("tp-inspect-{}", crate::config::new_id()));
        let paths = Paths::build(root.clone(), root.clone());
        let mods_dir = paths.instance_dir("pack").join("mods");
        std::fs::create_dir_all(&mods_dir).unwrap();
        for name in ["bad.jar", "good.jar"] {
            std::fs::write(mods_dir.join(name), name).unwrap();
        }
        let record = |f: &str| ModRecord { filename: f.into(), title: f.into(), ..Default::default() };
        mods::save_records(&paths, "pack", ContentKind::Mod, &[record("bad.jar"), record("good.jar")]).await.unwrap();

        let dir = quarantine(&paths, "pack", &["bad.jar".into(), "../escape.jar".into()]).await.unwrap();
        assert!(!mods_dir.join("bad.jar").exists() && dir.join("bad.jar").is_file());
        let records = mods::load_records(&paths, "pack", ContentKind::Mod).await;
        assert_eq!(records.len(), 1);

        // Автовиправлення докачало бібліотеку — відкат її прибирає.
        std::fs::write(mods_dir.join("lib.jar"), "lib").unwrap();
        let mut backup = load_backup(&dir).await.unwrap();
        backup.added.push("lib.jar".into());
        save_backup(&dir, &backup).await.unwrap();

        assert_eq!(rollback(&paths, "pack").await.unwrap(), 1);
        let restored = mods_dir.join("bad.jar").is_file();
        let lib_gone = !mods_dir.join("lib.jar").exists();
        let records = mods::load_records(&paths, "pack", ContentKind::Mod).await.len();
        let nothing_left = latest_backup(&paths, "pack").is_none();
        let _ = std::fs::remove_dir_all(&root);
        assert!(restored && lib_gone && nothing_left);
        assert_eq!(records, 2);
    }

    #[test]
    fn backup_entries_cannot_escape_mods() {
        assert_eq!(safe_jar_name("sodium.jar").as_deref(), Some("sodium.jar"));
        for bad in ["../x.jar", "..\\x.jar", "sub/x.jar", "C:x.jar", "x.txt", ".launcher", "CON.jar"] {
            assert!(safe_jar_name(bad).is_none(), "{bad}");
        }
    }
}
