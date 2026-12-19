import { invoke } from "./api.js";
import { prefetchAssets, storageGet, storageSet } from "./assets.js";
import { $, el } from "./dom.js";
import { renderHero } from "./hero.js";
import { plural, t } from "./i18n.js";
import { loadSeq, renderList, renderTop } from "./instances.js";
import { idleIsland, setIsland } from "./island.js";
import { renderMarkdown } from "./markdown.js";
import { renderPlay } from "./play.js";
import { conceal, isShown, reveal } from "./motion.js";
import { megabytes } from "./progress.js";
import { changelogDate, renderProject } from "./project.js";
import { S } from "./state.js";
import { dismissToast, toast } from "./toast.js";
import { closeModal, errHuman, openModal } from "./ui.js";
import { errText, esc } from "./util.js";

/* ═══════════════════════════ СТАРТ ═══════════════════════════ */

/* ═══ Microsoft Edge WebView2 Runtime: пропозиція оновити застарілу версію ═══ */

/** «Пізніше» відкладає пропозицію на тиждень (або доки версія WebView2 не зміниться). */
const WEBVIEW_SNOOZE_MS = 7 * 24 * 60 * 60 * 1000;
export async function checkWebview() {
  let status;
  try {
    status = await invoke("check_webview");
  } catch {
    return;
  }
  if (!status?.outdated) return;
  const snoozed = storageGet("wv2:skip");
  if (snoozed?.installed === status.installed && Date.now() - snoozed.at < WEBVIEW_SNOOZE_MS) return;
  const versions = status.latest ? t("wv2.versions", { installed: status.installed, latest: status.latest }) : t("wv2.installed", { installed: status.installed });
  toast({
    id: "webview",
    icon: "alert",
    tone: "warn",
    title: t("wv2.title"),
    text: t("wv2.text") + " " + versions,
    actions: [
      { id: "later", label: t("wv2.later"), kind: "plain", onClick: () => storageSet("wv2:skip", { installed: status.installed, at: Date.now() }) },
      {
        id: "update",
        label: t("wv2.update"),
        kind: "primary",
        onClick: () => invoke("open_webview_download").catch((error) => setIsland("error", errHuman(error)))
      }
    ]
  });
}

/* ═══ оновлення лаунчера: сповіщення, Changelog, встановлення ═══ */

function showRestarting() {
  el.bootText.textContent = t("update.restarting");
  el.boot.classList.remove("gone");
}
/**
 * Перевірка при запуску (і кнопкою в Налаштуваннях). Автооновлення бекенд ставить сам;
 * інакше — сповіщення «v0.2.5 → v0.3.0» з кнопками «Пізніше», «Що нового», «Завантажити».
 */
export async function checkUpdate({ manual = false } = {}) {
  // Сама перевірка йде у фоні й нічого не блокує; кнопки замикає лише справжнє завантаження
  // (перша подія прогресу, див. onUpdateProgress).
  let result = null;
  try {
    result = await invoke("check_launcher_update");
    S.update = result;
    if (result.restarting) {
      showRestarting();
      return;
    }
    if (result.required && result.release) showRequiredUpdate(result);
    else if (result.available && result.release && (manual || !S.updateDismissed)) showUpdateToast(result);
    else if (!result.available && !result.error) dismissToast($("toast-update"));
    if (result.error) {
      if (manual && !result.available) setIsland("warn", t("update.checkFailed"));
      else if (!el.app.hidden && !S.busy) setIsland("warn", result.available ? t("update.failed") : t("status.updateFailed"));
    } else if (manual && !result.available) setIsland("ok", t("update.upToDate", { v: S.launcherVersion }));
  } catch (error) {
    if (manual) setIsland("error", errText(error));
  }
  S.updating = false;
  renderPlay();
  if (!manual && !el.app.hidden && S.view && !S.busy && !S.running && !result?.error) idleIsland();
}
/* ═══ кнопка «Синхронізувати» у верхній панелі ═══ */

/** Перелік через кому з «та / and» перед останнім пунктом. */
function joinList(items) {
  if (items.length <= 1) return items.join("");
  return items.slice(0, -1).join(", ") + t("sync.and") + items[items.length - 1];
}
function renderSyncButton() {
  el.topSync.classList.toggle("is-spinning", S.syncing);
  el.topSync.disabled = S.syncing;
  el.topSync.setAttribute("aria-busy", String(S.syncing));
}
/** Застосовує свіжий ProjectView із синхронізації, не ламаючи збірку, яку зараз встановлюють чи запускають. */
function applySyncedView(view, sync) {
  if (S.busy && S.view) {
    const live = S.view.instances.find((i) => i.id === S.activeId);
    const index = view.instances.findIndex((i) => i.id === S.activeId);
    if (live && index >= 0) view.instances[index] = live;
    // Збірку прибрали з проєкту, поки вона зайнята: бекенд відклав її видалення — картка лишається до наступної синхронізації.
    else if (live && !live.custom && (sync?.deferred || []).includes(live.name)) view.instances.push(live);
  }
  const keep = view.instances.some((i) => i.id === S.activeId);
  S.view = view;
  S.viewError = null;
  if (!keep) S.activeId = view.active_instance;
  if (S.binding && view.name) S.binding.name = view.name;
  prefetchAssets();
  renderTop();
  renderList();
  renderHero();
  if (S.tab === "project") renderProject();
}
/**
 * Комплексна перевірка без кешу: нова версія лаунчера (сповіщення «Пізніше / Changelog / Завантажити»),
 * нові збірки проєкту та нові версії manifest.json встановлених збірок (кнопка «ОНОВИТИ»).
 */
export async function onSync() {
  if (S.syncing) return;
  S.syncing = true;
  renderSyncButton();
  if (!S.busy) setIsland("busy", t("sync.running"));
  // Поки йшла синхронізація, гравець міг підключити інший проєкт чи вийти з нього.
  const bindingKey = S.binding?.index_url || "";
  const seq = loadSeq;
  try {
    const result = await invoke("sync_all");
    const launcher = result.launcher;
    if (launcher) S.update = launcher;
    if (result.project && bindingKey === (S.binding?.index_url || "") && seq === loadSeq) applySyncedView(result.project, result.removed);

    const found = [];
    if (launcher?.available && launcher.release) {
      found.push(t("sync.launcher", { v: launcher.release.version }));
      S.updateDismissed = false;
      if (launcher.required) showRequiredUpdate(launcher);
      else showUpdateToast(launcher);
    }
    const fresh = result.new_instances || [];
    const updates = result.updates || [];
    if (fresh.length) found.push(plural(fresh.length, "plural.newPacks"));
    if (updates.length) found.push(plural(updates.length, "plural.packUpdates"));

    const notes = [];
    if (fresh.length) notes.push(t("sync.newList", { names: fresh.join(", ") }));
    if (updates.length) notes.push(t("sync.updList", { names: updates.join(", ") }));
    // Два незалежні контури: збій перевірки оновлень лаунчера (ліміт api.github.com тощо) —
    // лише примітка; він ніколи не робить збірки «недоступними» і не ховає «ОНОВИТИ».
    if (launcher?.error) notes.push(t(/\b(403|429)\b|rate limit/i.test(launcher.error) ? "sync.launcherLimited" : "sync.launcherFailed"));
    if (result.project_error) notes.push(t("sync.projectFailed", { error: result.project_error }));
    else if (result.project?.offline) notes.push(t("sync.offline"));
    if (result.manifest_errors) notes.push(t("sync.manifestFailed", { n: result.manifest_errors }));

    // Збірки, які адміністратор прибрав із проєкту (бекенд видаляє їх лише за свіжим повним списком).
    // Це не попередження: картки вже зникли зі списку разом із applySyncedView.
    const pruned = result.removed || {};
    const removed = pruned.removed || [];
    const info = [];
    const removedText = removed.length
      ? t("sync.removed", { list: plural(removed.length, "plural.removedPacks"), names: removed.join(", ") })
      : "";
    if (removed.length && found.length) info.push(removedText);
    if (pruned.backed_up?.length) info.push(t("sync.savesBackedUp", { names: pruned.backed_up.join(", ") }));
    if (pruned.deferred?.length) info.push(t("sync.removalDeferred", { names: pruned.deferred.join(", ") }));

    const contentFailed = Boolean(result.project_error || result.project?.offline);
    const summary = found.length
      ? t("sync.found", { list: joinList(found) })
      : removed.length
        ? removedText
        : contentFailed
          ? t("sync.failed")
          : t("sync.upToDate");
    const lines = [...info, ...notes];
    const tone = found.length || (removed.length && !notes.length) ? "accent" : notes.length ? "warn" : "";
    toast({
      id: "sync",
      icon: found.length ? "sparkle" : notes.length ? "alert" : "check",
      tone,
      title: t("sync.title"),
      text: summary,
      html: lines.length ? `<p class="toast-text">${lines.map(esc).join("<br>")}</p>` : "",
      timeout: found.length || removed.length ? 9000 : 6000
    });
    if (!S.busy) setIsland(found.length || removed.length ? "ok" : notes.length ? "warn" : "ok", summary);
  } catch (error) {
    if (!S.busy) setIsland("error", errHuman(error));
    toast({ id: "sync", icon: "alert", tone: "warn", title: t("sync.title"), text: errHuman(error), timeout: 9000 });
  } finally {
    S.syncing = false;
    renderSyncButton();
  }
}
function updateVersionLine(check) {
  const release = check.release;
  const date = release.date ? changelogDate(release.date) : "";
  return `<p class="toast-ver"><span class="mono">v${esc(check.current)}</span><span class="toast-arrow" aria-hidden="true">→</span><span class="mono toast-new">v${esc(release.version)}</span>${
    date ? `<span class="toast-date">${esc(t("update.released", { date }))}</span>` : ""
  }</p>`;
}
export function showUpdateToast(check, { silent = false } = {}) {
  const existing = $("toast-update");
  if (existing && isShown(existing) && existing.dataset.version === check.release.version) return existing;
  const node = toast({
    id: "update",
    icon: "sparkle",
    tone: "accent",
    title: t("update.title"),
    silent,
    html:
      updateVersionLine(check) +
      `<div class="toast-progress" hidden><div class="progress-track"><div class="progress-fill"></div></div><small class="toast-progress-text"></small></div><p class="toast-err" hidden></p>`,
    actions: [
      { id: "later", label: t("update.later"), kind: "plain", onClick: () => void (S.updateDismissed = true) },
      { id: "changelog", label: t("update.changelog"), kind: "ghost", onClick: () => (openUpdateChangelog(check), false) },
      { id: "download", label: t("update.download"), kind: "primary", onClick: () => (startUpdateInstall(), false) }
    ]
  });
  node.classList.add("toast-update");
  node.dataset.version = check.release.version;
  node.querySelector(".toast-x").addEventListener("click", () => (S.updateDismissed = true));
  return node;
}
/** Повний форматований опис релізу з кнопками «Закрити» та «Завантажити оновлення». */
function openUpdateChangelog(check) {
  const release = check.release;
  const date = release.date ? changelogDate(release.date) : "";
  const meta = [`v${check.current} → v${release.version}`, date ? t("update.released", { date }) : "", release.name && release.name !== release.tag ? release.name : ""]
    .filter(Boolean)
    .join(" · ");
  openModal({
    icon: "sparkle",
    title: t("update.modalTitle", { v: release.version }),
    html: `<p class="cl-meta">${esc(meta)}</p><div class="md md-release selectable">${release.notes ? renderMarkdown(release.notes) : `<p>${esc(t("update.noNotes"))}</p>`}</div>`,
    xl: true,
    buttons: [
      { id: "close", label: t("common.close"), kind: "ghost" },
      { id: "download", label: t("update.downloadFull"), kind: "primary", onClick: () => void setTimeout(startUpdateInstall, 0) }
    ]
  });
}
function ensureUpdateToast() {
  const existing = $("toast-update");
  if (existing && isShown(existing)) return existing;
  if (S.update?.release) return showUpdateToast(S.update);
  const node = toast({
    id: "update",
    icon: "sparkle",
    tone: "accent",
    title: t("update.downloading"),
    html: `<div class="toast-progress" hidden><div class="progress-track"><div class="progress-fill"></div></div><small class="toast-progress-text"></small></div><p class="toast-err" hidden></p>`
  });
  node.classList.add("toast-update");
  return node;
}
function setUpdateToastState(node, downloading, error = "") {
  node.classList.toggle("busy", downloading);
  const actions = node.querySelector(".toast-actions");
  if (actions) actions.hidden = downloading;
  node.querySelector(".toast-progress").hidden = !downloading;
  const err = node.querySelector(".toast-err");
  err.hidden = !error;
  err.textContent = error;
  if (downloading) {
    node.querySelector(".progress-track").classList.add("indeterminate");
    node.querySelector(".toast-progress-text").textContent = t("update.downloading");
  }
}
/* ═══ обов'язкове оновлення (`required`): незнімне вікно + блокування гарячих клавіш ═══ */

/** Комбінації, якими можна обійти вікно чи перезавантажити / закрити WebView2. Перевіряємо
 *  `code` (фізична клавіша), а не `key`: в українській розкладці Ctrl+R дає «к». */
function isBypassKey(event) {
  const ctrl = event.ctrlKey || event.metaKey;
  const code = event.code;
  const key = event.key;
  if (key === "Escape" || key === "F5" || key === "F12") return true;
  if (key === "BrowserBack" || key === "BrowserForward" || key === "BrowserRefresh") return true;
  if (ctrl && (code === "KeyR" || code === "KeyW" || code === "KeyU")) return true;
  if (ctrl && key === "F4") return true;
  if (ctrl && event.shiftKey && (code === "KeyI" || code === "KeyJ")) return true;
  if (event.altKey && (key === "ArrowLeft" || key === "ArrowRight")) return true;
  return false;
}
function onLockedKey(event) {
  if (!S.requiredUpdateLocked) return;
  if (isBypassKey(event)) {
    event.preventDefault();
    event.stopImmediatePropagation();
    return;
  }
  // Tab не виходить за межі вікна (решта інтерфейсу inert, але фокус міг бути на <body>).
  if (event.key === "Tab") {
    const focusable = [...el.reqUpdate.querySelectorAll("button:not([disabled]), [tabindex]:not([tabindex='-1']), a[href]")];
    if (!focusable.length) {
      event.preventDefault();
      return;
    }
    const index = focusable.indexOf(document.activeElement);
    const next = event.shiftKey ? (index <= 0 ? focusable.length - 1 : index - 1) : index === focusable.length - 1 ? 0 : index + 1;
    event.preventDefault();
    focusable[next].focus();
  }
}
// Один слухач на весь час роботи (фаза захоплення — раніше за будь-які інші обробники).
window.addEventListener("keydown", onLockedKey, { capture: true });

/** Елементи, які ми зробили inert (щоб повернути лише їх). */
let lockedSiblings = [];
function lockBackground(on) {
  if (on) {
    lockedSiblings = [...document.body.children].filter((node) => node !== el.reqUpdate && node.tagName !== "SCRIPT" && !node.inert);
    for (const node of lockedSiblings) node.inert = true;
  } else {
    for (const node of lockedSiblings) node.inert = false;
    lockedSiblings = [];
  }
}
function setRequiredState({ busy = false, error = "", status = "" } = {}) {
  el.reqGo.disabled = busy;
  el.reqGo.classList.toggle("loading", busy);
  el.reqGoText.textContent = t(error ? "update.reqRetry" : "update.reqContinue");
  el.reqProgress.hidden = !busy;
  el.reqErr.hidden = !error;
  el.reqErr.textContent = error;
  if (busy) {
    el.reqTrack.classList.add("indeterminate");
    el.reqFill.style.transform = "";
    el.reqStatus.textContent = status || t("update.downloading");
  }
}
/** Відкриває незнімне вікно обов'язкового оновлення (незалежно від автооновлення). */
function showRequiredUpdate(check) {
  const release = check?.release;
  if (!release) return;
  const same = S.requiredUpdateLocked && S.requiredRelease === release.version;
  S.requiredUpdateLocked = true;
  S.requiredRelease = release.version;
  S.updateDismissed = false;
  el.reqVer.innerHTML = updateVersionLine(check).replace(/^<p class="toast-ver">|<\/p>$/g, "");
  el.reqNotes.innerHTML = release.notes ? renderMarkdown(release.notes) : `<p>${esc(t("update.noNotes"))}</p>`;
  if (same) return;
  dismissToast($("toast-update"));
  closeModal(null);
  if (S.busy !== "update") setRequiredState();
  reveal(el.reqUpdate);
  lockBackground(true);
  requestAnimationFrame(() => el.reqGo.focus());
}
function unlockRequiredUpdate() {
  S.requiredUpdateLocked = false;
  S.requiredRelease = null;
  lockBackground(false);
  conceal(el.reqUpdate);
}
/** «Продовжити»: завантаження й встановлення в тому ж вікні; при збої — «Спробувати ще раз». */
async function onRequiredContinue() {
  if (!S.requiredUpdateLocked || S.busy === "update") return;
  if (S.running) {
    setRequiredState({ error: t("update.reqGameRunning") });
    return;
  }
  if (S.busy) {
    setRequiredState({ error: t("update.reqBusy") });
    return;
  }
  S.busy = "update";
  renderPlay();
  setRequiredState({ busy: true });
  try {
    const result = await invoke("install_launcher_update");
    if (result.restarting) {
      el.reqStatus.textContent = t("update.restarting");
      showRestarting();
      return;
    }
    // Версія вже актуальна (встановили іншим шляхом) — блокувати більше нічого.
    unlockRequiredUpdate();
    setIsland("ok", t("update.upToDate", { v: S.launcherVersion }));
  } catch (error) {
    setRequiredState({ error: errHuman(error) });
    el.reqGo.focus();
  } finally {
    if (S.busy === "update") {
      S.busy = null;
      renderPlay();
    }
  }
}
el.reqGo.addEventListener("click", onRequiredContinue);

export function onUpdateProgress(payload) {
  if (S.requiredUpdateLocked) {
    const percent = Math.max(0, Math.min(100, Number(payload.percent) || 0));
    el.reqTrack.classList.remove("indeterminate");
    el.reqFill.style.transform = `scaleX(${percent / 100})`;
    const amount = payload.total > 1 ? ` · ${megabytes(payload.current)} / ${megabytes(payload.total)} ${t("unit.mb")}` : "";
    el.reqStatus.textContent = `${t("update.downloading")} ${Math.floor(percent)}%${amount}`;
    return;
  }
  // Автооновлення почало качати нову версію: гру тепер не запускаємо — лаунчер перезапуститься.
  if (!S.busy && !S.updating) {
    S.updating = true;
    renderPlay();
  }
  const node = ensureUpdateToast();
  if (!node.classList.contains("busy")) setUpdateToastState(node, true);
  const percent = Math.max(0, Math.min(100, Number(payload.percent) || 0));
  const track = node.querySelector(".progress-track");
  track.classList.remove("indeterminate");
  node.querySelector(".progress-fill").style.transform = `scaleX(${percent / 100})`;
  const amount = payload.total > 1 ? ` · ${megabytes(payload.current)} / ${megabytes(payload.total)} ${t("unit.mb")}` : "";
  node.querySelector(".toast-progress-text").textContent = `${t("update.downloading")} ${Math.floor(percent)}%${amount}`;
}
export async function startUpdateInstall() {
  if (S.busy === "update") return;
  if (S.running) {
    setIsland("warn", t("update.gameRunning"));
    return;
  }
  if (S.busy) {
    setIsland("warn", t("play.wait"));
    return;
  }
  S.busy = "update";
  renderPlay();
  const node = ensureUpdateToast();
  setUpdateToastState(node, true);
  try {
    const result = await invoke("install_launcher_update");
    if (result.restarting) {
      showRestarting();
      return;
    }
    dismissToast(node);
    setIsland("ok", t("update.upToDate", { v: S.launcherVersion }));
  } catch (error) {
    setUpdateToastState(node, false, errHuman(error));
    setIsland("error", t("update.failed"));
  } finally {
    if (S.busy === "update") {
      S.busy = null;
      renderPlay();
    }
  }
}
