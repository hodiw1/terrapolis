export const NICK_RE = /^[A-Za-z0-9_]{3,16}$/;
/** @username акаунта Terrapolis (збігається з `config::validate_username`). */
export const USER_RE = /^[A-Za-z0-9_]{3,20}$/;
export const MB = 1024 * 1024;
/* Скорочені анімації: або так налаштовано у Windows, або гравець обрав «Скорочені» / «Без анімацій». */
const systemReduce = matchMedia("(prefers-reduced-motion: reduce)");
const motionWatchers = new Set();
let motionMode = "full";
export const reduceMotion = {
  get matches() {
    return motionMode !== "full" || systemReduce.matches;
  },
  addEventListener(type, watcher) {
    systemReduce.addEventListener?.(type, watcher);
    motionWatchers.add(watcher);
  }
};
/** `full` | `reduced` | `none` — з налаштувань (викликає theme.js). */
export function setMotionMode(mode) {
  if (mode === motionMode) return;
  motionMode = mode;
  for (const watcher of motionWatchers) watcher();
}
/** CurseForge у каталозі контенту (потрібен API-ключ гравця). Має збігатися з
 *  `ENABLE_CURSEFORGE` у src-tauri/src/constants.rs. */
export const ENABLE_CURSEFORGE = true;
/* ═══════════════════════════ СТАН ═══════════════════════════ */

export const S = {
  /** Підсумок Інспектора для власних збірок: id → { errors, warnings, key }. */
  health: {},
  tab: "home",
  launcherVersion: "",
  totalRam: 8192,
  maxRam: 6144,
  settings: null,
  profiles: [],
  activeProfile: "",
  binding: null,
  projectList: null,
  projectListError: "",
  pickedProject: "",
  view: null,
  viewError: null,
  activeId: "",
  busy: null,
  phase: null,
  percent: 0,
  running: null,
  /** Стан 3 розділеної кнопки: показано «Закрити гру? ✓ ✕». */
  stopConfirm: false,
  /** Гра закривається через «✓» (чекаємо stop_instance / подію game-state). */
  stopping: false,
  updating: false,
  disk: [],

  server: new Map(),
  menuFor: null,
  /** Остання перевірка оновлення лаунчера (UpdateCheck з бекенда). */
  update: null,
  /** «Пізніше» — до наступного запуску. */
  updateDismissed: false,
  /** Відкрито незнімне вікно обов'язкового оновлення: інтерфейс і гарячі клавіші заблоковано. */
  requiredUpdateLocked: false,
  requiredRelease: null,
  /** Іде перевірка кнопкою «Синхронізувати» (повторні кліки ігноруються). */
  syncing: false,
  /** Шаблони дзеркал контенту — для картинок збірок із GitHub. */
  mirrors: null,
  /** Назва готової збірки, яка зараз встановлюється (для прогресу в «острові»). */
  modpackName: "",
  /** Відкрито системний діалог вибору файлу/папки (повторні кліки ігноруються). */
  picking: false,
  /** Акаунт Terrapolis (AccountView з бекенда): @username, синхронізація, конфлікт імені. */
  account: null,
  /** Остання відповідь social_snapshot (друзі, заявки, запити доступу). */
  social: null,
  /** performance.now() у момент отримання social — для живих таймерів гри. */
  socialAt: 0,
  /** Хмара Terrapolis відповідає (null — ще невідомо). */
  cloudOnline: null,
  /** Мережа лаунчера: true — онлайн, false — офлайн (збірки проєкту недоступні), null — ще невідомо. */
  net: null,
  /** Режим сну (подія `launcher-sleep` з Rust): вікно згорнуте під час гри, WebView приховано. */
  asleep: false
};
/** Інтерфейс не на екрані (згорнуте/приховане вікно або режим сну): жодних таймерів, анімацій і кадрів. */
export function dormant() {
  return document.hidden || S.asleep;
}
/** Слоти ігрових ніків (і скінів) — збігається з `commands::MAX_PROFILES` у Rust. */
export const PROFILE_LIMIT = 5;

export function current() {
  return S.view?.instances.find((i) => i.id === S.activeId) || null;
}
export function activeProfile() {
  return S.profiles.find((p) => p.id === S.activeProfile) || null;
}
