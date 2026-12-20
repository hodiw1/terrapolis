//! Вбудований Java-агент `terrapolis-lan-agent.jar`: «Відкрити для мережі» без ліцензії.
//!
//! Інтегрований сервер Minecraft під час старту вмикає online-mode
//! (`setOnlineMode(true)` / `setUsesAuthentication(true)`), тож друзі з офлайн-ніками отримують
//! «Invalid session», підключаючись до LAN-світу через Radmin VPN чи Porthole. Агент
//! (`lan-agent/`, без залежностей, кілька КБ) під час завантаження класу сервера в пам'яті
//! підміняє це `true` на `false` — на будь-якій збірці: Vanilla, Fabric, Forge, NeoForge, Quilt.
//! Файли у `versions/`, `libraries/` і `mods/` не змінюються, `authlib` не чіпається.
//!
//! Jar вшитий у бінарник (`include_bytes!`) і перед запуском розпаковується в
//! `<data>/runtime/terrapolis-lan-agent.jar` з перевіркою SHA-256: пошкоджений або підмінений
//! файл перезаписується, а якщо записати не вдалося — гра просто стартує без агента.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::paths::Paths;

pub const AGENT_FILE: &str = "terrapolis-lan-agent.jar";

/// Збирається скриптом `lan-agent/build.ps1` і лежить у репозиторії (cargo build не потребує JDK).
pub static AGENT_JAR: &[u8] = include_bytes!("../resources/terrapolis-lan-agent.jar");

pub fn agent_path(paths: &Paths) -> PathBuf {
    paths.runtime.join(AGENT_FILE)
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn is_current(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| sha256(&bytes) == sha256(AGENT_JAR))
}

fn write_agent(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Через тимчасовий файл: обірваний запис не лишить «битий» jar, через який JVM не стартує.
    let temp = path.with_extension("jar.part");
    std::fs::write(&temp, AGENT_JAR)?;
    std::fs::rename(&temp, path)
}

/// Агент на диску з правильним SHA-256 (за потреби — розпакований заново).
/// `None` — записати не вдалося: гра запуститься без `-javaagent`, а не впаде на старті JVM.
pub async fn ensure(paths: &Paths) -> Option<PathBuf> {
    let path = agent_path(paths);
    tokio::task::spawn_blocking(move || {
        if is_current(&path) {
            return Some(path);
        }
        match write_agent(&path) {
            Ok(()) if is_current(&path) => Some(path),
            Ok(()) => {
                eprintln!("lan agent: SHA-256 mismatch after writing {}", path.display());
                None
            }
            Err(error) => {
                eprintln!("lan agent: {error}");
                None
            }
        }
    })
    .await
    .ok()
    .flatten()
}

/// JVM-аргумент для агента.
pub fn jvm_arg(agent: &Path) -> String {
    format!("-javaagent:{}", agent.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn temp_paths(tag: &str) -> (PathBuf, Paths) {
        let root = std::env::temp_dir().join(format!("tp-agent-{tag}-{}", crate::config::new_id()));
        (root.clone(), Paths::build(root.clone(), root))
    }

    #[test]
    fn embedded_jar_is_small_and_declares_premain() {
        assert!(AGENT_JAR.len() < 25 * 1024, "{} bytes", AGENT_JAR.len());
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(AGENT_JAR)).unwrap();
        let mut manifest = String::new();
        zip.by_name("META-INF/MANIFEST.MF").unwrap().read_to_string(&mut manifest).unwrap();
        assert!(manifest.contains("Premain-Class: dev.terrapolis.lan.LanOfflineAgent"), "{manifest}");
        assert!(manifest.contains("Can-Retransform-Classes: true"));
        assert!(zip.by_name("dev/terrapolis/lan/LanOfflineAgent.class").is_ok());
    }

    #[tokio::test]
    async fn agent_is_unpacked_and_damaged_copy_is_replaced() {
        let (root, paths) = temp_paths("unpack");
        let first = ensure(&paths).await.expect("agent unpacked");
        assert_eq!(first, paths.runtime.join(AGENT_FILE));
        assert_eq!(std::fs::read(&first).unwrap(), AGENT_JAR);

        std::fs::write(&first, b"not a jar").unwrap();
        let again = ensure(&paths).await.expect("agent restored");
        let restored = std::fs::read(&again).unwrap();
        let leftovers = std::fs::read_dir(&paths.runtime).unwrap().count();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(restored, AGENT_JAR);
        assert_eq!(leftovers, 1, "no .part file left behind");
    }

    #[test]
    fn jvm_arg_keeps_the_full_path() {
        let path = Path::new(r"C:\Users\Гравець\AppData\Roaming\x y\runtime").join(AGENT_FILE);
        assert_eq!(jvm_arg(&path), format!("-javaagent:{}", path.display()));
    }
}
