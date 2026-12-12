import { invoke } from "./api.js";
import { el } from "./dom.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { renderList } from "./instances.js";
import { setIsland } from "./island.js";
import { liftIn, motion } from "./progress.js";
import { renderNickNote } from "./quick.js";
import { updateCalm } from "./render.js";
import { renderDisk } from "./settings.js";
import { S, activeProfile, current, reduceMotion } from "./state.js";
import { errHuman } from "./ui.js";
import { esc, formatRam, formatSize } from "./util.js";

const PLAY_ICONS = {
  play: '<svg viewBox="0 0 24 24"><path class="fill" d="M7 4.6v14.8L19 12z"/></svg>',
  install: '<svg viewBox="0 0 24 24"><path d="M12 4v11M7 10l5 5 5-5M5 20h14"/></svg>',
  update: '<svg viewBox="0 0 24 24"><path d="M20 11a8 8 0 0 0-14.9-3M4 4v4h4M4 13a8 8 0 0 0 14.9 3M20 20v-4h-4"/></svg>',
  running: '<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"/><path d="m8 12 3 3 5-6"/></svg>',
  busy: '<span class="btn-spin"></span>'
};
/** Підпис кнопки під час встановлення — що саме зараз відбувається. */
function busyLabel() {
  const run = S.run;
  if (!["play", "repair", "debug"].includes(S.busy)) return t("play.wait");
  const p = Math.round(S.percent);
  const measuring = run?.measured && run.percent < 100;
  switch (run?.step) {
    case "files":
      if (run.stage === "download" && measuring) return t("play.downloadMods", { p });
      if (run.stage === "verify" && run.counts?.total) return t("play.verifyN", { n: run.counts.current, total: run.counts.total });
      return S.busy === "repair" ? t("play.repairing") : t("play.checking");
    case "debug":
      if (run.stage === "debug-download" && measuring) return t("play.debugDownload", { p });
      if (run.stage === "debug" && run.counts?.total && measuring) return t("play.verifyN", { n: run.counts.current, total: run.counts.total });
      return t("play.debugging");
    case "minecraft":
      return measuring ? t("play.gameFiles", { p }) : t("play.prepMinecraft");
    case "java":
      return t("play.prepJava") + (measuring ? " — " + p + "%" : "");
    case "loader":
      return t("play.prepLoader");
    case "libraries":
    case "assets":
      return measuring ? t("play.gameFiles", { p }) : t("play.preparing");
    case "launch":
      return t("play.launching");
    default:
      if (S.busy === "debug") return t("play.debugging");
      return S.busy === "repair" ? t("play.repairing") : t("play.checking");
  }
}
let playFrame = 0;
export function schedulePlay() {
  if (!playFrame) {
    playFrame = requestAnimationFrame(() => {
      playFrame = 0;
      renderPlay();
    });
  }
}
/* Розділена кнопка під час гри:
 *   стан 1 — одна кнопка «Встановити / Оновити / Грати»;
 *   стан 2 — [Гра запущена | бар'єр «Закрити гру»];
 *   стан 3 — [Закрити гру? ✓ ✕ | бар'єр]: ✓ викликає stop_instance, ✕ повертає у стан 2.
 * Якщо гра закрилася сама (подія game-state: exited), кнопка повертається у стан 1. */
const STOP_YES_ICON = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m5 12.5 4.5 4.5L19 7.5"/></svg>';
let splitTimer = 0;
/** Сусідні кнопки рядка дій не стрибають, коли головна кнопка змінює ширину (FLIP, лише transform). */
function flipActions(change) {
  const nodes = [...el.playWrap.parentElement.children].filter((node) => node !== el.playWrap && !node.hidden);
  const before = nodes.map((node) => node.getBoundingClientRect());
  change();
  nodes.forEach((node, index) => {
    const rect = node.getBoundingClientRect();
    const dx = before[index].left - rect.left;
    const dy = before[index].top - rect.top;
    if (Math.abs(dx) < 1 && Math.abs(dy) < 1) return;
    motion(node, [{ transform: `translate3d(${dx}px, ${dy}px, 0)` }, { transform: "none" }], 420);
  });
}
export function renderPlay() {
  const wrap = el.playWrap;
  const split = Boolean(S.running);
  const shown = wrap.classList.contains("split") && !wrap.classList.contains("closing");
  // Поява / зникнення бар'єра змінює ширину рядка дій — сусідів зсуваємо плавно.
  if (split !== shown) flipActions(renderPlayNow);
  else renderPlayNow();
}
function renderPlayNow() {
  renderPlayButton();
  renderSplit();
  renderNickNote();
}
function renderSplit() {
  const wrap = el.playWrap;
  const split = Boolean(S.running);
  if (!split) {
    S.stopConfirm = false;
    S.stopping = false;
  }
  const confirm = split && S.stopConfirm;
  wrap.classList.toggle("confirm", confirm);
  el.playConfirm.inert = !confirm;
  el.stopBtn.inert = !split;
  el.stopBtn.setAttribute("aria-label", t("play.stop"));
  el.stopBtn.setAttribute("aria-expanded", String(confirm));
  el.stopYes.setAttribute("aria-label", t("play.stopYes"));
  el.stopNo.setAttribute("aria-label", t("play.stopNo"));
  el.stopYes.disabled = S.stopping;
  el.stopNo.disabled = S.stopping;
  el.stopBtn.disabled = S.stopping;
  const yesMode = S.stopping ? "busy" : "idle";
  if (el.stopYes.dataset.mode !== yesMode) {
    el.stopYes.dataset.mode = yesMode;
    el.stopYes.innerHTML = S.stopping ? '<span class="btn-spin" aria-hidden="true"></span>' : STOP_YES_ICON;
  }
  el.stopYes.setAttribute("aria-busy", String(S.stopping));

  const shown = wrap.classList.contains("split") && !wrap.classList.contains("closing");
  if (split === shown) return;
  clearTimeout(splitTimer);
  if (split) {
    wrap.classList.remove("closing");
    wrap.classList.add("split");
  } else {
    // Спершу бар'єр тане на місці, потім контейнер повертає звичайну ширину.
    wrap.classList.add("closing");
    splitTimer = setTimeout(() => {
      if (!wrap.classList.contains("closing")) return;
      flipActions(() => wrap.classList.remove("split", "closing"));
    }, reduceMotion.matches ? 0 : 170);
  }
}
/** Бар'єр: відкрити / сховати підтвердження «Закрити гру?». */
export function onStopToggle() {
  if (!S.running || S.stopping) return;
  S.stopConfirm = !S.stopConfirm;
  renderPlay();
  if (S.stopConfirm) el.stopNo.focus({ preventScroll: true });
  else if (el.playConfirm.contains(document.activeElement)) el.stopBtn.focus({ preventScroll: true });
}
export function onStopCancel() {
  if (!S.stopConfirm || S.stopping) return;
  const refocus = el.playConfirm.contains(document.activeElement);
  S.stopConfirm = false;
  renderPlay();
  if (refocus) el.stopBtn.focus({ preventScroll: true });
}
/** ✓ — примусово закрити запущену гру (stop_instance завершує дерево процесів). */
export async function onStopConfirm() {
  const id = S.running;
  if (!id || !S.stopConfirm || S.stopping) return;
  S.stopping = true;
  renderPlay();
  try {
    await invoke("stop_instance", { instanceId: id });
    // Бекенд уже звільнив стан гри; подія game-state: exited може прийти трохи пізніше.
    if (S.running === id) {
      S.running = null;
      updateCalm();
      renderList();
      if (S.tab === "settings") renderDisk();
    }
    S.stopConfirm = false;
  } catch (error) {
    // Гра не закрилася — залишаємось у стані 2, щоб можна було спробувати ще раз.
    S.stopConfirm = false;
    setIsland("error", errHuman(error));
  } finally {
    S.stopping = false;
    renderPlay();
  }
}
/**
 * Є нова версія збірки проєкту (встановлена ≠ віддалена) і дзеркала файлів збірок доступні →
 * головна кнопка завжди «ОНОВИТИ». Помилка перевірки оновлень самого лаунчера (ліміт
 * api.github.com тощо) — окремий контур і сюди не впливає: `S.view.offline` бекенд ставить
 * лише тоді, коли не відповіло жодне дзеркало збірок.
 */
export function hasPackUpdate(inst) {
  if (!inst || inst.custom || !inst.installed || S.view?.offline) return false;
  return Boolean(inst.update_available || (inst.remote_version && inst.remote_version !== inst.local_version));
}
function renderPlayButton() {
  const inst = current();
  const play = el.play;
  let label = t("play.play");
  let sub = "";
  let disabled = false;
  let mode = "play";

  if (S.viewError) {
    label = t("common.retry");
    mode = "update";
  } else if (!inst) {
    label = S.view ? t("play.choose") : t("play.wait");
    disabled = true;
    mode = "";
  } else if (S.running) {
    label = S.running === inst.id ? t("play.running") : t("play.otherRunning");
    sub = t("play.subRunning");
    disabled = true;
    mode = "running";
  } else if (S.busy) {
    disabled = true;
    mode = "busy";
    label = busyLabel();
    sub = ["play", "repair", "debug"].includes(S.busy) ? t("play.subWait") : "";
  } else if (S.updating) {
    label = t("play.wait");
    disabled = true;
    mode = "busy";
  } else if (!inst.custom && S.net === false) {
    // Офлайн-режим: збірки проєкту мають бути завжди актуальними — лише з інтернетом.
    label = t("play.needNet");
    sub = t("play.subOfflineProject");
    disabled = true;
    mode = "";
  } else if (!activeProfile()) {
    label = t("play.addNick");
    mode = "";
  } else if (!inst.installed) {
    label = t("play.install");
    mode = "install";
    const size = formatSize(inst.size_bytes);
    sub = S.view?.offline && !inst.custom ? t("play.subNeedNet") : size ? t("play.subInstall", { size: "~" + size }) : "";
  } else if (hasPackUpdate(inst)) {
    label = t("play.update");
    mode = "update";
    sub = t("play.subUpdate", { v: inst.remote_version });
  } else if (S.view?.offline && !inst.custom) {
    sub = t("play.subOffline");
  }

  play.disabled = disabled;
  for (const name of ["install", "update", "busy", "running"]) play.classList.toggle(name, mode === name);
  const icon = PLAY_ICONS[mode] || "";
  if (el.playIco.dataset.mode !== mode) {
    const first = el.playIco.dataset.mode === undefined;
    el.playIco.dataset.mode = mode;
    el.playIco.innerHTML = icon;
    // Іконка стану з'являється з легким «пружинним» масштабом (лише transform/opacity).
    if (!first) {
      motion(
        el.playIco,
        [
          { opacity: 0, transform: "scale(0.6) rotate(-20deg)" },
          { opacity: 1, transform: "none" }
        ],
        360
      );
    }
  }
  const shape = label.replace(/[d.,]+/g, "#");
  if (el.playLabel.dataset.shape !== shape) {
    if (el.playLabel.dataset.shape !== undefined) liftIn(el.playLabel.parentElement);
    el.playLabel.dataset.shape = shape;
  }
  el.playLabel.textContent = label;
  el.playSub.textContent = sub;
  play.setAttribute("aria-busy", mode === "busy");

  const locked = !inst || Boolean(S.busy) || Boolean(S.running);
  el.repairBtn.disabled = locked || !inst?.installed;
  el.folderBtn.disabled = !inst?.installed;
  // «З другом»: не під час встановлення / гри цієї збірки; невстановлена — підказка в title.
  el.coopBtn.disabled = Boolean(S.busy) || Boolean(S.updating) || S.running === inst?.id;
  const coopTitle = inst && !inst.installed ? "coop.btnTitleInstall" : "coop.btnTitle";
  if (el.coopBtn.dataset.i18nTitle !== coopTitle) {
    el.coopBtn.dataset.i18nTitle = coopTitle;
    el.coopBtn.title = t(coopTitle);
  }
  // Власна збірка, яку ще не завантажено, — «Забути» замість «Видалити».
  const forgettable = Boolean(inst?.custom && !inst.installed);
  el.deleteBtn.disabled = (!inst?.installed && !forgettable) || Boolean(S.busy) || S.running === inst?.id;
  const deleteKey = forgettable ? "home.forget" : "home.delete";
  if (el.deleteText.dataset.i18n !== deleteKey) {
    el.deleteText.dataset.i18n = deleteKey;
    el.deleteText.textContent = t(deleteKey);
  }
  el.deleteBtn.dataset.i18nTitle = forgettable ? "home.forgetTitle" : "home.deleteTitle";
  el.deleteBtn.title = t(el.deleteBtn.dataset.i18nTitle);
  el.importBtn.hidden = !inst || inst.custom;
  // Імпорт збірки проєкту з архіву — теж лише онлайн (вона має бути актуальною).
  el.importBtn.disabled = !inst || Boolean(S.busy) || Boolean(S.updating) || S.running === inst?.id || S.net === false;
}
export function renderRamNote() {
  const inst = current();
  const rec = Math.min(inst?.recommended_ram_mb || 0, S.maxRam);
  const cur = S.settings?.ram_mb || 0;
  const show = Boolean(inst && rec && cur && cur < rec && !S.busy);
  el.ramNote.hidden = !show;
  if (show) {
    el.ramNote.innerHTML = ICONS.memory + "<span>" + esc(t("home.ramLow", { cur: formatRam(cur), rec: formatRam(rec) })) + '</span><button type="button" data-goto="settings">' + esc(t("home.ramFix")) + "</button>";
  }
}
