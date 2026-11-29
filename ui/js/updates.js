import { invoke } from "./api.js";
import { prefetchAssets } from "./assets.js";
import { $, el } from "./dom.js";
import { renderHero } from "./hero.js";
import { plural, t } from "./i18n.js";
import { loadSeq, renderList, renderTop } from "./instances.js";
import { idleIsland, setIsland } from "./island.js";
import { renderMarkdown } from "./markdown.js";
import { renderPlay } from "./play.js";
import { megabytes } from "./progress.js";
import { changelogDate, renderProject } from "./project.js";
import { S } from "./state.js";
import { dismissToast, toast } from "./toast.js";
import { errHuman, openModal } from "./ui.js";
import { errText, esc } from "./util.js";

/* ═══════════════════════════ СТАРТ ═══════════════════════════ */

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
    if (result.available && result.release && (manual || !S.updateDismissed)) showUpdateToast(result);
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
function applySyncedView(view) {
  if (S.busy && S.view) {
    const live = S.view.instances.find((i) => i.id === S.activeId);
    const index = view.instances.findIndex((i) => i.id === S.activeId);
    if (live && index >= 0) view.instances[index] = live;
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
    if (result.project && bindingKey === (S.binding?.index_url || "") && seq === loadSeq) applySyncedView(result.project);

    const found = [];
    if (launcher?.available && launcher.release) {
      found.push(t("sync.launcher", { v: launcher.release.version }));
      S.updateDismissed = false;
      showUpdateToast(launcher);
    }
    const fresh = result.new_instances || [];
    const updates = result.updates || [];
    if (fresh.length) found.push(plural(fresh.length, "plural.newPacks"));
    if (updates.length) found.push(plural(updates.length, "plural.packUpdates"));

    const notes = [];
    if (fresh.length) notes.push(t("sync.newList", { names: fresh.join(", ") }));
    if (updates.length) notes.push(t("sync.updList", { names: updates.join(", ") }));
    if (launcher?.error) notes.push(t("sync.launcherFailed"));
    if (result.project_error) notes.push(t("sync.projectFailed", { error: result.project_error }));
    else if (result.project?.offline) notes.push(t("sync.offline"));
    if (result.manifest_errors) notes.push(t("sync.manifestFailed", { n: result.manifest_errors }));

    const failedAll = launcher?.error && (result.project_error || result.project?.offline);
    const summary = found.length ? t("sync.found", { list: joinList(found) }) : failedAll ? t("sync.failed") : t("sync.upToDate");
    const tone = found.length ? "accent" : notes.length ? "warn" : "";
    toast({
      id: "sync",
      icon: found.length ? "sparkle" : notes.length ? "alert" : "check",
      tone,
      title: t("sync.title"),
      text: summary,
      html: notes.length ? `<p class="toast-text">${notes.map(esc).join("<br>")}</p>` : "",
      timeout: found.length ? 9000 : 6000
    });
    if (!S.busy) setIsland(found.length ? "ok" : notes.length ? "warn" : "ok", summary);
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
  if (existing && !existing.classList.contains("leaving") && existing.dataset.version === check.release.version) return existing;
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
  if (existing && !existing.classList.contains("leaving")) return existing;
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
export function onUpdateProgress(payload) {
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
