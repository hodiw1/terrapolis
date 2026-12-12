//! Менеджер серверів збірки: `servers.dat` (нестиснений NBT) — той самий список, що в меню
//! «Мережева гра». Невідомі поля записів (іконка, `acceptTextures`, `hidden`…) зберігаються.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{fail, Result};
use crate::i18n::tr;
use crate::nbt::{self, Tag};

/// Більше серверів у списку не буває потреби (та й меню гри стає незручним).
pub const MAX_SERVERS: usize = 200;
const MAX_NAME: usize = 64;
/// Іконка сервера в `servers.dat` — base64 PNG 64×64; більші значення не віддаємо в інтерфейс.
const MAX_ICON: usize = 64 * 1024;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ServerEntry {
    pub name: String,
    pub ip: String,
    /// `data:image/png;base64,…` або порожньо.
    pub icon: String,
}

/// Запис, який надсилає інтерфейс. `index` — позиція запису у файлі, з якого його прочитано
/// (щоб зберегти невідомі поля й іконку); `None` — новий сервер.
#[derive(Deserialize, Clone, Debug)]
pub struct ServerInput {
    pub name: String,
    pub ip: String,
    #[serde(default)]
    pub index: Option<usize>,
}

pub fn file(game_dir: &Path) -> PathBuf {
    game_dir.join("servers.dat")
}

/// Адреса сервера: `host`, `host:port` або `[IPv6]:port`. Повертає (host, port).
pub fn parse_address(raw: &str) -> Option<(String, u16)> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 260 {
        return None;
    }
    let (host, port) = if let Some(rest) = raw.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let port = match tail.strip_prefix(':') {
            Some(port) => port.parse().ok()?,
            None if tail.is_empty() => 25565,
            None => return None,
        };
        (host.to_string(), port)
    } else {
        match raw.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (host.to_string(), port.parse().ok()?),
            Some(_) => return None,
            None => (raw.to_string(), 25565),
        }
    };
    let ok_host = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
        && !host.starts_with(['-', '.']);
    (ok_host && port != 0).then_some((host, port))
}

fn entries_of(root: &Tag) -> Vec<Tag> {
    match root.get("servers") {
        Some(Tag::List(_, items)) => items.clone(),
        _ => Vec::new(),
    }
}

fn view(tag: &Tag) -> ServerEntry {
    let icon = tag
        .get("icon")
        .and_then(Tag::as_str)
        .filter(|icon| icon.len() <= MAX_ICON && icon.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'\n' | b'\r')))
        .map(|icon| format!("data:image/png;base64,{}", icon.replace(['\n', '\r'], "")))
        .unwrap_or_default();
    ServerEntry {
        name: tag.get("name").and_then(Tag::as_str).unwrap_or_default().to_string(),
        ip: tag.get("ip").and_then(Tag::as_str).unwrap_or_default().to_string(),
        icon,
    }
}

/// Розбирає вміст `servers.dat`.
pub fn parse(bytes: &[u8]) -> Result<Vec<ServerEntry>> {
    let (_, root) = nbt::read_any(bytes)?;
    Ok(entries_of(&root).iter().map(view).collect())
}

/// Новий вміст `servers.dat` зі списку з інтерфейсу. Порядок — як у списку.
pub fn build(previous: Option<&[u8]>, input: &[ServerInput]) -> Result<Vec<u8>> {
    if input.len() > MAX_SERVERS {
        return fail(tr("Забагато серверів у списку", "Too many servers in the list"));
    }
    let (name, mut root) = match previous.map(nbt::read_any) {
        Some(Ok((name, root))) => (name, root),
        _ => (String::new(), Tag::Compound(Vec::new())),
    };
    let old = entries_of(&root);
    let mut items = Vec::with_capacity(input.len());
    for server in input {
        let title: String = server.name.trim().chars().take(MAX_NAME).collect();
        let ip = server.ip.trim().to_string();
        if parse_address(&ip).is_none() {
            return fail(crate::t!(
                "Некоректна адреса сервера: «{}»",
                "Invalid server address: \"{}\"",
                ip
            ));
        }
        let mut tag = server
            .index
            .and_then(|i| old.get(i).cloned())
            .filter(|tag| matches!(tag, Tag::Compound(_)))
            .unwrap_or_else(|| Tag::Compound(Vec::new()));
        // Інша адреса — стара іконка вже не про той сервер.
        if tag.get("ip").and_then(Tag::as_str) != Some(ip.as_str()) {
            tag.remove("icon");
        }
        tag.set("name", Tag::String(if title.is_empty() { ip.clone() } else { title }));
        tag.set("ip", Tag::String(ip));
        items.push(tag);
    }
    root.set("servers", Tag::List(10, items));
    Ok(nbt::write(&name, &root))
}

pub async fn load(game_dir: &Path) -> Result<Vec<ServerEntry>> {
    match tokio::fs::read(file(game_dir)).await {
        Ok(bytes) => parse(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// Атомарний запис: тимчасовий файл → перейменування; попередня версія лишається як `servers.dat_old`
/// (так само робить і сама гра).
pub async fn save(game_dir: &Path, input: &[ServerInput]) -> Result<Vec<ServerEntry>> {
    let target = file(game_dir);
    let previous = tokio::fs::read(&target).await.ok();
    let bytes = build(previous.as_deref(), input)?;
    tokio::fs::create_dir_all(game_dir).await?;
    if previous.is_some() {
        let _ = tokio::fs::copy(&target, game_dir.join("servers.dat_old")).await;
    }
    let temp = game_dir.join("servers.dat.tmp");
    tokio::fs::write(&temp, &bytes).await?;
    tokio::fs::rename(&temp, &target).await?;
    parse(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(name: &str, ip: &str, index: Option<usize>) -> ServerInput {
        ServerInput { name: name.into(), ip: ip.into(), index }
    }

    #[test]
    fn addresses() {
        assert_eq!(parse_address("mc.example.org"), Some(("mc.example.org".into(), 25565)));
        assert_eq!(parse_address(" play.ua:25570 "), Some(("play.ua".into(), 25570)));
        assert_eq!(parse_address("[::1]:25566"), Some(("::1".into(), 25566)));
        assert_eq!(parse_address("192.168.0.5"), Some(("192.168.0.5".into(), 25565)));
        for bad in ["", "host:0", "host:99999", "a b", "-x.org", "host:port", "x/../y", "::1:25565"] {
            assert!(parse_address(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn servers_dat_roundtrip_keeps_unknown_fields() {
        // Файл, як його пише гра: іконка й acceptTextures у записі.
        let original = Tag::Compound(vec![(
            "servers".into(),
            Tag::List(
                10,
                vec![Tag::Compound(vec![
                    ("ip".into(), Tag::String("mc.example.org".into())),
                    ("name".into(), Tag::String("Example".into())),
                    ("icon".into(), Tag::String("iVBORw0KGgo=".into())),
                    ("acceptTextures".into(), Tag::Byte(1)),
                ])],
            ),
        )]);
        let bytes = nbt::write("", &original);
        let list = parse(&bytes).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].icon, "data:image/png;base64,iVBORw0KGgo=");

        // Перейменували перший, додали новий.
        let next = build(Some(&bytes), &[input("Мій сервер", "mc.example.org", Some(0)), input("", "play.ua:25570", None)]).unwrap();
        let (_, root) = nbt::read(&next).unwrap();
        let items = entries_of(&root);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].get("name").and_then(Tag::as_str), Some("Мій сервер"));
        assert_eq!(items[0].get("acceptTextures"), Some(&Tag::Byte(1)));
        assert!(items[0].get("icon").is_some());
        // Порожня назва → адреса.
        assert_eq!(items[1].get("name").and_then(Tag::as_str), Some("play.ua:25570"));

        // Інша адреса — іконку прибрано.
        let moved = build(Some(&next), &[input("Мій сервер", "other.org", Some(0))]).unwrap();
        let (_, root) = nbt::read(&moved).unwrap();
        assert!(entries_of(&root)[0].get("icon").is_none());
    }

    #[test]
    fn bad_input_is_rejected_and_empty_file_is_fine() {
        assert!(build(None, &[input("x", "bad host", None)]).is_err());
        let empty = build(None, &[]).unwrap();
        assert!(parse(&empty).unwrap().is_empty());
        // Пошкоджений попередній файл не заважає зберегти новий список.
        assert_eq!(parse(&build(Some(b"garbage"), &[input("a", "a.org", Some(3))]).unwrap()).unwrap().len(), 1);
    }
}
