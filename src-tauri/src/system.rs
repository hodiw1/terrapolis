use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use crate::error::{fail, Context, Result};
use crate::i18n::tr;

/// Відкриває папку у Провіднику Windows (або файловому менеджері на інших ОС).
///
/// Раніше тут запускався окремий процес `explorer.exe <шлях>`: новий екземпляр Провідника
/// шукає вже запущену оболонку через широкомовний DDE-запит до всіх вікон верхнього рівня
/// й передає їй шлях — саме це давало ~2–3 с затримки до появи вікна. Тепер шлях передається
/// оболонці напряму (`ShellExecuteExW`, дієслово `open`, COM без DDE) у власному STA-потоці,
/// тож команда повертається миттєво й не блокує ні async-рантайм, ні головний потік вікна.
pub fn open_folder(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path)?;
    shell_open(path.as_os_str().to_owned())
}

/// Відкриває вже перевірене посилання https у браузері за замовчуванням.
pub fn open_url(url: &str) -> Result<()> {
    if !url.starts_with("https://") {
        return fail(tr("некоректне посилання", "invalid link"));
    }
    shell_open(OsString::from(url))
}

#[cfg(windows)]
fn shell_open(target: OsString) -> Result<()> {
    std::thread::Builder::new()
        .name("shell-open".into())
        .spawn(move || {
            if native_shell::open(&target).is_err() {
                // Запасний шлях (вимкнена оболонка, політики): старий спосіб без очікування.
                let _ = std::process::Command::new("explorer.exe").arg(&target).spawn();
            }
        })
        .ctx(tr("не вдалося відкрити папку", "failed to open the folder"))?;
    Ok(())
}

#[cfg(not(windows))]
fn shell_open(target: OsString) -> Result<()> {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(target_os = "macos"))]
    let program = "xdg-open";
    std::process::Command::new(program)
        .arg(target)
        .spawn()
        .ctx(tr("не вдалося відкрити папку", "failed to open the folder"))?;
    Ok(())
}

#[cfg(windows)]
mod native_shell {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    /// `ShellExecuteExW("open", target)`. Виклик іде в окремому потоці, тому `SEE_MASK_NOASYNC`
    /// (дочекатися передачі запиту оболонці до завершення потоку) — рекомендований режим.
    pub fn open(target: &OsStr) -> windows::core::Result<()> {
        let wide: Vec<u16> = target.encode_wide().chain(std::iter::once(0)).collect();
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let mut info = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpVerb: w!("open"),
                lpFile: PCWSTR(wide.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            let result = ShellExecuteExW(&mut info);
            if init.is_ok() {
                CoUninitialize();
            }
            result
        }
    }
}

fn is_url_part(value: &str) -> bool {
    !value.is_empty()
        && !value.contains("..")
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
}

/// Відкриває у браузері репозиторій, реліз або коміт. URL складається тут із
/// перевірених частин, тож інтерфейс не може відкрити довільну адресу.
pub fn open_github(repo: &str, kind: &str, tag: &str) -> Result<()> {
    let Some((owner, name)) = repo
        .split_once('/')
        .filter(|(owner, name)| is_url_part(owner) && is_url_part(name))
    else {
        return fail(tr("некоректний репозиторій", "invalid repository"));
    };
    let mut url = format!("https://github.com/{owner}/{name}");
    match kind {
        "release" if is_url_part(tag) => url.push_str(&format!("/releases/tag/{tag}")),
        "release" => url.push_str("/releases"),
        "commit" if is_url_part(tag) => url.push_str(&format!("/commit/{tag}")),
        _ => {}
    }
    open_url(&url)
}

/// Тип файлу для діалогу вибору: підпис фільтра й розширення (без крапки; перше — типове).
pub struct FileFilter {
    pub label: String,
    pub extensions: &'static [&'static str],
}

/// Нативний діалог Windows (`IFileOpenDialog`) у власному STA-потоці.
/// Раніше діалоги відкривалися через дочірній `powershell.exe` із прихованим вікном —
/// такий патерн евристики антивірусів (зокрема Windows Defender) вважають підозрілим.
#[cfg(windows)]
mod native_dialog {
    use std::ffi::c_void;

    use windows::core::{HRESULT, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, FOS_FILEMUSTEXIST,
        FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
        FOS_STRICTFILETYPES, SIGDN_FILESYSPATH,
    };

    use super::FileFilter;

    pub enum Kind {
        Folder,
        File(FileFilter),
        /// «Зберегти як…»: фільтр і запропонована назва файлу.
        Save(FileFilter, String),
    }

    /// Показує діалог і чекає вибору. `owner` — HWND вікна лаунчера (діалог модальний до нього).
    /// `Ok(None)` — користувач натиснув «Скасувати».
    pub fn show(owner: Option<isize>, title: &str, kind: Kind) -> windows::core::Result<Option<String>> {
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            init.ok()?;
            let result = match kind {
                Kind::Save(filter, name) => run_save(owner, title, filter, &name),
                kind => run(owner, title, kind),
            };
            CoUninitialize();
            result
        }
    }

    /// Фільтр типів файлів (спільний для відкриття й збереження).
    unsafe fn set_filter(dialog: &IFileDialog, filter: &FileFilter) -> windows::core::Result<()> {
        unsafe {
            let label = filter.label.replace(['|', '\0'], "");
            let patterns: Vec<String> = filter.extensions.iter().map(|ext| format!("*.{ext}")).collect();
            let name = HSTRING::from(format!("{label} ({})", patterns.join(", ")));
            let spec = HSTRING::from(patterns.join(";"));
            let filters = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(name.as_ptr()),
                pszSpec: PCWSTR(spec.as_ptr()),
            }];
            dialog.SetFileTypes(&filters)?;
            dialog.SetFileTypeIndex(1)?;
            if let Some(first) = filter.extensions.first() {
                dialog.SetDefaultExtension(&HSTRING::from(*first))?;
            }
            Ok(())
        }
    }

    /// Показ діалогу і шлях вибраного елемента (`Ok(None)` — «Скасувати»).
    unsafe fn finish(dialog: &IFileDialog, owner: Option<isize>) -> windows::core::Result<Option<String>> {
        unsafe {
            let owner = owner.map(|raw| HWND(raw as *mut c_void));
            if let Err(error) = dialog.Show(owner) {
                if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                    return Ok(None);
                }
                return Err(error);
            }
            let item = dialog.GetResult()?;
            let raw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = raw.to_string();
            CoTaskMemFree(Some(raw.0 as *const c_void));
            Ok(path.ok().filter(|path| !path.trim().is_empty()))
        }
    }

    unsafe fn run_save(owner: Option<isize>, title: &str, filter: FileFilter, name: &str) -> windows::core::Result<Option<String>> {
        unsafe {
            let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            let options = dialog.GetOptions()?
                | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR
                | FOS_OVERWRITEPROMPT
                | FOS_STRICTFILETYPES;
            dialog.SetTitle(&HSTRING::from(title))?;
            set_filter(&dialog, &filter)?;
            if !name.is_empty() {
                dialog.SetFileName(&HSTRING::from(name))?;
            }
            dialog.SetOptions(options)?;
            finish(&dialog, owner)
        }
    }

    unsafe fn run(owner: Option<isize>, title: &str, kind: Kind) -> windows::core::Result<Option<String>> {
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR;
            dialog.SetTitle(&HSTRING::from(title))?;
            match &kind {
                Kind::Folder => options |= FOS_PICKFOLDERS,
                Kind::File(filter) => {
                    options |= FOS_FILEMUSTEXIST;
                    set_filter(&dialog, filter)?;
                }
                Kind::Save(..) => {}
            }
            dialog.SetOptions(options)?;
            finish(&dialog, owner)
        }
    }
}

/// Запускає нативний діалог в окремому STA-потоці (COM потребує STA), не блокуючи
/// ні async-рантайм Tauri, ні головний потік вікна: інтерфейс лишається живим, поки діалог відкрито.
#[cfg(windows)]
async fn run_dialog(owner: Option<isize>, title: &str, kind: native_dialog::Kind, error_text: &str) -> Result<Option<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let title = title.to_string();
    std::thread::Builder::new()
        .name("file-dialog".into())
        .spawn(move || {
            let _ = tx.send(native_dialog::show(owner, &title, kind).map_err(|e| e.message()));
        })
        .ctx(error_text)?;
    match rx.await {
        Ok(Ok(selected)) => Ok(selected),
        Ok(Err(error)) => fail(format!("{error_text}: {error}")),
        Err(error) => fail(format!("{error_text}: {error}")),
    }
}

/// Стандартний діалог вибору папки Windows без додаткових плагінів Tauri.
/// `owner` — HWND головного вікна (як `isize`), щоб діалог був модальним і поверх лаунчера.
pub async fn pick_folder(owner: Option<isize>, title: &str) -> Result<Option<String>> {
    #[cfg(windows)]
    {
        run_dialog(
            owner,
            title,
            native_dialog::Kind::Folder,
            tr("не вдалося відкрити вибір папки", "failed to open the folder picker"),
        )
        .await
    }
    #[cfg(not(windows))]
    {
        let _ = (owner, title);
        Ok(None)
    }
}

/// Стандартний діалог вибору файлу (.zip збірки, .png скіна) — як і вибір папки, без плагінів Tauri.
pub async fn pick_file(owner: Option<isize>, title: &str, filter: FileFilter) -> Result<Option<String>> {
    #[cfg(windows)]
    {
        run_dialog(
            owner,
            title,
            native_dialog::Kind::File(filter),
            tr("не вдалося відкрити вибір файлу", "failed to open the file picker"),
        )
        .await
    }
    #[cfg(not(windows))]
    {
        let _ = (owner, title, filter);
        Ok(None)
    }
}

/// Стандартний діалог «Зберегти як…» (експорт збірки в .zip). `Ok(None)` — діалог закрито.
pub async fn pick_save_file(owner: Option<isize>, title: &str, filter: FileFilter, name: &str) -> Result<Option<String>> {
    #[cfg(windows)]
    {
        run_dialog(
            owner,
            title,
            native_dialog::Kind::Save(filter, name.to_string()),
            tr("не вдалося відкрити вибір місця збереження", "failed to open the save dialog"),
        )
        .await
    }
    #[cfg(not(windows))]
    {
        let _ = (owner, title, filter, name);
        Ok(None)
    }
}

/// Сторінка проєкту на modrinth.com. URL складається тут із перевірених частин
/// (тип проєкту з фіксованого списку + slug), тож інтерфейс не може відкрити довільну адресу.
pub fn open_modrinth(kind: &str, slug: &str) -> Result<()> {
    const KINDS: [&str; 6] = ["mod", "resourcepack", "shader", "modpack", "datapack", "plugin"];
    if !KINDS.contains(&kind) || slug.len() > 96 || !is_url_part(slug) {
        return fail(tr("некоректне посилання", "invalid link"));
    }
    open_url(&format!("https://modrinth.com/{kind}/{slug}"))
}

pub fn is_dir_empty(path: &Path) -> bool {
    std::fs::read_dir(path)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(true)
}

fn copy_recursive(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_recursive(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Переносить папку: спершу швидке перейменування, якщо інший диск — копіювання й видалення.
pub fn move_dir(from: &Path, to: &Path) -> Result<()> {
    if !from.exists() {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_recursive(from, to)?;
    std::fs::remove_dir_all(from)?;
    Ok(())
}

/// Перевіряє, що в папку можна писати (немає захисту від запису / прав адміністратора).
pub fn check_writable(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).ctx(tr(
        "не вдалося створити папку",
        "failed to create the folder",
    ))?;
    let probe = dir.join(".launcher-write-test");
    std::fs::write(&probe, b"ok").ctx(tr(
        "у цю папку не можна записувати — обери іншу",
        "this folder is not writable — choose another one",
    ))?;
    let _ = std::fs::remove_file(probe);
    Ok(())
}

pub fn normalize_dir(raw: &str) -> Result<PathBuf> {
    let path = PathBuf::from(raw.trim());
    if raw.trim().is_empty() || !path.is_absolute() {
        return fail(tr(
            "Вкажи повний шлях до папки, наприклад D:\\Games\\Launcher",
            "Enter a full folder path, e.g. D:\\Games\\Launcher",
        ));
    }
    Ok(path)
}

/// Уся оперативна пам'ять ПК (МБ); 8 ГБ, якщо визначити не вдалося.
pub fn total_ram_mb() -> u64 {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let total = system.total_memory() / 1024 / 1024;
    if total == 0 {
        8192
    } else {
        total
    }
}

// ───────────────────────────── WebView2 Runtime ─────────────────────────────

/// Офіційний Evergreen Bootstrapper Microsoft Edge WebView2 Runtime.
pub const WEBVIEW2_DOWNLOAD_URL: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";
/// Нижня межа без мережі (та сама, що `TP_WV2_MIN` у `installer-hooks.nsh`).
const WEBVIEW2_BASELINE: &str = "140.0.0.0";
/// Публічний список релізів Microsoft Edge: версії WebView2 Evergreen ідуть за стабільною гілкою Edge.
const EDGE_RELEASES_URL: &str = "https://edgeupdates.microsoft.com/api/products?view=enterprise";
/// Скільки мажорних версій можна відставати від стабільного Edge: новий реліз доходить
/// до WebView2 з затримкою, тож одну версію позаду не вважаємо застарілою.
const WEBVIEW2_MAJOR_LAG: u32 = 1;

#[derive(serde::Serialize, Clone, Debug, Default)]
pub struct WebviewStatus {
    /// Версія Runtime, з яким зараз працює лаунчер (`None` — визначити не вдалося).
    pub installed: Option<String>,
    /// Актуальна стабільна версія (з мережі; `None` — офлайн або сервер недоступний).
    pub latest: Option<String>,
    pub outdated: bool,
}

/// `"131.0.2903.112"` → `[131, 0, 2903, 112]`; сміття — `None`.
fn parse_version(text: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = text.trim().split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|parts| !parts.is_empty() && parts[0] > 0)
}

/// Застарілий: нижчий за базову межу або відстає від стабільної гілки більш ніж на `WEBVIEW2_MAJOR_LAG`.
fn is_outdated(installed: &str, latest: Option<&str>) -> bool {
    let Some(have) = parse_version(installed) else {
        return false;
    };
    let baseline = parse_version(WEBVIEW2_BASELINE).unwrap_or_default();
    if have < baseline {
        return true;
    }
    match latest.and_then(parse_version) {
        Some(stable) => have[0] + WEBVIEW2_MAJOR_LAG < stable[0],
        None => false,
    }
}

/// Найновіша стабільна версія Edge для Windows зі списку релізів Microsoft.
fn latest_stable(products: &serde_json::Value) -> Option<String> {
    products
        .as_array()?
        .iter()
        .filter(|product| product["Product"].as_str() == Some("Stable"))
        .flat_map(|product| product["Releases"].as_array().into_iter().flatten())
        .filter(|release| release["Platform"].as_str() == Some("Windows"))
        .filter_map(|release| release["ProductVersion"].as_str())
        .filter_map(|version| parse_version(version).map(|parsed| (parsed, version)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, version)| version.to_string())
}

/// Перевірка WebView2 при старті: локальна версія + (якщо є мережа) актуальна стабільна гілка.
/// Без інтернету лишається лише базова межа — запуск нічим не блокується.
pub async fn webview_status(client: &reqwest::Client) -> WebviewStatus {
    let installed = tauri::webview_version().ok();
    let latest = async {
        let response = client
            .get(EDGE_RELEASES_URL)
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        latest_stable(&response.json::<serde_json::Value>().await.ok()?)
    }
    .await;
    let outdated = installed
        .as_deref()
        .is_some_and(|installed| is_outdated(installed, latest.as_deref()));
    WebviewStatus {
        installed,
        latest,
        outdated,
    }
}

// ───────────────────────── режим сну та пам'ять ─────────────────────────

/// WebView2 приховано (`IsVisible = false`), фронтенд отримав `launcher-sleep: true`.
static ASLEEP: AtomicBool = AtomicBool::new(false);
/// Під час гри лаунчер схований у трей, а WebView2 призупинено (`TrySuspend`).
static IN_TRAY: AtomicBool = AtomicBool::new(false);
/// Іконка в треї існує лише поки лаунчер схований на час гри.
const TRAY_ID: &str = "terrapolis-game";

/// `IsVisible` контролера WebView2: прихований WebView Chromium вважає фоновою вкладкою
/// (`document.hidden`), зупиняє рендер і звільняє частину пам'яті рендерера та GPU.
fn set_webview_visible(window: &WebviewWindow, visible: bool) {
    #[cfg(windows)]
    {
        let _ = window.with_webview(move |webview| unsafe {
            let _ = webview.controller().SetIsVisible(visible);
        });
    }
    #[cfg(not(windows))]
    let _ = (window, visible);
}

/// `ICoreWebView2_3::TrySuspend`: рендерер заморожується (таймери й скрипти стоять), а WebView2
/// скидає кеші й частину пам'яті. Працює лише для невидимого WebView, тому викликається після
/// `SetIsVisible(false)`. Старий Runtime без `ICoreWebView2_3` — просто без призупинення.
fn suspend_webview(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        let _ = window.with_webview(|webview| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
            use windows::core::Interface;
            let Ok(core) = webview.controller().CoreWebView2() else {
                return;
            };
            let Ok(core) = core.cast::<ICoreWebView2_3>() else {
                return;
            };
            let handler = webview2_com::TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
            let _ = core.TrySuspend(&handler);
        });
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// `ICoreWebView2_3::Resume`: розморожує рендерер до того, як WebView знову стане видимим.
fn resume_webview(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        let _ = window.with_webview(|webview| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
            use windows::core::Interface;
            if let Ok(core) = webview.controller().CoreWebView2().and_then(|core| core.cast::<ICoreWebView2_3>()) {
                let _ = core.Resume();
            }
        });
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// WebView — у сон, фронтенд — подія (пауза таймерів, звільнення WebGL і кадрів).
/// `false` — сон уже був увімкнений.
fn enter_sleep(window: &WebviewWindow) -> bool {
    if ASLEEP.swap(true, Ordering::SeqCst) {
        return false;
    }
    let _ = window.emit("launcher-sleep", true);
    set_webview_visible(window, false);
    true
}

fn leave_sleep(window: &WebviewWindow) {
    if !ASLEEP.swap(false, Ordering::SeqCst) {
        return;
    }
    set_webview_visible(window, true);
    let _ = window.emit("launcher-sleep", false);
}

/// Вікно згорнули: WebView — у сон, пам'ять — у файл підкачки.
pub fn on_minimized(window: &WebviewWindow) {
    if enter_sleep(window) {
        // Пауза, щоб Chromium встиг обробити приховування і звільнити кадри / WebGL.
        trim_memory_later(std::time::Duration::from_secs(3));
    }
}

/// Вікно знову на екрані: WebView прокидається, фронтенд відновлює таймери.
/// Поки лаунчер у треї, його будить лише `wake_launcher` (клік по іконці або вихід із гри).
pub fn on_restored(window: &WebviewWindow) {
    if !IN_TRAY.load(Ordering::SeqCst) {
        leave_sleep(window);
    }
}

/// Іконка в треї на час гри: клік лівою кнопкою повертає лаунчер.
fn show_tray(app: &AppHandle) -> bool {
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    let Some(icon) = app.default_window_icon().cloned() else {
        return false;
    };
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip(tr(
            "Terrapolis — гра запущена. Клацни, щоб відкрити лаунчер",
            "Terrapolis — the game is running. Click to open the launcher",
        ))
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                wake_launcher(tray.app_handle());
            }
        })
        .build(app)
        .is_ok()
}

/// Гра стартувала: вікно ховається в трей, WebView2 — у сон, а за мить — `TrySuspend`.
/// Якщо іконку в треї створити не вдалося, вікно лише згортається (щоб його було як повернути).
pub fn sleep_launcher(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if IN_TRAY.load(Ordering::SeqCst) {
        return;
    }
    enter_sleep(&window);
    if !show_tray(app) {
        let _ = window.minimize();
        trim_memory_later(std::time::Duration::from_secs(3));
        return;
    }
    IN_TRAY.store(true, Ordering::SeqCst);
    let _ = window.hide();
    tauri::async_runtime::spawn(async move {
        // Фронтенд встигає обробити `launcher-sleep` (звільнити WebGL, кадри, таймери) до заморозки.
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        if IN_TRAY.load(Ordering::SeqCst) {
            suspend_webview(&window);
        }
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        if IN_TRAY.load(Ordering::SeqCst) {
            let _ = tokio::task::spawn_blocking(trim_memory).await;
        }
    });
}

/// Гру закрито або клік по іконці в треї: `Resume`, WebView видимий, вікно — на екрані.
pub fn wake_launcher(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if IN_TRAY.swap(false, Ordering::SeqCst) {
        let _ = app.remove_tray_by_id(TRAY_ID);
        resume_webview(&window);
    }
    leave_sleep(&window);
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

/// Обрізає Working Set лаунчера та його процесів `msedgewebview2.exe` (сторінки йдуть
/// у список очікування / файл підкачки й повертаються лише ті, що справді знадобляться).
/// Процеси гри (Java) не чіпаємо.
pub fn trim_memory() {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            GetCurrentProcess, OpenProcess, SetProcessWorkingSetSize, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SET_QUOTA,
        };
        unsafe {
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
            for pid in webview_processes() {
                if let Ok(handle) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    let _ = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
                    let _ = CloseHandle(handle);
                }
            }
        }
    }
}

/// PID усіх `msedgewebview2.exe`, що належать саме цьому лаунчеру (нащадки його процесу).
#[cfg(windows)]
fn webview_processes() -> Vec<u32> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let processes = system.processes();
    let mut family = vec![Pid::from_u32(std::process::id())];
    let mut found = Vec::new();
    // Дерево неглибоке (лаунчер → браузерний процес → рендерер/GPU/утиліти), тож кілька проходів.
    loop {
        let before = family.len();
        for (pid, process) in processes {
            if family.contains(pid) || !process.parent().is_some_and(|parent| family.contains(&parent)) {
                continue;
            }
            if !process.name().eq_ignore_ascii_case("msedgewebview2.exe") {
                continue;
            }
            family.push(*pid);
            found.push(pid.as_u32());
        }
        if family.len() == before {
            return found;
        }
    }
}

/// `trim_memory` у фоні після паузи (не блокує ні головний потік, ні async-рантайм).
pub fn trim_memory_later(delay: std::time::Duration) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        let _ = tokio::task::spawn_blocking(trim_memory).await;
    });
}

#[cfg(test)]
mod webview_tests {
    use super::*;

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("131.0.2903.112"), Some(vec![131, 0, 2903, 112]));
        assert_eq!(parse_version("0.0.0.0"), None);
        assert_eq!(parse_version("abc"), None);
    }

    #[test]
    fn outdated_rules() {
        // Нижче за базову межу — застарілий навіть офлайн.
        assert!(is_outdated("109.0.1518.140", None));
        assert!(!is_outdated("143.0.3650.80", None));
        // Одна мажорна версія позаду — нормальна затримка оновлення, дві — вже застарілий.
        assert!(!is_outdated("143.0.3650.80", Some("144.0.3719.82")));
        assert!(is_outdated("142.0.3595.94", Some("144.0.3719.82")));
        assert!(!is_outdated("garbage", Some("144.0.3719.82")));
    }

    #[test]
    fn picks_latest_stable_windows() {
        let json = serde_json::json!([
            { "Product": "Beta", "Releases": [{ "Platform": "Windows", "ProductVersion": "150.0.1.1" }] },
            { "Product": "Stable", "Releases": [
                { "Platform": "Windows", "ProductVersion": "144.0.3719.82" },
                { "Platform": "MacOS", "ProductVersion": "145.0.1.1" },
                { "Platform": "Windows", "ProductVersion": "144.0.3719.104" },
                { "Platform": "Windows", "ProductVersion": "143.0.3650.139" }
            ] }
        ]);
        assert_eq!(latest_stable(&json).as_deref(), Some("144.0.3719.104"));
    }
}
