//! Стан мережі лаунчера: «Онлайн» / «Офлайн».
//!
//! Фонова перевірка — короткий `HEAD` до хмари Terrapolis і до списку версій Mojang
//! (досить відповіді будь-якого з них, навіть з кодом помилки: головне — що мережа є).
//! Зміна стану надсилається в інтерфейс подією `network-status`.
//!
//! Офлайн збірки проєкту не запускаються й не встановлюються (вони мають бути завжди
//! актуальними), а власні збірки й кешовані дані працюють як завжди.

use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use reqwest::Client;
use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::constants::SUPABASE_URL;
use crate::custom::VERSION_MANIFEST_URL;
use crate::error::{fail, Result};
use crate::i18n::tr;
use crate::state::AppState;

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Онлайн перевіряємо рідше, офлайн — частіше, щоб швидко помітити повернення мережі.
const ONLINE_INTERVAL: Duration = Duration::from_secs(30);
const OFFLINE_INTERVAL: Duration = Duration::from_secs(10);

const UNKNOWN: u8 = 0;
const ONLINE: u8 = 1;
const OFFLINE: u8 = 2;

pub struct NetworkState {
    status: AtomicU8,
}

impl NetworkState {
    pub fn new() -> Self {
        Self {
            status: AtomicU8::new(UNKNOWN),
        }
    }

    /// `Some(true)` — онлайн, `Some(false)` — офлайн, `None` — ще не перевіряли.
    pub fn online(&self) -> Option<bool> {
        match self.status.load(Ordering::SeqCst) {
            ONLINE => Some(true),
            OFFLINE => Some(false),
            _ => None,
        }
    }
}

/// Головне дзеркало файлів збірок: якщо відповідає воно, збірки проєкту працюють,
/// навіть коли хмара Terrapolis чи сервери Mojang недоступні.
const CONTENT_PROBE_URL: &str = "https://raw.githubusercontent.com/";

/// Будь-яка HTTP-відповідь від будь-якого з джерел = мережа є.
async fn probe(client: &Client) -> bool {
    let checks = [SUPABASE_URL, VERSION_MANIFEST_URL, CONTENT_PROBE_URL].map(|url| {
        Box::pin(async move {
            client
                .head(url)
                .timeout(PROBE_TIMEOUT)
                .send()
                .await
                .map(|_| ())
        })
    });
    futures_util::future::select_ok(checks).await.is_ok()
}

/// Перевіряє мережу зараз, зберігає результат і повідомляє інтерфейс, якщо стан змінився.
pub async fn refresh(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let online = probe(&state.client).await;
    let value = if online { ONLINE } else { OFFLINE };
    if state.network.status.swap(value, Ordering::SeqCst) != value {
        let _ = app.emit("network-status", json!({ "online": online }));
    }
    online
}

/// Фонова перевірка мережі на весь час роботи лаунчера.
pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            let online = refresh(&app).await;
            let state = app.state::<AppState>();
            if state.is_shutting_down() {
                return;
            }
            tokio::time::sleep(if online { ONLINE_INTERVAL } else { OFFLINE_INTERVAL }).await;
        }
    });
}

/// Текст для інтерфейсу й помилок: чому збірку проєкту офлайн не запустити.
pub fn offline_project_text() -> &'static str {
    tr(
        "Офлайн-режим: збірки проєкту запускаються й встановлюються лише з інтернетом — вони мають бути завжди актуальними. Власні збірки працюють і без мережі.",
        "Offline mode: project modpacks can only be launched and installed online — they must always be up to date. Custom modpacks work without a connection.",
    )
}

/// Збірки проєкту — лише онлайн. Якщо мережу ще не перевіряли або вона була недоступна,
/// перевіряємо ще раз (до 5 с), щоб не заблокувати гравця через застарілий стан.
pub async fn ensure_online(app: &AppHandle) -> Result<()> {
    let state = app.state::<AppState>();
    if state.network.online() == Some(true) || refresh(app).await {
        return Ok(());
    }
    fail(offline_project_text())
}

#[derive(Serialize)]
pub struct NetworkView {
    /// `null` — ще не перевіряли.
    pub online: Option<bool>,
}

/// Поточний стан мережі; `refresh: true` — перевірити просто зараз (події вікна `online`/`offline`).
#[tauri::command]
pub async fn network_status(app: AppHandle, state: State<'_, AppState>, refresh: Option<bool>) -> Result<NetworkView> {
    if refresh.unwrap_or(false) || state.network.online().is_none() {
        self::refresh(&app).await;
    }
    Ok(NetworkView {
        online: state.network.online(),
    })
}
