<div align="center">
  <img src="website/assets/logo.png" alt="Terrapolis" width="480" />
</div>

<div align="center">

# 🏛️ TERRAPOLIS

**Легкий і швидкий десктопний ігровий лаунчер: керуй збірками, модами, грай із друзями та підключайся до проєктів спільноти**

*Lightweight and fast desktop game launcher: manage modpacks, customize mods, play with friends, and join community projects*

<p>
  <img src="https://img.shields.io/badge/Release-v0.6.0-22c55e?style=for-the-badge&logo=github&logoColor=white" alt="Release v0.6.0" />
  <img src="https://img.shields.io/badge/Core-Rust-dea584?style=for-the-badge&logo=rust&logoColor=black" alt="Rust" />
  <img src="https://img.shields.io/badge/Engine-Tauri_v2-24C8DB?style=for-the-badge&logo=tauri&logoColor=white" alt="Tauri v2" />
  <img src="https://img.shields.io/badge/UI-WebView2-0078D7?style=for-the-badge&logo=microsoftedge&logoColor=white" alt="WebView2" />
  <img src="https://img.shields.io/badge/Platform-Windows-0078D6?style=for-the-badge&logo=windows&logoColor=white" alt="Windows" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-3da639?style=for-the-badge&logo=gnu&logoColor=white" alt="License GNU GPL-3.0" /></a>
</p>

[🇺🇦 Українська](#-українська-версія) • [🇬🇧 English](#-english-version)

</div>

---

## 🇺🇦 Українська версія

### ✨ Про проєкт

**Terrapolis** — це настільний клієнт керування збірками та запуску ігрових інстанцій для Windows, побудований на стеку **Rust + WebView2 (Tauri v2)**. Лаунчер дозволяє створювати власні збірки з потрібною версією гри й завантажувачем, встановлювати контент із **Modrinth** та **CurseForge**, обмінюватися збірками з друзями, а також підключатися до **проєктів спільноти** за кодом або адресою репозиторію (`owner/repo`).

Використання системного компонента **WebView2** та скомпільованого бекенду на **Rust** дозволяє обійтися без вбудованого браузера Chromium, зменшити споживання оперативної пам'яті у фоні та забезпечити швидкий запуск із локального кешу.

### 🚀 Основні можливості

- ⚡ **Нативна архітектура (Rust + WebView2):** миттєвий старт із дискового кешу, модульний інтерфейс, фонове хешування файлів і нативні діалоги вибору файлів Windows.
- 👤 **Акаунт, 3D-скіни та друзі:** унікальний `@username` із прив'язкою до пристрою, кодом відновлення та можливістю повного видалення профілю; до 5 ігрових ніків зі скінами в інтерактивному **3D-прев'ю** (з підтримкою другого шару), список друзів, **Rich Presence** із живим таймером ігрової сесії та режим невидимки.
- 🤝 **Спільні збірки з друзями:** налаштування видимості власних збірок (*Приватна*, *Публічна для друзів*, *За проханням*), система запитів на доступ і встановлення збірок друзів в один клік.
- 🧩 **Власні збірки:** підтримка *Vanilla, Fabric, Forge, NeoForge, Quilt* і нативного клієнта *[Horizon (Rust)](https://github.com/horizon-rust/horizon)* для Minecraft 26.3 (потрібна ліцензійна гра й ресурси, підготовлені офіційним Horizon Launcher), імпорт та експорт архівів `.zip`, автоматичне завантаження **Java (Adoptium Temurin JRE)** і потрібних модлоадерів.
- 🛒 **Каталог контенту:** пошук і встановлення модів, ресурс-паків, шейдерів (із підказкою та встановленням Iris / Oculus) і готових збірок (`.mrpack` з Modrinth, `.zip` з CurseForge) із фільтрацією під версію гри та завантажувач.
- 🌐 **Проєкти спільноти:** підключення за кодом або `owner/repo`, перегляд списку публічних проєктів, швидка синхронізація збірок через дзеркала без затримок CDN та перевірка цілісності файлів за **SHA-256**.
- 🛡️ **Дзеркала, офлайн-режим і захист даних:** автоматичний вибір найшвидшого дзеркала, автономний запуск встановлених збірок без інтернету, збереження особистих світів гравця (`saves/`) під час оновлення й ремонту, а також утиліта **Manifest Builder** для авторів проєктів: публікація збірки в один клік (SHA-256, `manifest.json`, `projects.json`, git push).
- 🎨 **Персоналізація та налаштування:** структуровані налаштування зі швидкою навігацією по розділах, світла, темна й системна теми, 12 акцентних палітр і власний колір, матеріали вікна Windows 11 (Mica / Acrylic), матове скло, інтерактивний **Dynamic Island** з історією дій, звукові сповіщення та двомовний інтерфейс (`UKR` / `ENG`).
- 🚀 **Кероване оновлення клієнта:** перевірка нових версій через **GitHub Releases** із переглядом Changelog, підтримкою обов'язкових оновлень та опціональним автооновленням.

### 🛠️ Технологічний стек

| Компонент | Технологія | Призначення |
| :--- | :--- | :--- |
| **Backend & Core** | ![Rust](https://img.shields.io/badge/-Rust-000000?style=flat-square&logo=rust&logoColor=dea584) | Файлова система, хешування SHA-1/SHA-256/SHA-512, мережеві запити, запуск JVM |
| **Desktop Framework** | ![Tauri](https://img.shields.io/badge/-Tauri_v2-000000?style=flat-square&logo=tauri&logoColor=24C8DB) | Зв'язок між Rust-ядром та інтерфейсом, системні події |
| **Frontend Runtime** | ![WebView2](https://img.shields.io/badge/-WebView2-0078D7?style=flat-square&logo=microsoftedge&logoColor=0078D7) | Легкий рендеринг модульного UI та 3D-прев'ю скінів засобами Windows |
| **Cloud & Social** | ![Supabase](https://img.shields.io/badge/-Supabase-000000?style=flat-square&logo=supabase&logoColor=3ECF8E) | Акаунти `@username`, список друзів, Rich Presence та обмін збірками |
| **CI/CD & Hosting** | ![GitHub Actions](https://img.shields.io/badge/-GitHub_Actions-000000?style=flat-square&logo=githubactions&logoColor=2088FF) | Автоматична хмарна збірка `.exe` та дистрибуція оновлень |

> CurseForge працює з безкоштовним API-ключем (Налаштування → «Джерела модів» або змінна середовища `CURSEFORGE_API_KEY`). Modrinth працює без ключа.

### 📥 Встановлення

1. Перейдіть у розділ **[Releases](../../releases)** цього репозиторію.
2. Відкрийте актуальний випуск **`v0.6.0`**.
3. У блоці **Assets** завантажте інсталятор **`terrapolis-installer.exe`** або портативну версію **`terrapolis-portable.exe`**.
4. Запустіть лаунчер, пройдіть початкове налаштування профілю та обирайте збірку або підключайте проєкт спільноти.

### 🔨 Збірка з вихідного коду

Потрібні Windows 10/11, [Rust](https://rustup.rs) (stable, MSVC) і Visual Studio Build Tools з компонентом «Desktop development with C++».

```powershell
git clone https://github.com/hodiw1/terrapolis.git
cd terrapolis
cargo install tauri-cli --version "^2" --locked
cd src-tauri
cargo tauri build
```

Готові файли: `target/release/Terrapolis.exe` та інсталятор у `target/release/bundle/nsis/`. Хеш власної збірки може відрізнятися від релізного: він залежить від версії компілятора й середовища.

**Перевірка файлів релізу.** Релізи збирає [GitHub Actions](../../actions) з коду цього репозиторію. Починаючи з `v0.6.0`, до них додаються `SHA256SUMS.txt` і підпис походження GitHub:

```powershell
Get-FileHash .\terrapolis-installer.exe -Algorithm SHA256
gh attestation verify .\terrapolis-installer.exe --repo hodiw1/terrapolis
```

### 🗺️ Roadmap розвитку

- ✅ **`v0.1.x – v0.2.x`** — Базовий каркас на Rust + Tauri v2, мульти-проєктна архітектура та графітовий UI.
- ✅ **`v0.3.x`** — Запуск і створення збірок, система дзеркал, офлайн-режим, дебагер цілісності, підтримка стартових світів (`saves/`) та слайд-шоу фонів.
- ✅ **`v0.4.x`** — Самостійний режим без обов'язкового проєкту, каталог контенту, акцентні палітри, єдиний акаунт `@username`, друзі з Rich Presence, спільні збірки та код відновлення.
- ✅ **`v0.5.x`** — Модульна архітектура фронтенду, швидка синхронізація дзеркал без затримок CDN, оновлені вкладки «Акаунт» і «Налаштування», обов'язкові оновлення клієнта та швидка публікація в `manifest-builder` з автоматичним оновленням `projects.json`.
- 🚀 **`v0.6.x`** *(актуальний етап)* — Новий макет «Переоформлений» із власними фонами та фільтрами збірок, плавніші анімації й менше навантаження на WebView2, підтримка нативного Rust-клієнта **Horizon**.
- 🔮 **`v0.7.x+`** — Подальший розвиток платформи та нові можливості спільноти.

### 📄 Ліцензія

Terrapolis розповсюджується за ліцензією **[GNU GPL-3.0](LICENSE)**. Код можна вільно використовувати, вивчати, змінювати й поширювати. Змінені версії та форки, які ви поширюєте, мають залишатися відкритими під тією самою ліцензією зі збереженням авторства.

---

## 🇬🇧 English Version

### ✨ About the Project

**Terrapolis** is a desktop modpack manager and game instance launcher for Windows built on **Rust + WebView2 (Tauri v2)**. It lets you create custom modpacks with your preferred game version and mod loader, install content from **Modrinth** and **CurseForge**, share packs with friends, and connect to **community projects** via an invite code or repository path (`owner/repo`).

By relying on the native Windows **WebView2** runtime and a compiled **Rust** backend instead of bundling Chromium, Terrapolis keeps background memory usage low and starts quickly from local cache.

### 🚀 Key Features

- ⚡ **Native Architecture (Rust + WebView2):** instant startup from disk cache, modular UI, multi-threaded file hashing, and native Windows file dialogs.
- 👤 **Account, 3D Skins & Friends:** unique `@username` tied to your device with a recovery code and full account deletion option; up to 5 in-game nicknames with individual skins in an interactive **3D viewer** (including outer layer support), friends list, **Rich Presence** with a live session timer, and invisible mode.
- 🤝 **Sharing Modpacks with Friends:** configurable visibility for custom instances (*Private*, *Public for friends*, *On request*), access request workflow, and one-click installation of shared packs.
- 🧩 **Custom Modpacks:** support for *Vanilla, Fabric, Forge, NeoForge, and Quilt*, plus the native *[Horizon (Rust)](https://github.com/horizon-rust/horizon)* client for Minecraft 26.3 (requires a licensed copy of the game and resources prepared by the official Horizon Launcher), `.zip` archive import/export, and automatic setup of **Java (Adoptium Temurin JRE)** and mod loaders.
- 🛒 **Content Catalog:** search and install mods, resource packs, shaders (with Iris / Oculus detection and one-click install), and ready-to-play modpacks (`.mrpack` from Modrinth, `.zip` from CurseForge) filtered by game version and loader.
- 🌐 **Community Projects:** connect via project code or `owner/repo`, browse public projects, synchronize modpacks rapidly across mirrors without CDN caching delays, and verify file integrity with **SHA-256**.
- 🛡️ **Mirrors, Offline Mode & Data Protection:** automatic selection of the fastest mirror, offline launch for installed instances, preservation of player worlds (`saves/`) during updates and repairs, plus the **Manifest Builder** tool for project maintainers: one-click publishing (SHA-256, `manifest.json`, `projects.json`, git push).
- 🎨 **Customization & Settings:** structured settings with a quick-jump section sidebar, six accent palettes, an interactive **Dynamic Island** with action history, audio notifications, and a bilingual interface (`UKR` / `ENG`).
- 🚀 **Controlled Client Updates:** automatic update checks via **GitHub Releases** with Changelog preview, support for required updates, and optional auto-update.

### 🛠️ Tech Stack

| Component | Technology | Purpose |
| :--- | :--- | :--- |
| **Backend & Core** | ![Rust](https://img.shields.io/badge/-Rust-000000?style=flat-square&logo=rust&logoColor=dea584) | File system operations, SHA-1/SHA-256/SHA-512 hashing, networking, JVM launch |
| **Desktop Framework** | ![Tauri](https://img.shields.io/badge/-Tauri_v2-000000?style=flat-square&logo=tauri&logoColor=24C8DB) | Bridge between the Rust core and UI, native system events |
| **Frontend Runtime** | ![WebView2](https://img.shields.io/badge/-WebView2-0078D7?style=flat-square&logo=microsoftedge&logoColor=0078D7) | Lightweight rendering of the modular UI and 3D skin preview via Windows |
| **Cloud & Social** | ![Supabase](https://img.shields.io/badge/-Supabase-000000?style=flat-square&logo=supabase&logoColor=3ECF8E) | `@username` accounts, friends list, Rich Presence, and modpack sharing |
| **CI/CD & Hosting** | ![GitHub Actions](https://img.shields.io/badge/-GitHub_Actions-000000?style=flat-square&logo=githubactions&logoColor=2088FF) | Automated cloud `.exe` builds and update distribution |

> CurseForge works with a free API key (Settings → "Mod sources" or the `CURSEFORGE_API_KEY` environment variable). Modrinth works without an API key.

### 📥 Installation

1. Go to the **[Releases](../../releases)** page of this repository.
2. Open the latest **`v0.6.0`** release.
3. Under **Assets**, download either the Windows installer **`terrapolis-installer.exe`** or the standalone portable executable **`terrapolis-portable.exe`**.
4. Launch Terrapolis, complete the initial profile setup, and create a modpack or connect to a community project.

### 🔨 Build from source

You need Windows 10/11, [Rust](https://rustup.rs) (stable, MSVC) and Visual Studio Build Tools with the "Desktop development with C++" workload.

```powershell
git clone https://github.com/hodiw1/terrapolis.git
cd terrapolis
cargo install tauri-cli --version "^2" --locked
cd src-tauri
cargo tauri build
```

Output: `target/release/Terrapolis.exe` and the installer in `target/release/bundle/nsis/`. The hash of your own build may differ from the release: it depends on the compiler version and environment.

**Verifying release files.** Releases are built by [GitHub Actions](../../actions) from the code in this repository. Starting with `v0.6.0`, they include `SHA256SUMS.txt` and a GitHub provenance attestation:

```powershell
Get-FileHash .\terrapolis-installer.exe -Algorithm SHA256
gh attestation verify .\terrapolis-installer.exe --repo hodiw1/terrapolis
```

### 🗺️ Roadmap

- ✅ **`v0.1.x – v0.2.x`** — Core architecture on Rust + Tauri v2, multi-project structure, and graphite UI.
- ✅ **`v0.3.x`** — Modpack launching and creation, mirror fallback system, offline mode, integrity debugger, starter worlds (`saves/`), and background slideshows.
- ✅ **`v0.4.x`** — Standalone mode without a required project, content catalog, accent palettes, unified `@username` accounts, friends with Rich Presence, shared modpacks, and recovery codes.
- ✅ **`v0.5.x`** — Modular frontend architecture, fast mirror synchronization without CDN delays, redesigned Account and Settings views, required client updates, and fast publishing in `manifest-builder` with automatic `projects.json` updates.
- 🚀 **`v0.6.x`** *(current)* — New "Redesigned" layout with custom backgrounds and modpack filters, smoother animations with a lighter WebView2 load, and support for the native Rust client **Horizon**.
- 🔮 **`v0.7.x+`** — Further platform improvements and new community features.

### 📄 License

Terrapolis is distributed under the **[GNU GPL-3.0](LICENSE)** license. You may freely use, study, change and share the code. Modified versions and forks that you distribute must stay open under the same license and keep the authorship notices.

---

<div align="center">
  <sub>Розроблено командою <b>HDT</b> • Developed by <b>HDT</b> • 2026 • <a href="LICENSE">GNU GPL-3.0</a></sub><br/>
  <sub>NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT.</sub>
</div>
