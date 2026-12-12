//! Modrinth API v2 (https://api.modrinth.com/v2) — працює без ключа.

use std::time::Duration;

use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{fail, Context, Result};
use crate::i18n::tr;
use crate::mods::{
    pretty_label, Category, ContentKind, ModHit, ModVersion, Resolution, ResolvedFile, SearchPage,
    Target, PAGE,
};
use crate::util::Checksum;

const API: &str = "https://api.modrinth.com/v2";
const TIMEOUT: Duration = Duration::from_secs(20);

async fn get<T: DeserializeOwned>(client: &Client, path: &str, query: &[(&str, String)]) -> Result<T> {
    let response = client
        .get(format!("{API}{path}"))
        .query(query)
        .timeout(TIMEOUT)
        .send()
        .await?;
    if response.status().as_u16() == 404 {
        return fail(tr("Проєкт не знайдено на Modrinth", "Project not found on Modrinth"));
    }
    Ok(response.error_for_status()?.json::<T>().await?)
}

#[derive(Deserialize)]
struct Hit {
    project_id: String,
    #[serde(default)]
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    author: String,
    #[serde(default)]
    display_categories: Vec<String>,
    /// Версії Minecraft, для яких є файли (для готових збірок — показуємо найновішу).
    #[serde(default)]
    versions: Vec<String>,
    #[serde(default)]
    project_type: String,
}

#[derive(Deserialize)]
struct SearchResponse {
    hits: Vec<Hit>,
    #[serde(default)]
    total_hits: u64,
    #[serde(default)]
    offset: u64,
}

/// Фасети пошуку. `strict = false` — fallback для нішевих модів: лише тип проєкту й категорія,
/// без жорсткого фільтра версії гри та завантажувача.
pub fn search_facets(target: &Target, category: Option<&str>, strict: bool) -> Vec<serde_json::Value> {
    let mut facets = vec![json!([format!("project_type:{}", target.kind.modrinth_type())])];
    if strict {
        if !target.minecraft_version.is_empty() {
            facets.push(json!([format!("versions:{}", target.minecraft_version)]));
        }
        let loaders: Vec<String> = target
            .loaders()
            .iter()
            .map(|loader| format!("categories:{loader}"))
            .collect();
        if !loaders.is_empty() {
            facets.push(json!(loaders));
        }
    }
    if let Some(category) = category.filter(|c| !c.is_empty()) {
        facets.push(json!([format!("categories:{category}")]));
    }
    facets
}

pub async fn search(
    client: &Client,
    target: &Target,
    query: &str,
    category: Option<&str>,
    offset: u32,
    strict: bool,
) -> Result<SearchPage> {
    let facets = search_facets(target, category, strict);
    // Із запитом — релевантність (точна назва маловідомого мода не губиться під популярними).
    let index = if query.trim().is_empty() { "downloads" } else { "relevance" };
    let page: SearchResponse = get(
        client,
        "/search",
        &[
            ("query", query.trim().to_string()),
            ("facets", json!(facets).to_string()),
            ("index", index.to_string()),
            ("limit", PAGE.to_string()),
            ("offset", offset.to_string()),
        ],
    )
    .await?;
    Ok(SearchPage {
        total_hits: page.total_hits,
        offset: page.offset,
        hits: page
            .hits
            .into_iter()
            .map(|hit| ModHit {
                id: hit.project_id,
                slug: hit.slug,
                title: hit.title,
                description: hit.description,
                icon_url: hit.icon_url.filter(|url| url.starts_with("https://")),
                downloads: hit.downloads,
                author: hit.author,
                categories: hit.display_categories,
                game_versions: hit.versions.into_iter().rev().take(3).collect(),
                project_type: kind_of(&hit.project_type).to_string(),
                ..ModHit::default()
            })
            .collect(),
        ..SearchPage::default()
    })
}

/// `project_type` Modrinth → тип контенту каталогу.
fn kind_of(project_type: &str) -> &'static str {
    match project_type {
        "resourcepack" => "resourcepack",
        "shader" => "shader",
        "modpack" => "modpack",
        "mod" | "plugin" | "datapack" => "mod",
        _ => "",
    }
}

#[derive(Deserialize)]
struct Member {
    #[serde(default)]
    role: String,
    user: MemberUser,
}

#[derive(Deserialize)]
struct MemberUser {
    username: String,
}

/// Проєкт за slug або id (`GET /v2/project/{id}`) — для прямих посилань і точного slug.
pub async fn lookup(client: &Client, target: &Target, project: &str) -> Result<Option<ModHit>> {
    let response = client
        .get(format!("{API}/project/{project}"))
        .timeout(TIMEOUT)
        .send()
        .await?;
    if response.status().as_u16() == 404 {
        return Ok(None);
    }
    let info: ProjectFull = response.error_for_status()?.json().await?;
    // Автор — з команди проєкту (не критично: без нього картка теж працює).
    let author = get::<Vec<Member>>(client, &format!("/project/{}/members", info.id), &[])
        .await
        .ok()
        .and_then(|members| {
            let owner = members.iter().find(|m| m.role.eq_ignore_ascii_case("owner")).map(|m| m.user.username.clone());
            owner.or_else(|| members.first().map(|m| m.user.username.clone()))
        })
        .unwrap_or_default();
    let fits = crate::mods::compatible(target, &info.game_versions, &info.loaders)
        && kind_of(&info.project_type) == target.kind.modrinth_type();
    Ok(Some(ModHit {
        id: info.id,
        slug: info.slug,
        title: info.title,
        description: info.description,
        icon_url: info.icon_url.filter(|url| url.starts_with("https://")),
        downloads: info.downloads,
        author,
        categories: info.categories,
        game_versions: info.game_versions.into_iter().rev().take(3).collect(),
        project_type: kind_of(&info.project_type).to_string(),
        check_version: !fits,
        source: "modrinth".to_string(),
    }))
}

/// Повна картка проєкту (`GET /v2/project/{id}`) для вікна «Про мод».
#[derive(Deserialize)]
struct ProjectFull {
    id: String,
    #[serde(default)]
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    project_type: String,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    followers: u64,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    additional_categories: Vec<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    client_side: String,
    #[serde(default)]
    server_side: String,
    #[serde(default)]
    updated: String,
    #[serde(default)]
    published: String,
    #[serde(default)]
    license: Option<License>,
}

#[derive(Deserialize)]
struct License {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
}

/// Що показує вікно «Про мод». Автора повертає лише пошук Modrinth — інтерфейс бере його з картки.
#[derive(Serialize)]
pub struct ProjectDetails {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    /// Опис сторінки проєкту (Markdown), обрізаний до розумного розміру.
    pub body: String,
    pub project_type: String,
    pub icon_url: Option<String>,
    pub downloads: u64,
    pub followers: u64,
    pub categories: Vec<String>,
    /// Від найновішої версії Minecraft.
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub client_side: String,
    pub server_side: String,
    pub updated: String,
    pub published: String,
    pub license: String,
}

const MAX_BODY_CHARS: usize = 12_000;

pub async fn project_details(client: &Client, project: &str) -> Result<ProjectDetails> {
    let info: ProjectFull = get(client, &format!("/project/{project}"), &[]).await?;
    let mut categories = info.categories;
    for extra in info.additional_categories {
        if !categories.contains(&extra) {
            categories.push(extra);
        }
    }
    let license = info
        .license
        .map(|l| if l.name.trim().is_empty() { l.id } else { l.name })
        .unwrap_or_default();
    Ok(ProjectDetails {
        id: info.id,
        slug: info.slug,
        title: info.title,
        description: info.description,
        body: info.body.chars().take(MAX_BODY_CHARS).collect(),
        project_type: info.project_type,
        icon_url: info.icon_url.filter(|url| url.starts_with("https://")),
        downloads: info.downloads,
        followers: info.followers,
        categories,
        game_versions: info.game_versions.into_iter().rev().collect(),
        loaders: info.loaders,
        client_side: info.client_side,
        server_side: info.server_side,
        updated: info.updated,
        published: info.published,
        license,
    })
}

#[derive(Deserialize)]
struct Tag {
    name: String,
    #[serde(default)]
    project_type: String,
    #[serde(default)]
    header: String,
}

pub async fn categories(client: &Client, kind: ContentKind) -> Result<Vec<Category>> {
    let tags: Vec<Tag> = get(client, "/tag/category", &[]).await?;
    let project_type = kind.modrinth_type();
    let mut out: Vec<Category> = tags
        .into_iter()
        .filter(|tag| tag.project_type == project_type && tag.header == "categories")
        .map(|tag| Category {
            name: pretty_label(&tag.name),
            id: tag.name,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}

#[derive(Deserialize, Clone)]
struct Version {
    id: String,
    project_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version_number: String,
    #[serde(default)]
    version_type: String,
    #[serde(default)]
    date_published: String,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    files: Vec<VersionFile>,
    #[serde(default)]
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize, Clone)]
struct VersionFile {
    url: String,
    filename: String,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    hashes: FileHashes,
}

#[derive(Deserialize, Clone, Default)]
struct FileHashes {
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    sha512: Option<String>,
}

#[derive(Deserialize, Clone)]
struct Dependency {
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    version_id: Option<String>,
    #[serde(default)]
    dependency_type: String,
}

#[derive(Deserialize)]
struct Project {
    id: String,
    title: String,
    #[serde(default)]
    icon_url: Option<String>,
}

impl Version {
    fn primary_file(&self) -> Option<&VersionFile> {
        self.files
            .iter()
            .find(|f| f.primary)
            .or_else(|| self.files.first())
    }
}

/// Сумісні версії проєкту, від найновішої.
async fn compatible(client: &Client, target: &Target, project: &str) -> Result<Vec<Version>> {
    let mut query: Vec<(&str, String)> = Vec::new();
    let loaders = target.loaders();
    if !loaders.is_empty() {
        query.push(("loaders", json!(loaders).to_string()));
    }
    if !target.minecraft_version.is_empty() {
        query.push(("game_versions", json!([target.minecraft_version]).to_string()));
    }
    let mut list: Vec<Version> = get(client, &format!("/project/{project}/version"), &query).await?;
    list.sort_by(|a, b| b.date_published.cmp(&a.date_published));
    Ok(list)
}

pub async fn versions(client: &Client, target: &Target, project: &str) -> Result<Vec<ModVersion>> {
    Ok(compatible(client, target, project)
        .await?
        .into_iter()
        .filter(|v| target.kind != ContentKind::Modpack || v.primary_file().is_some_and(|f| is_mrpack(&f.filename)))
        .take(60)
        .map(|v| ModVersion {
            filename: v.primary_file().map(|f| f.filename.clone()).unwrap_or_default(),
            id: v.id,
            name: v.name,
            version_number: v.version_number,
            kind: if v.version_type.is_empty() {
                "release".to_string()
            } else {
                v.version_type
            },
            date: v.date_published,
            game_versions: v.game_versions,
            loaders: v.loaders,
        })
        .collect())
}

fn is_mrpack(filename: &str) -> bool {
    filename.to_ascii_lowercase().ends_with(".mrpack")
}

pub async fn resolve(
    client: &Client,
    target: &Target,
    project: &str,
    version: Option<&str>,
) -> Result<Resolution> {
    let info: Project = get(client, &format!("/project/{project}"), &[]).await?;
    let chosen = match version {
        Some(version_id) => {
            let version: Version = get(client, &format!("/version/{version_id}"), &[]).await?;
            if version.project_id != info.id {
                return fail("version belongs to another project");
            }
            Some(version)
        }
        None => {
            let mut list = compatible(client, target, &info.id).await?;
            if target.kind == ContentKind::Modpack {
                list.retain(|v| v.primary_file().is_some_and(|f| is_mrpack(&f.filename)));
            }
            // Релізи мають перевагу над бета/альфа.
            list.iter()
                .find(|v| v.version_type == "release")
                .cloned()
                .or_else(|| list.into_iter().next())
        }
    };
    let Some(version) = chosen else {
        return Ok(Resolution::NoVersion { title: info.title });
    };
    let file = version
        .primary_file()
        .cloned()
        .ctx(tr("У цієї версії немає файлу", "This version has no file"))?;
    if target.kind == ContentKind::Modpack && !is_mrpack(&file.filename) {
        return fail(tr(
            "Ця версія збірки не містить .mrpack — обери іншу",
            "This modpack version has no .mrpack file — choose another one",
        ));
    }
    let checksum = match (&file.hashes.sha512, &file.hashes.sha1) {
        (Some(hash), _) if hash.len() == 128 => Checksum::Sha512(hash.clone()),
        (_, Some(hash)) if hash.len() == 40 => Checksum::Sha1(hash.clone()),
        _ => Checksum::None,
    };

    let mut dependencies = Vec::new();
    for dep in version
        .dependencies
        .iter()
        .filter(|d| d.dependency_type == "required")
    {
        let project_id = match (&dep.project_id, &dep.version_id) {
            (Some(project_id), _) => project_id.clone(),
            (None, Some(version_id)) => {
                match get::<Version>(client, &format!("/version/{version_id}"), &[]).await {
                    Ok(version) => version.project_id,
                    Err(_) => continue,
                }
            }
            _ => continue,
        };
        dependencies.push((project_id, dep.version_id.clone()));
    }

    Ok(Resolution::File(ResolvedFile {
        project_id: info.id,
        title: info.title,
        icon_url: info.icon_url.filter(|url| url.starts_with("https://")),
        version_id: version.id,
        version_number: version.version_number,
        url: file.url,
        filename: file.filename,
        checksum,
        dependencies,
    }))
}
