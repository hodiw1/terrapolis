//! Відомості про ПК (CPU, кожна планка RAM, усі відеокарти, ОС) і вибір відеокарти для гри.
//!
//! Дані збираються лише локально: один прихований виклик PowerShell / WMI (`Win32_Processor`,
//! `Win32_PhysicalMemory`, `Win32_VideoController`) раз за сеанс лаунчера. Нікуди не
//! надсилаються — показуються в «Налаштування → Відомості про цей ПК» і додаються до звіту
//! про краш, який гравець сам копіює адміністратору.
//!
//! Вибір відеокарти записується в `HKCU\Software\Microsoft\DirectX\UserGpuPreferences`
//! для точного шляху до `javaw.exe` — так само, як це робить «Параметри → Дисплей → Графіка».

use serde::Serialize;
use serde_json::Value;

use crate::i18n::tr;

/// Вибір відеокарти в налаштуваннях лаунчера.
pub const GPU_PREFERENCES: [&str; 3] = ["auto", "discrete", "integrated"];
/// Стандартний вибір для нових налаштувань і збірок: дискретна відеокарта.
pub const DEFAULT_GPU: &str = "discrete";

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub name: String,
    /// `discrete` | `integrated` | `virtual`
    pub kind: String,
    /// Обсяг відеопам'яті в МБ (0 — невідомо).
    pub vram_mb: u64,
    pub driver: String,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct MemoryModule {
    /// «DIMM A1», «ChannelA-DIMM0»…
    pub slot: String,
    pub size_mb: u64,
    /// `DDR4`, `DDR5`… або порожньо, якщо BIOS не повідомив тип.
    pub kind: String,
    pub speed_mhz: u32,
    pub manufacturer: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct PcSpecs {
    pub os: String,
    pub cpu: String,
    pub cores: u32,
    pub threads: u32,
    pub cpu_mhz: u32,
    pub ram_total_mb: u64,
    pub ram: Vec<MemoryModule>,
    pub gpus: Vec<Gpu>,
}

// ───────────────────────────── розбір відповіді WMI ─────────────────────────────

/// Тип пам'яті за SMBIOS (`SMBIOSMemoryType`), а для старих BIOS — за `MemoryType`.
pub fn memory_kind(smbios: u64, legacy: u64) -> &'static str {
    match smbios {
        18 => "DDR",
        19 => "DDR2",
        24 => "DDR3",
        26 => "DDR4",
        27 => "LPDDR",
        28 => "LPDDR2",
        29 => "LPDDR3",
        30 => "LPDDR4",
        34 => "DDR5",
        35 => "LPDDR5",
        _ => match legacy {
            20 => "DDR",
            21 => "DDR2",
            24 => "DDR3",
            26 => "DDR4",
            34 => "DDR5",
            _ => "",
        },
    }
}

/// Дискретна чи вбудована відеокарта — за назвою адаптера.
pub fn gpu_kind(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if ["microsoft basic", "remote", "virtual", "parsec", "displaylink", "meta virtual"]
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return "virtual";
    }
    if lower.contains("nvidia") || lower.contains("geforce") || lower.contains("quadro") {
        return "discrete";
    }
    if lower.contains("intel") {
        // Intel Arc A/B — дискретні; «Intel Arc Graphics» у Core Ultra — вбудована.
        return if lower.contains("arc") && !lower.contains("graphics") { "discrete" } else { "integrated" };
    }
    if lower.contains("amd") || lower.contains("radeon") || lower.contains("ati ") {
        let discrete = [" rx ", "rx ", " pro w", "firepro", " r9 ", " r7 ", "hd 7", "vii"]
            .iter()
            .any(|marker| lower.contains(marker));
        return if discrete || !lower.contains("graphics") { "discrete" } else { "integrated" };
    }
    "discrete"
}

fn text(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn number(value: &Value, key: &str) -> u64 {
    match value.get(key) {
        Some(Value::Number(n)) => n.as_u64().or_else(|| n.as_i64().map(|v| v.max(0) as u64)).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        // REG_BINARY (QWORD у старих драйверах) приходить масивом байтів little-endian.
        Some(Value::Array(bytes)) => bytes
            .iter()
            .take(8)
            .enumerate()
            .map(|(i, b)| b.as_u64().unwrap_or(0) << (8 * i))
            .sum(),
        _ => 0,
    }
}

/// WMI повертає один об'єкт замість масиву, коли елемент лише один.
fn items(value: Option<&Value>) -> Vec<&Value> {
    match value {
        Some(Value::Array(list)) => list.iter().filter(|v| v.is_object()).collect(),
        Some(object @ Value::Object(_)) => vec![object],
        _ => Vec::new(),
    }
}

/// Розбирає JSON зі скрипта [`SCRIPT`].
pub fn parse_specs(json: &str) -> PcSpecs {
    let root: Value = serde_json::from_str(json.trim_start_matches('\u{feff}')).unwrap_or(Value::Null);
    let mut specs = PcSpecs::default();

    if let Some(os) = items(root.get("os")).first() {
        let caption = text(os, "Caption");
        let build = text(os, "BuildNumber");
        let arch = text(os, "OSArchitecture");
        specs.os = [caption, if build.is_empty() { String::new() } else { format!("build {build}") }, arch]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" • ");
    }
    for cpu in items(root.get("cpu")) {
        if specs.cpu.is_empty() {
            specs.cpu = text(cpu, "Name").split_whitespace().collect::<Vec<_>>().join(" ");
            specs.cpu_mhz = number(cpu, "MaxClockSpeed") as u32;
        }
        specs.cores += number(cpu, "NumberOfCores") as u32;
        specs.threads += number(cpu, "NumberOfLogicalProcessors") as u32;
    }
    for module in items(root.get("ram")) {
        let size_mb = number(module, "Capacity") / (1024 * 1024);
        if size_mb == 0 {
            continue;
        }
        let configured = number(module, "ConfiguredClockSpeed") as u32;
        let speed = number(module, "Speed") as u32;
        let slot = [text(module, "DeviceLocator"), text(module, "BankLabel")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        specs.ram.push(MemoryModule {
            slot,
            size_mb,
            kind: memory_kind(number(module, "SMBIOSMemoryType"), number(module, "MemoryType")).to_string(),
            speed_mhz: if configured > 0 { configured } else { speed },
            manufacturer: text(module, "Manufacturer"),
        });
    }
    specs.ram_total_mb = specs.ram.iter().map(|m| m.size_mb).sum();

    // Точний обсяг відеопам'яті — у реєстрі драйвера (WMI обрізає його до 4 ГБ).
    let registry: Vec<(String, u64)> = items(root.get("vram"))
        .into_iter()
        .map(|entry| (text(entry, "DriverDesc"), number(entry, "Mem")))
        .collect();
    for gpu in items(root.get("gpu")) {
        let name = text(gpu, "Name");
        if name.is_empty() {
            continue;
        }
        let from_registry = registry
            .iter()
            .find(|(desc, mem)| *mem > 0 && desc.eq_ignore_ascii_case(&name))
            .map(|(_, mem)| *mem);
        let vram = from_registry.unwrap_or_else(|| number(gpu, "AdapterRAM"));
        specs.gpus.push(Gpu {
            kind: gpu_kind(&name).to_string(),
            vram_mb: vram / (1024 * 1024),
            driver: text(gpu, "DriverVersion"),
            name,
        });
    }
    specs
}

// ───────────────────────────── текст ─────────────────────────────

fn gb(mb: u64) -> String {
    let value = mb as f64 / 1024.0;
    if (value - value.round()).abs() < 0.05 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

/// Рядок планки: «8 GB • DDR4 • 3200 MHz».
pub fn module_line(module: &MemoryModule) -> String {
    let mut parts = vec![format!("{} GB", gb(module.size_mb))];
    if !module.kind.is_empty() {
        parts.push(module.kind.clone());
    }
    if module.speed_mhz > 0 {
        parts.push(format!("{} MHz", module.speed_mhz));
    }
    parts.join(" • ")
}

pub fn gpu_line(gpu: &Gpu) -> String {
    let kind = match gpu.kind.as_str() {
        "integrated" => "integrated",
        "virtual" => "virtual",
        _ => "discrete",
    };
    if gpu.vram_mb > 0 {
        format!("{} ({kind}, {} GB VRAM)", gpu.name, gb(gpu.vram_mb))
    } else {
        format!("{} ({kind})", gpu.name)
    }
}

/// Відеокарта, на якій Windows запустить гру за цим вибором.
pub fn chosen_gpu<'a>(gpus: &'a [Gpu], preference: &str) -> Option<&'a Gpu> {
    let real: Vec<&Gpu> = gpus.iter().filter(|g| g.kind != "virtual").collect();
    let find = |kind: &str| real.iter().copied().find(|g| g.kind == kind);
    match preference {
        "discrete" => find("discrete").or_else(|| real.first().copied()),
        "integrated" => find("integrated").or_else(|| real.first().copied()),
        _ => find("discrete").or_else(|| real.first().copied()),
    }
}

/// Чи є серед адаптерів дискретна відеокарта.
pub fn has_discrete(gpus: &[Gpu]) -> bool {
    gpus.iter().any(|g| g.kind == "discrete")
}

/// Автоматичний вибір для гравця, який ще не обирав сам: дискретна, якщо вона є
/// (або список адаптерів невідомий — WMI не відповів), інакше `auto`.
pub fn default_preference(gpus: &[Gpu]) -> &'static str {
    let real = gpus.iter().any(|g| g.kind != "virtual");
    if !real || has_discrete(gpus) {
        DEFAULT_GPU
    } else {
        "auto"
    }
}

/// Вибір, який справді піде в реєстр перед стартом `javaw.exe`. Обраної відеокарти фізично
/// немає (наприклад, «Дискретна» на ноутбуці лише з iGPU) — `auto`, щоб не зламати запуск.
/// Невідомий список адаптерів не змінює вибору гравця.
pub fn effective_preference<'a>(preference: &'a str, gpus: &[Gpu]) -> &'a str {
    let real: Vec<&Gpu> = gpus.iter().filter(|g| g.kind != "virtual").collect();
    if real.is_empty() {
        return preference;
    }
    match preference {
        "discrete" if !real.iter().any(|g| g.kind == "discrete") => "auto",
        "integrated" if !real.iter().any(|g| g.kind == "integrated") => "auto",
        other => other,
    }
}

/// Технічна секція для звіту про краш (англійською — її читає адміністратор).
pub struct ReportContext<'a> {
    pub ram_mb: u32,
    pub gpu_preference: &'a str,
    pub instance: &'a str,
    pub loader: &'a str,
    pub java: &'a str,
}

pub fn report_section(specs: &PcSpecs, ctx: &ReportContext) -> String {
    let mut out = String::from("=== SYSTEM SPECS (LOCAL DIAGNOSTICS) ===\n");
    out.push_str(&format!("OS: {}\n", if specs.os.is_empty() { "-" } else { &specs.os }));
    let cpu = if specs.cpu.is_empty() { "-".to_string() } else { specs.cpu.clone() };
    out.push_str(&format!(
        "CPU: {cpu} • {} cores / {} threads • {} MHz\n",
        specs.cores, specs.threads, specs.cpu_mhz
    ));
    out.push_str(&format!(
        "RAM: {} GB total • -Xmx{}M allocated\n",
        gb(specs.ram_total_mb),
        ctx.ram_mb
    ));
    for (index, module) in specs.ram.iter().enumerate() {
        let slot = if module.slot.is_empty() { String::new() } else { format!(" [{}]", module.slot) };
        out.push_str(&format!("  Module {}{slot}: {}\n", index + 1, module_line(module)));
    }
    out.push_str("GPUs:\n");
    if specs.gpus.is_empty() {
        out.push_str("  -\n");
    }
    for gpu in &specs.gpus {
        out.push_str(&format!("  {}\n", gpu_line(gpu)));
    }
    let chosen = chosen_gpu(&specs.gpus, ctx.gpu_preference)
        .map(|g| g.name.clone())
        .unwrap_or_else(|| "-".into());
    out.push_str(&format!("GPU for the game: {} → {chosen}\n", ctx.gpu_preference));
    out.push_str(&format!(
        "Instance: {} • Loader: {} • Java: {}\n",
        ctx.instance,
        if ctx.loader.is_empty() { "-" } else { ctx.loader },
        if ctx.java.is_empty() { "-" } else { ctx.java }
    ));
    out
}

// ───────────────────────────── збір даних ─────────────────────────────

/// Один прихований виклик PowerShell: WMI + обсяг відеопам'яті з реєстру драйверів.
const SCRIPT: &str = r#"$ErrorActionPreference='SilentlyContinue'
[Console]::OutputEncoding=[Text.Encoding]::UTF8
$o=[ordered]@{}
$o.os=@(Get-CimInstance Win32_OperatingSystem | Select-Object Caption,Version,BuildNumber,OSArchitecture)
$o.cpu=@(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors,MaxClockSpeed)
$o.ram=@(Get-CimInstance Win32_PhysicalMemory | Select-Object BankLabel,DeviceLocator,Capacity,Speed,ConfiguredClockSpeed,SMBIOSMemoryType,MemoryType,Manufacturer)
$o.gpu=@(Get-CimInstance Win32_VideoController | Select-Object Name,AdapterRAM,DriverVersion)
$o.vram=@(Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0*' | Select-Object DriverDesc,@{n='Mem';e={$_.'HardwareInformation.qwMemorySize'}})
$o | ConvertTo-Json -Depth 4 -Compress"#;

static SPECS: tokio::sync::OnceCell<PcSpecs> = tokio::sync::OnceCell::const_new();

async fn query() -> PcSpecs {
    let mut command = tokio::process::Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    crate::util::hide_window(&mut command);
    let output = tokio::time::timeout(std::time::Duration::from_secs(20), command.output()).await;
    let mut specs = match output {
        Ok(Ok(output)) => parse_specs(&String::from_utf8_lossy(&output.stdout)),
        _ => PcSpecs::default(),
    };
    // Запасні значення без WMI: хоч щось корисне у звіті.
    if specs.ram_total_mb == 0 {
        specs.ram_total_mb = crate::system::total_ram_mb();
    }
    if specs.threads == 0 {
        specs.threads = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0);
    }
    if specs.os.is_empty() {
        specs.os = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    }
    specs
}

/// Характеристики ПК (збираються один раз за сеанс, далі — з пам'яті).
pub async fn specs() -> PcSpecs {
    SPECS.get_or_init(query).await.clone()
}

// ───────────────────────────── вибір відеокарти ─────────────────────────────

/// Значення `UserGpuPreferences` для вибору: `None` — прибрати (вирішує Windows).
pub fn preference_value(preference: &str) -> Option<&'static str> {
    match preference {
        "discrete" => Some("GpuPreference=2;"),
        "integrated" => Some("GpuPreference=1;"),
        _ => None,
    }
}

/// Записує (або прибирає) вибір відеокарти для конкретного `javaw.exe`.
/// Помилка не заважає запуску гри — лише повертається для журналу.
#[cfg(windows)]
pub fn apply_gpu_preference(java: &std::path::Path, preference: &str) -> crate::error::Result<()> {
    use windows::core::{HSTRING, w};
    use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let name = HSTRING::from(java.as_os_str());
    let key = w!("Software\\Microsoft\\DirectX\\UserGpuPreferences");
    let status = match preference_value(preference) {
        Some(value) => {
            let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key,
                    &name,
                    REG_SZ.0,
                    Some(data.as_ptr().cast()),
                    (data.len() * 2) as u32,
                )
            }
        }
        None => {
            let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, &name) };
            // Значення й так немає — це нормальний стан «Автоматично».
            if status.0 == 2 {
                return Ok(());
            }
            status
        }
    };
    if status.is_err() {
        return crate::error::fail(tr(
            "Не вдалося зберегти вибір відеокарти в реєстрі",
            "Couldn't save the GPU choice in the registry",
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn apply_gpu_preference(_java: &std::path::Path, _preference: &str) -> crate::error::Result<()> {
    let _ = tr("", "");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"os":[{"Caption":"Microsoft Windows 11 Pro","Version":"10.0.26200","BuildNumber":"26200","OSArchitecture":"64-bit"}],
      "cpu":{"Name":"AMD Ryzen 7 5800X 8-Core Processor   ","NumberOfCores":8,"NumberOfLogicalProcessors":16,"MaxClockSpeed":3801},
      "ram":[{"BankLabel":"P0 CHANNEL A","DeviceLocator":"DIMM 1","Capacity":8589934592,"Speed":3200,"ConfiguredClockSpeed":3200,"SMBIOSMemoryType":26,"MemoryType":0,"Manufacturer":"Kingston"},
             {"BankLabel":"P0 CHANNEL B","DeviceLocator":"DIMM 2","Capacity":"8589934592","Speed":3600,"ConfiguredClockSpeed":0,"SMBIOSMemoryType":0,"MemoryType":0,"Manufacturer":""}],
      "gpu":[{"Name":"NVIDIA GeForce RTX 3070","AdapterRAM":4293918720,"DriverVersion":"32.0.15.6094"},
             {"Name":"AMD Radeon(TM) Graphics","AdapterRAM":536870912,"DriverVersion":"31.0"}],
      "vram":[{"DriverDesc":"NVIDIA GeForce RTX 3070","Mem":8589934592},{"DriverDesc":"AMD Radeon(TM) Graphics","Mem":[0,0,0,32,0,0,0,0]}]}"#;

    #[test]
    fn wmi_answer_is_parsed_per_module() {
        let specs = parse_specs(SAMPLE);
        assert_eq!(specs.os, "Microsoft Windows 11 Pro • build 26200 • 64-bit");
        assert_eq!(specs.cpu, "AMD Ryzen 7 5800X 8-Core Processor");
        assert_eq!((specs.cores, specs.threads, specs.cpu_mhz), (8, 16, 3801));
        assert_eq!(specs.ram.len(), 2);
        assert_eq!(specs.ram_total_mb, 16384);
        assert_eq!(module_line(&specs.ram[0]), "8 GB • DDR4 • 3200 MHz");
        // Без типу й без «налаштованої» частоти — беремо номінальну, тип не вигадуємо.
        assert_eq!(module_line(&specs.ram[1]), "8 GB • 3600 MHz");
        assert_eq!(specs.gpus[0].vram_mb, 8192, "VRAM from the driver registry, not the 4 GB WMI cap");
        assert_eq!(specs.gpus[1].vram_mb, 512, "REG_BINARY QWORD");
        assert_eq!(specs.gpus[1].kind, "integrated");
    }

    #[test]
    fn broken_or_empty_answers_do_not_panic() {
        let specs = parse_specs("");
        assert!(specs.ram.is_empty() && specs.gpus.is_empty());
        let specs = parse_specs(r#"{"ram":{"Capacity":0},"gpu":null}"#);
        assert!(specs.ram.is_empty());
    }

    #[test]
    fn ddr_types_from_smbios_and_legacy_fields() {
        assert_eq!(memory_kind(24, 0), "DDR3");
        assert_eq!(memory_kind(26, 0), "DDR4");
        assert_eq!(memory_kind(34, 0), "DDR5");
        assert_eq!(memory_kind(35, 0), "LPDDR5");
        assert_eq!(memory_kind(0, 24), "DDR3");
        assert_eq!(memory_kind(2, 1), "");
    }

    #[test]
    fn gpu_kinds_by_name() {
        for name in ["NVIDIA GeForce GTX 1650", "AMD Radeon RX 6700 XT", "Intel(R) Arc(TM) A770", "Radeon Pro W6800"] {
            assert_eq!(gpu_kind(name), "discrete", "{name}");
        }
        for name in ["Intel(R) UHD Graphics 630", "Intel(R) Iris(R) Xe Graphics", "AMD Radeon(TM) Vega 8 Graphics", "AMD Radeon 780M Graphics", "Intel(R) Arc(TM) Graphics"] {
            assert_eq!(gpu_kind(name), "integrated", "{name}");
        }
        assert_eq!(gpu_kind("Microsoft Basic Display Adapter"), "virtual");
    }

    #[test]
    fn report_lists_every_module_and_the_chosen_gpu() {
        let specs = parse_specs(SAMPLE);
        let text = report_section(
            &specs,
            &ReportContext { ram_mb: 6144, gpu_preference: "integrated", instance: "Fabric 1.21.1", loader: "fabric 0.16.9", java: "21" },
        );
        assert!(text.starts_with("=== SYSTEM SPECS (LOCAL DIAGNOSTICS) ===\n"));
        assert!(text.contains("RAM: 16 GB total • -Xmx6144M allocated"));
        assert!(text.contains("Module 1 [DIMM 1]: 8 GB • DDR4 • 3200 MHz"));
        assert!(text.contains("Module 2 [DIMM 2]: 8 GB • 3600 MHz"));
        assert!(text.contains("NVIDIA GeForce RTX 3070 (discrete, 8 GB VRAM)"));
        assert!(text.contains("GPU for the game: integrated → AMD Radeon(TM) Graphics"));
        assert!(text.contains("Instance: Fabric 1.21.1 • Loader: fabric 0.16.9 • Java: 21"));
    }

    #[test]
    fn registry_values_for_each_choice() {
        assert_eq!(preference_value("discrete"), Some("GpuPreference=2;"));
        assert_eq!(preference_value("integrated"), Some("GpuPreference=1;"));
        assert_eq!(preference_value("auto"), None);
        assert_eq!(preference_value("garbage"), None);
    }

    fn gpu(kind: &str) -> Gpu {
        Gpu { name: format!("{kind} gpu"), kind: kind.into(), ..Gpu::default() }
    }

    #[test]
    fn discrete_is_default_only_when_present() {
        assert_eq!(DEFAULT_GPU, "discrete");
        let laptop = [gpu("integrated"), gpu("discrete")];
        let igpu_only = [gpu("integrated"), gpu("virtual")];
        assert!(has_discrete(&laptop));
        assert!(!has_discrete(&igpu_only));
        assert_eq!(default_preference(&laptop), "discrete");
        assert_eq!(default_preference(&igpu_only), "auto");
        // WMI не відповів — лишаємо дискретну (на ПК з однією відеокартою Windows візьме її).
        assert_eq!(default_preference(&[]), "discrete");
    }

    #[test]
    fn missing_gpu_falls_back_to_auto_before_launch() {
        let laptop = [gpu("integrated"), gpu("discrete")];
        let igpu_only = [gpu("integrated")];
        let desktop = [gpu("discrete")];
        assert_eq!(effective_preference("discrete", &laptop), "discrete");
        assert_eq!(preference_value(effective_preference("discrete", &laptop)), Some("GpuPreference=2;"));
        assert_eq!(effective_preference("discrete", &igpu_only), "auto");
        assert_eq!(effective_preference("integrated", &desktop), "auto");
        assert_eq!(effective_preference("integrated", &laptop), "integrated");
        assert_eq!(effective_preference("auto", &laptop), "auto");
        assert_eq!(effective_preference("discrete", &[]), "discrete");
    }
}
