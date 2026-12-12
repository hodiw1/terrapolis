use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::Client;
use serde::de::DeserializeOwned;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use tokio::io::AsyncWriteExt;

use crate::constants::LAUNCHER_NAME;
use crate::error::{fail, AppError, Result};
use crate::mirrors;

#[derive(Clone, Debug)]
pub enum Checksum {
    None,
    Sha1(String),
    Sha256(String),
    Sha512(String),
}

impl Checksum {
    pub fn expected(&self) -> Option<&str> {
        match self {
            Checksum::None => None,
            Checksum::Sha1(value) | Checksum::Sha256(value) | Checksum::Sha512(value) => {
                Some(value.as_str())
            }
        }
    }
}

enum Hasher {
    None,
    Sha1(Sha1),
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    fn new(checksum: &Checksum) -> Self {
        match checksum {
            Checksum::None => Hasher::None,
            Checksum::Sha1(_) => Hasher::Sha1(Sha1::new()),
            Checksum::Sha256(_) => Hasher::Sha256(Sha256::new()),
            Checksum::Sha512(_) => Hasher::Sha512(Sha512::new()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::None => {}
            Hasher::Sha1(hasher) => hasher.update(data),
            Hasher::Sha256(hasher) => hasher.update(data),
            Hasher::Sha512(hasher) => hasher.update(data),
        }
    }

    fn finish(self) -> Option<String> {
        match self {
            Hasher::None => None,
            Hasher::Sha1(hasher) => Some(hex::encode(hasher.finalize())),
            Hasher::Sha256(hasher) => Some(hex::encode(hasher.finalize())),
            Hasher::Sha512(hasher) => Some(hex::encode(hasher.finalize())),
        }
    }
}

pub fn noop(_: u64) {}

/// Чи можна ходити за адресою, що прийшла ззовні (manifest.json, індекс проєкту, переадресація):
/// лише http(s) без логіна в URL і не на цей комп'ютер чи в локальну мережу.
pub fn is_public_url(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    // Url уже нормалізує «127.1», «0x7f000001» тощо до крапкового запису.
    let host = host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_ascii_lowercase();
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => is_public_v4(ip),
        Ok(IpAddr::V6(ip)) => match ip.to_ipv4_mapped() {
            Some(v4) => is_public_v4(v4),
            None => {
                let head = ip.segments()[0];
                !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || head & 0xfe00 == 0xfc00 || head & 0xffc0 == 0xfe80)
            }
        },
        Err(_) => host.contains('.') && ![".localhost", ".local", ".internal", ".lan", ".home.arpa"].iter().any(|s| host.ends_with(s)),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..128).contains(&b)))
}

pub fn http_client() -> Result<Client> {
    let client = Client::builder()
        .user_agent(format!("{}/{}", LAUNCHER_NAME, env!("CARGO_PKG_VERSION")))
        // Заблокований хост часто «висить» без відповіді — не чекаємо його довго,
        // а переходимо до наступного дзеркала.
        .connect_timeout(Duration::from_secs(10))
        // Потік, що завис на пів дорозі, теж вважається збоєм дзеркала.
        .read_timeout(Duration::from_secs(45))
        // Переадресація не має завести на localhost чи пристрій у локальній мережі.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if is_public_url(attempt.url().as_str()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()?;
    Ok(client)
}

/// JSON за посиланням; для файлів із GitHub-репозиторіїв — з перебором дзеркал.
pub async fn fetch_json<T: DeserializeOwned>(client: &Client, url: &str) -> Result<T> {
    mirrors::get_json(client, url, false)
        .await
        .map_err(|error| error.into_plain(url))
}

pub fn hide_window(command: &mut tokio::process::Command) {
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

pub fn join_rel(base: &Path, relative: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains('\\')
            || part.contains(':')
        {
            continue;
        }
        out.push(part);
    }
    out
}

pub fn hash_file(path: &Path, checksum: &Checksum) -> Result<Option<String>> {
    let mut hasher = Hasher::new(checksum);
    let mut file = std::fs::File::open(path)?;
    let mut buffer = vec![0u8; 65536];
    loop {
        let read = std::io::Read::read(&mut file, &mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finish())
}

/// SHA-256 файлу у нижньому регістрі.
pub fn sha256_file(path: &Path) -> Result<String> {
    Ok(hash_file(path, &Checksum::Sha256(String::new()))?.unwrap_or_default())
}

pub fn verify_file(path: &Path, checksum: &Checksum) -> bool {
    let Some(expected) = checksum.expected() else {
        return path.is_file();
    };
    match hash_file(path, checksum) {
        Ok(Some(actual)) => actual.eq_ignore_ascii_case(expected),
        _ => false,
    }
}

pub async fn verify_file_async(path: PathBuf, checksum: Checksum) -> bool {
    tokio::task::spawn_blocking(move || verify_file(&path, &checksum))
        .await
        .unwrap_or(false)
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

/// `header_timeout` — скільки чекати заголовків відповіді (швидкий прохід); `None` — звичайні
/// таймаути клієнта (повільний прохід для повільного інтернету).
async fn try_download(
    client: &Client,
    url: &str,
    dest: &Path,
    checksum: &Checksum,
    on_bytes: &(dyn Fn(u64) + Send + Sync),
    header_timeout: Option<Duration>,
    max_bytes: u64,
) -> Result<()> {
    if !is_public_url(url) {
        return fail(format!("blocked address: {url}"));
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let temp = part_path(dest);
    let send = client.get(url).send();
    let sent = match header_timeout {
        Some(limit) => match tokio::time::timeout(limit, send).await {
            Ok(result) => result,
            Err(_) => {
                return fail(format!(
                    "timed out: no response in {} ms: {url}",
                    limit.as_millis()
                ))
            }
        },
        None => send.await,
    };
    let response = sent.map_err(|error| {
        if mirrors::is_network(&error) {
            mirrors::mark_down(url);
        }
        AppError::from(error)
    })?;
    let status = response.status();
    if !status.is_success() {
        if mirrors::is_host_failure(status) {
            mirrors::mark_down(url);
        }
        return fail(format!("HTTP {status}: {url}"));
    }
    if response.content_length().is_some_and(|len| len > max_bytes) {
        return fail(format!("{TOO_LARGE}: {url}"));
    }
    let mut received = 0u64;
    let mut stream = response.bytes_stream();
    let mut file = tokio::fs::File::create(&temp).await?;
    let mut hasher = Hasher::new(checksum);
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(error) => {
                mirrors::mark_down(url);
                drop(file);
                let _ = tokio::fs::remove_file(&temp).await;
                return Err(error.into());
            }
        };
        // Content-Length може бракувати або брехати — рахуємо фактично отримані байти.
        received += chunk.len() as u64;
        if received > max_bytes {
            drop(file);
            let _ = tokio::fs::remove_file(&temp).await;
            return fail(format!("{TOO_LARGE}: {url}"));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        on_bytes(chunk.len() as u64);
    }
    file.flush().await?;
    drop(file);
    if let (Some(expected), Some(actual)) = (checksum.expected(), hasher.finish()) {
        if !actual.eq_ignore_ascii_case(expected) {
            let _ = tokio::fs::remove_file(&temp).await;
            // Дзеркало віддало іншу (застарілу чи биту) версію файлу — наступне дзеркало.
            return fail(format!(
                "контрольна сума не збігається (SHA-256 mismatch): {url}"
            ));
        }
    }
    tokio::fs::rename(&temp, dest).await?;
    Ok(())
}

const TOO_LARGE: &str = "file exceeds the size limit";

/// Локальна проблема (диск, права) або завеликий файл: інші дзеркала не допоможуть.
fn is_local_failure(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.starts_with(TOO_LARGE)
        || lower.contains("os error 112")
        || lower.contains("os error 39")
        || lower.contains("not enough space")
        || lower.contains("no space left")
        || lower.contains("os error 5)")
        || lower.contains("os error 32)")
        || lower.contains("os error 206)")
        || lower.contains("access is denied")
        || lower.contains("being used by another process")
}

/// Завантажує файл із перевіркою контрольної суми. Для файлів із GitHub-репозиторіїв
/// (і будь-яких посилань, якщо в конфігу є проксі `{url}`) автоматично перебирає дзеркала:
/// мережева помилка, таймаут, 403/404/429/451/5xx чи битий файл → наступне дзеркало,
/// включно з підміною домену для посилань із manifest.json.
///
/// Швидкий прохід: найшвидше дзеркало сесії (sticky) першим, заголовки — не довше
/// [`mirrors::FIRST_BYTE_TIMEOUT`]. Якщо його ще не вибрано або воно впало — паралельна гонка
/// решти дзеркал ([`mirrors::race_order`]) і миттєве перемикання на найшвидше живе.
/// Повільний прохід — усі дзеркала зі звичайними таймаутами (повільний інтернет).
pub async fn download_file(
    client: &Client,
    url: &str,
    dest: &Path,
    checksum: &Checksum,
    on_bytes: &(dyn Fn(u64) + Send + Sync),
) -> Result<()> {
    download_file_max(client, url, dest, checksum, on_bytes, u64::MAX).await
}

/// Те саме, але не більше `max_bytes`: для файлів від інших гравців завантаження
/// обривається одразу, а не після того, як диск уже заповнено.
pub async fn download_file_max(
    client: &Client,
    url: &str,
    dest: &Path,
    checksum: &Checksum,
    on_bytes: &(dyn Fn(u64) + Send + Sync),
    max_bytes: u64,
) -> Result<()> {
    let candidates = mirrors::download_candidates(url);
    let mut last_error = String::new();
    let attempt = |candidate: String, timeout: Option<Duration>| async move {
        try_download(client, &candidate, dest, checksum, on_bytes, timeout, max_bytes)
            .await
            .map(|()| candidate)
    };

    if candidates.len() > 1 {
        let preferred = mirrors::preferred_host();
        let mut queue = candidates.clone();
        let mut raced = false;
        if preferred.is_none() || mirrors::host_of(&queue[0]) != preferred.unwrap_or_default() {
            // Первинний вибір: хто з дзеркал відповість на цей файл найшвидше.
            queue = mirrors::race_order(client, &candidates).await;
            raced = true;
        }
        let mut index = 0;
        while index < queue.len() {
            match attempt(queue[index].clone(), Some(mirrors::FIRST_BYTE_TIMEOUT)).await {
                Ok(winner) => {
                    mirrors::mark_up(&winner);
                    mirrors::prefer(&winner);
                    return Ok(());
                }
                Err(error) => {
                    if is_local_failure(&error.0) {
                        return Err(error);
                    }
                    last_error = error.0;
                    if !raced {
                        // Поточне дзеркало впало — гонка решти замість послідовних таймаутів.
                        raced = true;
                        let rest: Vec<String> = candidates
                            .iter()
                            .filter(|c| **c != queue[index])
                            .cloned()
                            .collect();
                        queue.truncate(index + 1);
                        queue.extend(mirrors::race_order(client, &rest).await);
                    }
                }
            }
            index += 1;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    let rounds: u64 = if candidates.len() > 1 { 1 } else { 3 };
    for round in 1..=rounds {
        for candidate in &candidates {
            match attempt(candidate.clone(), None).await {
                Ok(winner) => {
                    mirrors::mark_up(&winner);
                    if candidates.len() > 1 {
                        mirrors::prefer(&winner);
                    }
                    return Ok(());
                }
                Err(error) => {
                    if is_local_failure(&error.0) {
                        return Err(error);
                    }
                    last_error = error.0;
                }
            }
        }
        if round < rounds {
            tokio::time::sleep(Duration::from_millis(500 * round)).await;
        }
    }
    fail(format!("не вдалося завантажити {url}: {last_error}"))
}

/// Java і бібліотеки гри: із запасом, але не безмежно.
const MAX_UNZIP_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_ZIP_TEXT_BYTES: u64 = 16 * 1024 * 1024;

/// Справжній ZIP починається з локального заголовка `PK\x03\x04`. Бібліотека zip шукає лише
/// каталог у кінці файлу й тому прийняла б і .exe чи картинку з приклеєним архівом.
pub fn has_zip_signature(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic))
        .is_ok()
        && magic == *b"PK\x03\x04"
}

/// Нижче цього обсягу стиснення не перевіряється (у тестах поріг менший, щоб не пакувати сотні МБ).
const BOMB_FLOOR: u64 = if cfg!(test) { 4 * 1024 * 1024 } else { 256 * 1024 * 1024 };

/// Zip-бомба: розпаковано понад 256 МБ і понад 100× від розміру архіву (справжні збірки
/// стискаються щонайбільше в кілька десятків разів).
pub fn is_zip_bomb(archive_bytes: u64, unpacked_bytes: u64) -> bool {
    unpacked_bytes > BOMB_FLOOR && unpacked_bytes / 100 > archive_bytes
}

pub fn extract_zip(zip_path: &Path, dest: &Path, exclude_prefixes: &[String]) -> Result<()> {
    extract_zip_max(zip_path, dest, exclude_prefixes, MAX_UNZIP_BYTES)
}

fn extract_zip_max(zip_path: &Path, dest: &Path, exclude_prefixes: &[String], max_bytes: u64) -> Result<()> {
    let file = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut left = max_bytes;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        let name = entry.name().to_string();
        if exclude_prefixes
            .iter()
            .any(|prefix| name.starts_with(prefix.as_str()))
        {
            continue;
        }
        let out_path = dest.join(&relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out_file = std::fs::File::create(&out_path)?;
        // Фактичні байти, а не розмір із заголовка (він може брехати).
        let written = std::io::copy(&mut std::io::Read::take(&mut entry, left.saturating_add(1)), &mut out_file)?;
        if written > left {
            drop(out_file);
            let _ = std::fs::remove_file(&out_path);
            return fail(format!("zip archive is too large: {}", zip_path.display()));
        }
        left -= written;
    }
    Ok(())
}

pub fn read_zip_text(zip_path: &Path, name: &str) -> Result<Option<String>> {
    let file = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(entry, MAX_ZIP_TEXT_BYTES + 1), &mut text)?;
    if text.len() as u64 > MAX_ZIP_TEXT_BYTES {
        return fail(format!("{name} is too large: {}", zip_path.display()));
    }
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_signature_and_bomb_limits() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("tp-zip-{}", crate::config::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&good).unwrap());
        zip.start_file("a.txt", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&[b'x'; 1000]).unwrap();
        zip.finish().unwrap();
        assert!(has_zip_signature(&good));

        // Програма з приклеєним архівом: бібліотека zip її відкриває, перевірка підпису — ні.
        let mut bytes = b"MZ fake program".to_vec();
        bytes.extend(std::fs::read(&good).unwrap());
        let fake = dir.join("fake.zip");
        std::fs::write(&fake, &bytes).unwrap();
        assert!(zip::ZipArchive::new(std::fs::File::open(&fake).unwrap()).is_ok());
        assert!(!has_zip_signature(&fake));
        std::fs::write(&fake, b"PK").unwrap();
        assert!(!has_zip_signature(&fake) && !has_zip_signature(&dir.join("none.zip")));

        assert!(extract_zip_max(&good, &dir.join("ok"), &[], 1000).is_ok());
        assert!(extract_zip_max(&good, &dir.join("big"), &[], 999).is_err());
        assert!(!dir.join("big").join("a.txt").exists());

        let mb = 1024 * 1024;
        assert!(is_zip_bomb(mb, 300 * mb) && !is_zip_bomb(1, BOMB_FLOOR) && !is_zip_bomb(40 * mb, 1024 * mb));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn size_limit_is_not_retried_on_other_mirrors() {
        assert!(is_local_failure(&format!("{TOO_LARGE}: https://x")));
        assert!(!is_local_failure("HTTP 404: https://x/file"));
    }

    #[test]
    fn local_and_non_web_addresses_are_blocked() {
        for bad in [
            "file:///C:/Windows/win.ini",
            "ftp://example.com/a",
            "http://localhost/a",
            "https://LOCALHOST./a",
            "https://api.localhost/a",
            "http://127.0.0.1/a",
            "http://127.1/a",
            "http://2130706433/a",
            "http://0.0.0.0/a",
            "http://10.0.0.5/a",
            "http://192.168.1.1/a",
            "http://169.254.169.254/latest",
            "http://100.64.0.1/a",
            "http://[::1]/a",
            "http://[::ffff:127.0.0.1]/a",
            "http://[fd00::1]/a",
            "http://[fe80::1]/a",
            "https://router/a",
            "https://nas.local/a",
            "https://user:pass@example.com/a",
        ] {
            assert!(!is_public_url(bad), "{bad}");
        }
        for good in ["https://raw.githubusercontent.com/o/r/main/a", "http://files.minecraftforge.net/x", "https://8.8.8.8/a"] {
            assert!(is_public_url(good), "{good}");
        }
    }
}
