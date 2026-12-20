//! Radmin VPN для серверів збірок, доступних лише у віртуальній мережі (`vpn_*` у `instances.json`).
//!
//! Лаунчер не керує мережами Radmin (у програми немає публічного API): він перевіряє, чи Radmin VPN
//! встановлено й запущено, чи відповідає хост сервера (`vpn_host_ip`, зазвичай `26.x.x.x`),
//! за потреби завантажує й тихо встановлює офіційний інсталятор і відкриває вікно Radmin VPN,
//! щоб гравець приєднався до мережі за назвою й паролем із конфігу збірки.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use crate::error::{fail, AppError, Result};
use crate::i18n::tr;
use crate::manifest::Manifest;
use crate::project::InstanceEntry;
use crate::state::AppState;

/// Офіційний інсталятор (той самий файл, що на radmin-vpn.com → «Завантажити»).
pub const INSTALLER_URL: &str = "https://download.radmin-vpn.com/download/files/Radmin_VPN_2.1.4952.2.exe";
/// Сторінка завантаження — запасний шлях, якщо пряме посилання застаріло.
pub const SITE_URL: &str = "https://www.radmin-vpn.com/";
/// Таймаут перевірки хоста (ICMP і TCP паралельно).
const PROBE_TIMEOUT: Duration = Duration::from_millis(1000);
/// Інсталятор Radmin VPN важить ~20 МБ; усе, що більше, — точно не він.
const MAX_INSTALLER: u64 = 200 * 1024 * 1024;
/// Скільки чекати завершення тихого встановлення.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Служба після встановлення стартує не миттєво — стільки чекаємо, поки її стане видно.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(30);

const SERVICE_EXE: &str = "RvControlSvc.exe";
/// Вікно Radmin VPN: `RvRvpnGui.exe` (2.x, ярлик запускає його з `/show`) або `RvUI.exe` (1.x).
const UI_EXES: [(&str, &str); 2] = [("RvRvpnGui.exe", "/show"), ("RvUI.exe", "")];
/// Опис мережевого адаптера: «Famatech Radmin VPN Ethernet Adapter».
const ADAPTER_MARK: &str = "radmin vpn";

static INSTALLING: AtomicBool = AtomicBool::new(false);

/// Дані мережі для інтерфейсу. Пароль мережі адміністратор і так роздає всім гравцям збірки.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct VpnView {
    pub required: bool,
    pub network_name: String,
    pub password: String,
    pub host_ip: String,
    /// Порт для TCP-перевірки хоста: порт із `server`, якщо там той самий IP, інакше 25565.
    pub port: u16,
}

impl VpnView {
    /// Дані мережі збірки: поля з її `manifest.json` (manifest-builder) мають пріоритет, а кожне
    /// не вказане там поле береться із запису в instances.json / projects.json.
    pub fn resolve(entry: &InstanceEntry, manifest: Option<&Manifest>) -> Option<Self> {
        let Some(manifest) = manifest else {
            return Self::of(entry);
        };
        let pick = |own: &str, fallback: &str| if own.trim().is_empty() { fallback.to_string() } else { own.to_string() };
        let mut merged = InstanceEntry {
            server: entry.server.clone(),
            vpn_required: manifest.vpn_required.unwrap_or(entry.vpn_required),
            vpn_network_name: pick(&manifest.vpn_network_name, &entry.vpn_network_name),
            vpn_password: pick(&manifest.vpn_password, &entry.vpn_password),
            vpn_host_ip: pick(&manifest.vpn_host_ip, &entry.vpn_host_ip),
            ..InstanceEntry::default()
        };
        merged.sanitize_vpn();
        Self::of(&merged)
    }

    pub fn of(entry: &InstanceEntry) -> Option<Self> {
        if !entry.has_vpn() {
            return None;
        }
        let port = crate::servers::parse_address(&entry.server)
            .filter(|(host, _)| *host == entry.vpn_host_ip)
            .map(|(_, port)| port)
            .unwrap_or(25565);
        Some(Self {
            required: entry.vpn_required,
            network_name: entry.vpn_network_name.clone(),
            password: entry.vpn_password.clone(),
            host_ip: entry.vpn_host_ip.clone(),
            port,
        })
    }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct HostCheck {
    pub ip: String,
    pub reachable: bool,
    pub latency_ms: u64,
    /// Як підтверджено: `self` (це IP цього ПК), `icmp`, `tcp`; порожньо — не відповів.
    pub method: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct RadminStatus {
    /// Не Windows — Radmin VPN недоступний узагалі.
    pub supported: bool,
    pub installed: bool,
    /// Знайдено програму-вікно (`RvRvpnGui.exe` / `RvUI.exe`) — вікно Radmin VPN можна відкрити.
    pub can_open: bool,
    pub service_running: bool,
    pub ui_running: bool,
    /// Мережевий адаптер Radmin VPN є в системі.
    pub adapter: bool,
    /// Адаптер увімкнено (служба підключена до серверів Radmin).
    pub adapter_up: bool,
    /// IP цього ПК у Radmin VPN (`26.x.x.x`); порожньо — немає.
    pub adapter_ip: String,
    /// Перевірка хоста сервера; `None` — IP хоста не вказано.
    pub host: Option<HostCheck>,
    /// Зараз іде завантаження / встановлення (вікно, відкрите вдруге, покаже прогрес).
    pub installing: bool,
}

/// Папка встановлення: стандартні Program Files (x86) / Program Files.
fn install_dir() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"]
        .iter()
        .filter_map(|key| std::env::var_os(key).map(PathBuf::from))
        .collect();
    roots.push(PathBuf::from(r"C:\Program Files (x86)"));
    roots.push(PathBuf::from(r"C:\Program Files"));
    roots
        .into_iter()
        .map(|root| root.join("Radmin VPN"))
        .find(|dir| dir.join(SERVICE_EXE).is_file() || ui_exe(dir).is_some())
}

/// Програма-вікно Radmin VPN у папці встановлення та її аргументи.
fn ui_exe(dir: &Path) -> Option<(PathBuf, &'static str)> {
    UI_EXES
        .iter()
        .map(|(exe, args)| (dir.join(exe), *args))
        .find(|(path, _)| path.is_file())
}

/// (служба запущена, PID-и вікна Radmin VPN).
fn processes() -> (bool, Vec<u32>) {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let mut service = false;
    let mut ui = Vec::new();
    for (pid, process) in system.processes() {
        let name = process.name();
        if name.eq_ignore_ascii_case(SERVICE_EXE) {
            service = true;
        } else if UI_EXES.iter().any(|(exe, _)| name.eq_ignore_ascii_case(exe)) {
            ui.push(pid.as_u32());
        }
    }
    (service, ui)
}

#[derive(Default)]
struct Adapters {
    radmin: bool,
    radmin_up: bool,
    radmin_ip: Option<Ipv4Addr>,
    /// Усі IPv4 цього ПК: якщо гравець сам і є хостом, пінгувати себе не треба.
    local: Vec<Ipv4Addr>,
}

/// Синхронна частина перевірки (процеси, адаптери, файли) — у пулі блокувальних задач.
struct LocalState {
    dir: Option<PathBuf>,
    service: bool,
    ui: Vec<u32>,
    adapters: Adapters,
}

fn local_state() -> LocalState {
    let (service, ui) = processes();
    LocalState { dir: install_dir(), service, ui, adapters: win::adapters() }
}

/// Хост відповідає: ICMP-луна або TCP-з'єднання на порт сервера. Відмова в з'єднанні (RST) — теж
/// відповідь: хост у мережі, просто сервер зараз не слухає порт.
async fn probe(ip: Ipv4Addr, port: u16) -> Option<(u64, &'static str)> {
    let started = Instant::now();
    let tcp = async move {
        match tokio::time::timeout(PROBE_TIMEOUT, TcpStream::connect((ip, port))).await {
            Ok(Ok(_)) => Some(started.elapsed().as_millis() as u64),
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                Some(started.elapsed().as_millis() as u64)
            }
            _ => None,
        }
    };
    let icmp = async move {
        tokio::task::spawn_blocking(move || win::icmp_echo(ip, PROBE_TIMEOUT.as_millis() as u32))
            .await
            .ok()
            .flatten()
    };
    let (icmp, tcp) = tokio::join!(icmp, tcp);
    icmp.map(|ms| (ms, "icmp")).or(tcp.map(|ms| (ms, "tcp")))
}

pub async fn status(host_ip: Option<&str>, port: u16) -> RadminStatus {
    if !cfg!(windows) {
        return RadminStatus::default();
    }
    let host: Option<Ipv4Addr> = host_ip.and_then(|ip| ip.trim().parse().ok());
    let local = tokio::task::spawn_blocking(local_state);
    let remote = async {
        let ip = host?;
        Some((ip, probe(ip, port).await))
    };
    let (local, remote) = tokio::join!(local, remote);
    let Ok(local) = local else {
        return RadminStatus { supported: true, ..RadminStatus::default() };
    };
    let adapters = &local.adapters;
    let host = host.map(|ip| {
        let mine = adapters.local.contains(&ip);
        let answer = remote.and_then(|(_, answer)| answer);
        HostCheck {
            ip: ip.to_string(),
            reachable: mine || answer.is_some(),
            latency_ms: if mine { 0 } else { answer.map(|(ms, _)| ms).unwrap_or(0) },
            method: if mine { "self" } else { answer.map(|(_, how)| how).unwrap_or("") }.to_string(),
        }
    });
    RadminStatus {
        supported: true,
        installed: local.dir.is_some() || adapters.radmin,
        can_open: local.dir.as_deref().and_then(ui_exe).is_some(),
        service_running: local.service,
        ui_running: !local.ui.is_empty(),
        adapter: adapters.radmin,
        adapter_up: adapters.radmin_up,
        adapter_ip: adapters.radmin_ip.map(|ip| ip.to_string()).unwrap_or_default(),
        host,
        installing: INSTALLING.load(Ordering::SeqCst),
    }
}

/// Відкрити вікно Radmin VPN: якщо програма-вікно вже працює й має вікно — розгорнути його й вивести
/// на передній план; інакше запустити її (уже запущений екземпляр сам покаже вікно).
pub async fn open() -> Result<()> {
    let state = tokio::task::spawn_blocking(local_state).await?;
    let Some(dir) = state.dir else {
        return fail(tr("Radmin VPN не встановлено", "Radmin VPN is not installed"));
    };
    let Some((exe, args)) = ui_exe(&dir) else {
        return fail(tr(
            "Не знайдено програму Radmin VPN (RvRvpnGui.exe / RvUI.exe) — перевстанови Radmin VPN",
            "The Radmin VPN app (RvRvpnGui.exe / RvUI.exe) was not found — reinstall Radmin VPN",
        ));
    };
    let pids = state.ui;
    let shown = tokio::task::spawn_blocking(move || win::focus_process_window(&pids)).await?;
    if !shown {
        win::launch(&exe, args).await?;
    }
    Ok(())
}

#[derive(Serialize, Clone)]
struct InstallProgress {
    /// `download` | `verify` | `install` | `wait`
    stage: &'static str,
    done: u64,
    total: u64,
}

fn emit(app: &AppHandle, stage: &'static str, done: u64, total: u64) {
    let _ = app.emit("radmin-progress", InstallProgress { stage, done, total });
}

/// Знімає прапорець «встановлюється», хоч би як закінчилася спроба.
struct InstallGuard;

impl Drop for InstallGuard {
    fn drop(&mut self) {
        INSTALLING.store(false, Ordering::SeqCst);
    }
}

async fn download(app: &AppHandle, client: &reqwest::Client, target: &Path) -> Result<()> {
    let offline = || {
        AppError(
            tr(
                "Не вдалося завантажити інсталятор Radmin VPN: немає з'єднання з download.radmin-vpn.com. Перевір інтернет і спробуй ще раз.",
                "Could not download the Radmin VPN installer: no connection to download.radmin-vpn.com. Check your internet and try again.",
            )
            .to_string(),
        )
    };
    let response = client
        .get(INSTALLER_URL)
        .timeout(Duration::from_secs(15 * 60))
        .send()
        .await
        .map_err(|_| offline())?;
    let status = response.status();
    if !status.is_success() {
        return fail(crate::t!(
            "Сервер Radmin VPN відповів {} — посилання на інсталятор могло застаріти. Завантаж Radmin VPN із сайту radmin-vpn.com.",
            "The Radmin VPN server answered {} — the installer link may be outdated. Download Radmin VPN from radmin-vpn.com.",
            status
        ));
    }
    let total = response.content_length().unwrap_or(0);
    if total > MAX_INSTALLER {
        return fail(tr("Інсталятор завеликий — завантаження скасовано", "The installer is too large — download cancelled"));
    }
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let partial = target.with_extension("part");
    let mut file = tokio::fs::File::create(&partial).await?;
    let mut done = 0u64;
    let mut last = Instant::now();
    let mut stream = response.bytes_stream();
    emit(app, "download", 0, total);
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(_) => {
                drop(file);
                let _ = tokio::fs::remove_file(&partial).await;
                return Err(offline());
            }
        };
        done += chunk.len() as u64;
        if done > MAX_INSTALLER {
            drop(file);
            let _ = tokio::fs::remove_file(&partial).await;
            return fail(tr("Інсталятор завеликий — завантаження скасовано", "The installer is too large — download cancelled"));
        }
        file.write_all(&chunk).await?;
        if last.elapsed() >= Duration::from_millis(120) {
            last = Instant::now();
            emit(app, "download", done, total);
        }
    }
    file.flush().await?;
    drop(file);
    if total != 0 && done != total {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(offline());
    }
    emit(app, "download", done, total.max(done));
    tokio::fs::rename(&partial, target).await?;
    Ok(())
}

/// Завантажує офіційний інсталятор, перевіряє цифровий підпис і тихо встановлює Radmin VPN
/// з правами адміністратора (запит UAC). Повертає новий стан.
pub async fn install(app: &AppHandle, client: &reqwest::Client) -> Result<RadminStatus> {
    if !cfg!(windows) {
        return fail(tr("Radmin VPN доступний лише для Windows", "Radmin VPN is available on Windows only"));
    }
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return fail(tr("Radmin VPN уже встановлюється", "Radmin VPN is already being installed"));
    }
    let _guard = InstallGuard;
    let current = status(None, 0).await;
    if current.installed {
        return Ok(current);
    }

    let dir = std::env::temp_dir().join(format!("terrapolis-radmin-{}", std::process::id()));
    let installer = dir.join("Radmin_VPN_setup.exe");
    let result = async {
        download(app, client, &installer).await?;

        emit(app, "verify", 0, 0);
        let path = installer.clone();
        let header = tokio::fs::read(&path).await.map(|bytes| bytes.starts_with(b"MZ")).unwrap_or(false);
        let signed = tokio::task::spawn_blocking(move || win::verify_signature(&path)).await.unwrap_or(false);
        if !header || !signed {
            return fail(tr(
                "Завантажений файл не пройшов перевірку цифрового підпису — встановлення скасовано. Завантаж Radmin VPN із сайту radmin-vpn.com.",
                "The downloaded file failed the digital signature check — installation cancelled. Download Radmin VPN from radmin-vpn.com.",
            ));
        }

        emit(app, "install", 0, 0);
        let path = installer.clone();
        let code = tokio::task::spawn_blocking(move || win::run_elevated(&path, "/VERYSILENT /NORESTART /SUPPRESSMSGBOXES", INSTALL_TIMEOUT))
            .await??;
        if code != 0 {
            return fail(crate::t!(
                "Інсталятор Radmin VPN завершився з кодом {}. Спробуй встановити Radmin VPN вручну з сайту radmin-vpn.com.",
                "The Radmin VPN installer exited with code {}. Try installing Radmin VPN manually from radmin-vpn.com.",
                code
            ));
        }

        emit(app, "wait", 0, 0);
        let started = Instant::now();
        loop {
            let now = status(None, 0).await;
            if now.installed && (now.service_running || started.elapsed() >= SETTLE_TIMEOUT) {
                return Ok(now);
            }
            if started.elapsed() >= SETTLE_TIMEOUT {
                return fail(tr(
                    "Встановлення завершилося, але Radmin VPN не знайдено. Перезавантаж ПК або встанови Radmin VPN вручну.",
                    "Installation finished but Radmin VPN was not found. Restart your PC or install Radmin VPN manually.",
                ));
            }
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let mut result = result?;
    result.installing = false;
    Ok(result)
}

// ───────────────────────────── команди ─────────────────────────────

#[tauri::command]
pub async fn radmin_status(host_ip: Option<String>, port: Option<u16>) -> Result<RadminStatus> {
    Ok(status(host_ip.as_deref(), port.filter(|p| *p != 0).unwrap_or(25565)).await)
}

#[tauri::command]
pub async fn radmin_install(app: AppHandle, state: State<'_, AppState>) -> Result<RadminStatus> {
    install(&app, &state.client).await
}

#[tauri::command]
pub async fn radmin_open() -> Result<()> {
    open().await
}

#[tauri::command]
pub async fn radmin_open_site() -> Result<()> {
    crate::system::open_url(SITE_URL)
}

// ───────────────────────────── Win32 ─────────────────────────────

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::net::Ipv4Addr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use windows::core::{w, BOOL, GUID, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, HWND, LPARAM, WAIT_OBJECT_0};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, GAA_FLAG_SKIP_ANYCAST,
        GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, ICMP_ECHO_REPLY, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    use windows::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
        WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, TerminateProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, EnumWindows, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow, ASFW_ANY, GW_OWNER, SW_RESTORE, SW_SHOWNORMAL,
    };

    use super::{Adapters, ADAPTER_MARK};
    use crate::error::{fail, Result};
    use crate::i18n::tr;

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// IPv4-адаптери системи: чи є Radmin VPN, чи він увімкнений, його IP і всі локальні IP.
    pub fn adapters() -> Adapters {
        let mut out = Adapters::default();
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        // u64 — вирівнювання для IP_ADAPTER_ADDRESSES_LH.
        let mut buffer: Vec<u64> = vec![0; 16 * 1024 / 8];
        let mut size = (buffer.len() * 8) as u32;
        let mut code = 0;
        for _ in 0..3 {
            code = unsafe {
                GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(buffer.as_mut_ptr().cast()), &mut size)
            };
            if code != 111 {
                break; // не ERROR_BUFFER_OVERFLOW
            }
            buffer = vec![0; (size as usize).div_ceil(8) + 1];
        }
        if code != 0 {
            return out;
        }
        let mut node = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(adapter) = unsafe { node.as_ref() } {
            let description = unsafe { adapter.Description.to_string() }.unwrap_or_default().to_lowercase();
            let friendly = unsafe { adapter.FriendlyName.to_string() }.unwrap_or_default().to_lowercase();
            let radmin = description.contains(ADAPTER_MARK) || friendly.contains(ADAPTER_MARK);
            let up = adapter.OperStatus == IfOperStatusUp;
            if radmin {
                out.radmin = true;
                out.radmin_up |= up;
            }
            let mut unicast = adapter.FirstUnicastAddress;
            while let Some(address) = unsafe { unicast.as_ref() } {
                let raw = address.Address.lpSockaddr;
                if let Some(sockaddr) = unsafe { raw.as_ref() } {
                    if sockaddr.sa_family == AF_INET {
                        let inet = unsafe { &*(raw as *const SOCKADDR_IN) };
                        let ip = Ipv4Addr::from(u32::from_be(unsafe { inet.sin_addr.S_un.S_addr }));
                        if up {
                            out.local.push(ip);
                        }
                        if radmin && out.radmin_ip.is_none() {
                            out.radmin_ip = Some(ip);
                        }
                    }
                }
                unicast = address.Next;
            }
            node = adapter.Next;
        }
        out
    }

    /// ICMP-луна (як `ping -n 1 -w <timeout>`); час відповіді в мс.
    pub fn icmp_echo(ip: Ipv4Addr, timeout_ms: u32) -> Option<u64> {
        unsafe {
            let handle = IcmpCreateFile().ok()?;
            let payload = *b"terrapolis-vpn-check";
            let mut reply = vec![0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + payload.len() + 8 + 64];
            let count = IcmpSendEcho(
                handle,
                u32::from_ne_bytes(ip.octets()),
                payload.as_ptr().cast(),
                payload.len() as u16,
                None,
                reply.as_mut_ptr().cast(),
                reply.len() as u32,
                timeout_ms,
            );
            let _ = IcmpCloseHandle(handle);
            if count == 0 {
                return None;
            }
            let echo = std::ptr::read_unaligned(reply.as_ptr() as *const ICMP_ECHO_REPLY);
            (echo.Status == 0).then_some(echo.RoundTripTime as u64)
        }
    }

    /// Authenticode-підпис файлу дійсний (без UI, без онлайн-перевірки відкликання).
    pub fn verify_signature(path: &Path) -> bool {
        let file = wide(path.as_os_str());
        let mut info = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: PCWSTR(file.as_ptr()),
            ..Default::default()
        };
        let mut data = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
            dwStateAction: WTD_STATEACTION_VERIFY,
            ..Default::default()
        };
        let mut action: GUID = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        unsafe {
            let result = WinVerifyTrust(HWND::default(), &mut action, (&mut data as *mut WINTRUST_DATA).cast());
            data.dwStateAction = WTD_STATEACTION_CLOSE;
            let _ = WinVerifyTrust(HWND::default(), &mut action, (&mut data as *mut WINTRUST_DATA).cast());
            result == 0
        }
    }

    /// `ShellExecuteExW("runas")`: запит UAC, очікування завершення, код виходу.
    pub fn run_elevated(path: &Path, args: &str, limit: Duration) -> Result<u32> {
        let file = wide(path.as_os_str());
        let params = wide(OsStr::new(args));
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let mut info = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
                lpVerb: w!("runas"),
                lpFile: PCWSTR(file.as_ptr()),
                lpParameters: PCWSTR(params.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            let launched = ShellExecuteExW(&mut info);
            if init.is_ok() {
                CoUninitialize();
            }
            if let Err(error) = launched {
                if error.code() == ERROR_CANCELLED.to_hresult() {
                    return fail(tr(
                        "Встановлення скасовано: Windows не отримала дозволу адміністратора (UAC). Натисни «Так» у вікні запиту, щоб встановити Radmin VPN.",
                        "Installation cancelled: Windows did not get administrator permission (UAC). Click \"Yes\" in the prompt to install Radmin VPN.",
                    ));
                }
                return fail(crate::t!(
                    "Не вдалося запустити інсталятор Radmin VPN: {}",
                    "Could not start the Radmin VPN installer: {}",
                    error.message()
                ));
            }
            let process: HANDLE = info.hProcess;
            if process.is_invalid() {
                return Ok(0);
            }
            let started = Instant::now();
            let wait = WaitForSingleObject(process, limit.as_millis().min(u32::MAX as u128) as u32);
            let mut code = 0u32;
            let finished = wait == WAIT_OBJECT_0 && GetExitCodeProcess(process, &mut code).is_ok();
            if !finished {
                let _ = TerminateProcess(process, 1);
            }
            let _ = CloseHandle(process);
            if !finished {
                return fail(crate::t!(
                    "Інсталятор Radmin VPN не завершився за {} хв — його зупинено.",
                    "The Radmin VPN installer did not finish within {} min — it was stopped.",
                    started.elapsed().as_secs() / 60
                ));
            }
            Ok(code)
        }
    }

    struct Search {
        pids: Vec<u32>,
        found: Option<HWND>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let top = unsafe { GetWindow(hwnd, GW_OWNER) }.map(|owner| owner.is_invalid()).unwrap_or(true);
        if search.pids.contains(&pid)
            && top
            && unsafe { IsWindowVisible(hwnd) }.as_bool()
            && unsafe { GetWindowTextLengthW(hwnd) } > 0
        {
            search.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    /// Видиме головне вікно процесу → розгорнути й на передній план. `false` — видимого вікна немає
    /// (програма згорнута в трей або ще не запущена).
    pub fn focus_process_window(pids: &[u32]) -> bool {
        if pids.is_empty() {
            return false;
        }
        let mut search = Search { pids: pids.to_vec(), found: None };
        unsafe {
            let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize));
            let Some(hwnd) = search.found else {
                return false;
            };
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            // Лаунчер зараз на передньому плані (гравець щойно натиснув кнопку) — Windows дозволить.
            let _ = SetForegroundWindow(hwnd);
            true
        }
    }

    /// Запуск програми-вікна Radmin VPN через оболонку (вона сама попросить UAC, якщо програма цього вимагає);
    /// запущеному екземпляру дозволено вийти на передній план.
    pub async fn launch(exe: &Path, args: &str) -> Result<()> {
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }
        let file = wide(exe.as_os_str());
        let dir = exe.parent().map(|dir| wide(dir.as_os_str()));
        let params = wide(OsStr::new(args));
        tokio::task::spawn_blocking(move || unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let mut info = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC,
                lpVerb: w!("open"),
                lpFile: PCWSTR(file.as_ptr()),
                lpParameters: PCWSTR(params.as_ptr()),
                lpDirectory: dir.as_ref().map(|dir| PCWSTR(dir.as_ptr())).unwrap_or(PCWSTR::null()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            let result = ShellExecuteExW(&mut info);
            if init.is_ok() {
                CoUninitialize();
            }
            match result {
                Ok(()) => Ok(()),
                Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => fail(tr(
                    "Запуск Radmin VPN скасовано (UAC)",
                    "Starting Radmin VPN was cancelled (UAC)",
                )),
                Err(error) => fail(crate::t!(
                    "Не вдалося відкрити Radmin VPN: {}",
                    "Could not open Radmin VPN: {}",
                    error.message()
                )),
            }
        })
        .await?
    }
}

#[cfg(not(windows))]
mod win {
    use std::net::Ipv4Addr;
    use std::path::Path;
    use std::time::Duration;

    use super::Adapters;
    use crate::error::{fail, Result};

    pub fn adapters() -> Adapters {
        Adapters::default()
    }
    pub fn icmp_echo(_: Ipv4Addr, _: u32) -> Option<u64> {
        None
    }
    pub fn verify_signature(_: &Path) -> bool {
        false
    }
    pub fn run_elevated(_: &Path, _: &str, _: Duration) -> Result<u32> {
        fail("Windows only")
    }
    pub fn focus_process_window(_: &[u32]) -> bool {
        false
    }
    pub async fn launch(_: &Path, _: &str) -> Result<()> {
        fail("Windows only")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(server: &str, host: &str, name: &str, required: bool) -> InstanceEntry {
        let mut entry = InstanceEntry {
            id: "x".into(),
            server: server.into(),
            vpn_host_ip: host.into(),
            vpn_network_name: name.into(),
            vpn_password: "  secret\u{7}  ".into(),
            vpn_required: required,
            ..InstanceEntry::default()
        };
        entry.sanitize_vpn();
        entry
    }

    #[test]
    fn vpn_view_and_sanitizing() {
        assert!(VpnView::of(&entry("play.org", "", "", false)).is_none());
        let view = VpnView::of(&entry("26.10.20.30:25570", " 26.10.20.30 ", " MyNet ", true)).unwrap();
        assert_eq!(view.host_ip, "26.10.20.30");
        assert_eq!(view.network_name, "MyNet");
        assert_eq!(view.password, "secret");
        assert_eq!(view.port, 25570);
        // Інший хост у `server` — стандартний порт.
        assert_eq!(VpnView::of(&entry("play.org:1234", "26.1.1.1", "n", false)).unwrap().port, 25565);
        // Некоректний IP очищується, але мережа лишається (вікно покаже, що IP не вказано).
        let bad = VpnView::of(&entry("", "26.1.1", "n", true)).unwrap();
        assert!(bad.host_ip.is_empty());
        assert!(VpnView::of(&entry("", "0.0.0.0", "", false)).is_none());
    }

    #[test]
    fn camel_case_fields_are_accepted() {
        let entry: InstanceEntry = serde_json::from_value(serde_json::json!({
            "id": "a", "vpnRequired": true, "vpnNetworkName": "Net", "vpnPassword": "p", "vpnHostIp": "26.0.0.1"
        }))
        .unwrap();
        assert!(entry.vpn_required);
        assert_eq!(entry.vpn_network_name, "Net");
        assert_eq!(entry.vpn_host_ip, "26.0.0.1");
    }

    #[test]
    fn manifest_fields_take_priority_over_index() {
        let index = entry("26.5.5.5:25570", "26.5.5.5", "IndexNet", true);
        // Маніфесту немає — дані з instances.json.
        assert_eq!(VpnView::resolve(&index, None).unwrap().network_name, "IndexNet");
        // Маніфест без полів VPN — теж instances.json.
        assert_eq!(VpnView::resolve(&index, Some(&Manifest::default())), VpnView::of(&index));
        // Маніфест перекриває лише вказані поля; порт — із `server`, бо IP той самий.
        let manifest: Manifest = serde_json::from_value(serde_json::json!({
            "minecraft_version": "1.20.1", "vpn_network_name": " PackNet ", "vpnRequired": false
        }))
        .unwrap();
        let view = VpnView::resolve(&index, Some(&manifest)).unwrap();
        assert_eq!(view.network_name, "PackNet");
        assert!(!view.required);
        assert_eq!(view.password, "secret");
        assert_eq!(view.host_ip, "26.5.5.5");
        assert_eq!(view.port, 25570);
        // VPN лише в маніфесті.
        let plain = entry("", "", "", false);
        let manifest: Manifest = serde_json::from_value(serde_json::json!({
            "minecraft_version": "1.20.1", "vpn_required": true, "vpn_host_ip": "26.9.9.9", "vpn_network_name": "N"
        }))
        .unwrap();
        let view = VpnView::resolve(&plain, Some(&manifest)).unwrap();
        assert!(view.required);
        assert_eq!(view.port, 25565);
    }
}
