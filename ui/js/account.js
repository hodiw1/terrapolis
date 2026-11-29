import { invoke } from "./api.js";
import { el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { closeMenu, renderList } from "./instances.js";
import { clearIslandHistory, setIsland } from "./island.js";
import { showOnboarding } from "./onboarding.js";
import { renderPlay } from "./play.js";
import { applyProfiles } from "./profiles.js";
import { switchTab } from "./render.js";
import { drawHead, loadSkin } from "./skins.js";
import { renderFriendsBadge } from "./social.js";
import { S, activeProfile } from "./state.js";
import { toast } from "./toast.js";
import { hideTip } from "./tooltip.js";
import { confirmDialog, errHuman, leave, showError } from "./ui.js";
import { esc } from "./util.js";

/* ═══════════════════════════ АКАУНТ ═══════════════════════════ */

/** Стан хмари для акаунта: online | offline | pending (не синхронізовано) | conflict. */
function cloudState() {
  if (!S.account?.username) return "pending";
  if (S.account.conflict) return "conflict";
  if (!S.account.synced) return "pending";
  return S.cloudOnline === false ? "offline" : "online";
}
/** Крапка + підпис стану хмари (картка акаунта, поповер). */
function paintCloud(node) {
  if (!node) return;
  const state = cloudState();
  const invisible = state === "online" && Boolean(S.account?.invisible);
  const dot = node.querySelector(".cloud-dot");
  const text = node.querySelector("span");
  if (dot) dot.dataset.state = invisible ? "invisible" : state;
  if (text) {
    text.textContent = invisible
      ? t("inv.state")
      : state === "online"
        ? t("account.synced")
        : state === "offline"
          ? t("cloud.offline")
          : state === "conflict"
            ? t("account.conflict")
            : t("account.pending");
  }
}
export function renderAccountCard() {
  el.acUser.textContent = "@" + (S.account?.username || "—");
  paintCloud(el.acState);
  el.logoutBtn.disabled = Boolean(S.running);
  el.acInvisible.checked = Boolean(S.account?.invisible);
  el.acInvisible.disabled = !S.account?.username || S.invisibleBusy;
  loadRecoveryCode();
}
/* мережа лаунчера: «Онлайн / Офлайн» у верхній панелі */

export function renderNet() {
  const state = S.net === true ? "online" : S.net === false ? "offline" : "unknown";
  el.netChip.dataset.state = state;
  el.netText.dataset.i18n = state === "online" ? "net.online" : state === "offline" ? "net.offline" : "net.checking";
  el.netText.textContent = t(el.netText.dataset.i18n);
  el.netChip.dataset.i18nTitle = state === "offline" ? "net.tipOffline" : "net.tipOnline";
  el.netChip.title = t(el.netChip.dataset.i18nTitle);
}
/** Новий стан мережі: індикатор, кнопка «Грати» (збірки проєкту — лише онлайн) і коротке повідомлення. */
export function applyNet(online) {
  const previous = S.net;
  S.net = online === null || online === undefined ? null : Boolean(online);
  renderNet();
  if (previous === S.net) return;
  renderPlay();
  if (previous === null || S.net === null || S.busy || S.updating) return;
  setIsland(S.net ? "ok" : "warn", t(S.net ? "net.backOnline" : "net.wentOffline"));
}
export async function refreshNet(refresh = false) {
  try {
    applyNet((await invoke("network_status", { refresh })).online);
  } catch {
    /* стан прийде подією network-status */
  }
}
/* режим невидимки: друзі бачать гравця офлайн */

function renderInvisible() {
  const on = Boolean(S.account?.invisible);
  const button = el.accountPop.querySelector('[data-act="invisible"]');
  button.classList.toggle("is-on", on);
  button.setAttribute("aria-checked", String(on));
  button.disabled = !S.account?.username || Boolean(S.invisibleBusy);
  el.acInvisible.checked = on;
  el.acInvisible.disabled = !S.account?.username || Boolean(S.invisibleBusy);
  paintCloud(el.acState);
  paintCloud(el.apState);
  renderPresenceDot();
  renderCloudChip();
}
export async function setInvisible(enabled) {
  if (S.invisibleBusy || !S.account?.username) return;
  const previous = Boolean(S.account.invisible);
  S.invisibleBusy = true;
  S.account = { ...S.account, invisible: enabled };
  renderInvisible();
  try {
    S.account = await invoke("set_invisible", { enabled });
    setIsland("ok", t(enabled ? "inv.on" : "inv.off"));
  } catch (error) {
    S.account = { ...S.account, invisible: previous };
    setIsland("error", errHuman(error));
  } finally {
    S.invisibleBusy = false;
    renderInvisible();
  }
}
/* код відновлення акаунта (вкладка «Акаунт»): замаскований, «Показати» / «Скопіювати» */

export const RC = { code: "", shown: false, seq: 0 };
/** Забути показаний код (вихід, вхід, ротація): запізніла відповідь старого запиту теж відкидається. */
export function resetRecoveryCode() {
  RC.seq++;
  RC.code = "";
  RC.shown = false;
  paintRecoveryCode();
}

export function paintRecoveryCode() {
  const has = Boolean(RC.code);
  const masked = has ? RC.code.replace(/^(TP1-[^-]+-).*$/i, "$1") + "•".repeat(24) : "";
  el.acCode.value = has ? (RC.shown ? RC.code : masked) : "";
  el.acCode.placeholder = has ? "" : t("account.recoveryNone");
  el.acCode.classList.toggle("is-masked", !RC.shown);
  el.acCodeShow.dataset.i18n = RC.shown ? "account.recoveryHide" : "account.recoveryShow";
  el.acCodeShow.textContent = t(el.acCodeShow.dataset.i18n);
  el.acCodeShow.disabled = !has;
  el.acCodeCopy.disabled = !has;
  // Новий код — лише для акаунта, підтвердженого хмарою (ротація йде через Supabase).
  el.acCodeNew.disabled = !has || !S.account?.synced || RC.rotating;
}
async function loadRecoveryCode() {
  const my = ++RC.seq;
  let code = "";
  try {
    code = (await invoke("account_recovery_code")) || "";
  } catch {
    code = "";
  }
  if (my !== RC.seq) return;
  if (code !== RC.code) RC.shown = false;
  RC.code = code;
  paintRecoveryCode();
}
export function renderPresenceDot() {
  // Невидимка: для друзів — офлайн, тож і власна крапка присутності «порожня».
  const invisible = Boolean(S.account?.invisible) && cloudState() === "online";
  const state = invisible ? "invisible" : S.running ? "playing" : cloudState() === "online" ? "online" : "off";
  el.topPresence.dataset.state = state;
}
export function renderCloudChip() {
  const state = cloudState();
  const invisible = state === "online" && Boolean(S.account?.invisible);
  el.cloudChip.querySelector(".cloud-dot").dataset.state = invisible ? "invisible" : state;
  el.cloudChip.querySelector("span").textContent = invisible
    ? t("inv.state")
    : state === "online"
      ? t("cloud.online")
      : state === "offline"
        ? t("cloud.offline")
        : t("cloud.pending");
}
/* поповер міні-картки профілю */

let popToken = 0;
export function renderAccountPop() {
  el.apUser.textContent = "@" + (S.account?.username || "—");
  paintCloud(el.apState);
  const profile = activeProfile();
  loadSkin(profile).then((img) => drawHead(el.apHead, img, profile?.nickname, 40));
  el.apNicks.innerHTML =
    S.profiles
      .map((p) => {
        const on = p.id === S.activeProfile;
        return `<button type="button" role="menuitemradio" aria-checked="${on}" class="ap-nick${on ? " on" : ""}" data-nick="${esc(p.id)}"><canvas class="head" data-ap-head="${esc(p.id)}" width="24" height="24" aria-hidden="true"></canvas><span>${esc(p.nickname)}</span>${on ? `<i>${ICONS.check}</i>` : ""}</button>`;
      })
      .join("") + `<button type="button" class="ap-nick ap-add" data-act="add-nick">${ICONS.plus}<span>${esc(t("ap.addNick"))}</span></button>`;
  for (const canvas of el.apNicks.querySelectorAll("canvas[data-ap-head]")) {
    const p = S.profiles.find((x) => x.id === canvas.dataset.apHead);
    loadSkin(p).then((img) => drawHead(canvas, img, p?.nickname, 24));
  }
  el.accountPop.querySelector('[data-act="logout"]').disabled = Boolean(S.running);
  renderInvisible();
}
export function openAccountPop() {
  if (!el.accountPop.hidden && !el.accountPop.classList.contains("closing")) {
    closeAccountPop();
    return;
  }
  popToken++;
  closeMenu();
  hideTip();
  Dropdown.closeAll();
  renderAccountPop();
  el.accountPop.classList.remove("closing");
  el.accountPop.hidden = false;
  const rect = el.topProfile.getBoundingClientRect();
  el.accountPop.style.top = rect.bottom + 6 + "px";
  el.accountPop.style.left = Math.max(8, rect.right - el.accountPop.offsetWidth) + "px";
  el.topProfile.setAttribute("aria-expanded", "true");
  el.accountPop.querySelector(".ap-nick.on, button:not(:disabled)")?.focus();
}
export function closeAccountPop() {
  if (el.accountPop.hidden || el.accountPop.classList.contains("closing")) return;
  const my = ++popToken;
  el.topProfile.setAttribute("aria-expanded", "false");
  leave(el.accountPop, "closing", 140, () => {
    if (my !== popToken) return;
    el.accountPop.hidden = true;
    el.accountPop.classList.remove("closing");
  });
}
export async function onAccountPopClick(event) {
  const nick = event.target.closest("[data-nick]");
  if (nick) {
    closeAccountPop();
    if (nick.dataset.nick === S.activeProfile) return;
    try {
      applyProfiles(await invoke("set_active_profile", { profileId: nick.dataset.nick }));
    } catch (error) {
      setIsland("error", errHuman(error));
    }
    return;
  }
  const button = event.target.closest("[data-act]");
  if (!button || button.disabled) return;
  // Перемикач невидимки працює просто в поповері — він не закривається.
  if (button.dataset.act === "invisible") {
    setInvisible(!S.account?.invisible);
    return;
  }
  closeAccountPop();
  const act = button.dataset.act;
  if (act === "account") switchTab("profiles");
  else if (act === "add-nick") {
    switchTab("profiles");
    requestAnimationFrame(() => el.newNick.focus());
  } else if (act === "friends") switchTab("friends");
  else if (act === "logout") onLogout();
}
/** «Вийти з акаунта»: статус offline на сервері, очищення акаунта й повернення до онбордингу. */
let loggingOut = false;
export async function onLogout() {
  if (loggingOut) return;
  if (S.running) {
    setIsland("warn", t("account.closeGame"));
    return;
  }
  if (S.busy || S.updating) {
    setIsland("warn", t("play.wait"));
    return;
  }
  const user = S.account?.username || "";
  const ok = await confirmDialog({
    icon: "logout",
    tone: "warn",
    title: t("account.logoutTitle", { user }),
    html: esc(t("account.logoutText")),
    ok: t("account.logout"),
    danger: true
  });
  if (!ok || loggingOut) return;
  loggingOut = true;
  try {
    await invoke("logout_account");
  } catch (error) {
    showError(error);
    return;
  } finally {
    loggingOut = false;
  }
  S.account = { account_id: "", username: "", synced: false, conflict: false, needs_username: false, suggested: "" };
  // Локальні ігрові ніки та скіни лишаються (вихід очищає лише сесію акаунта) —
  // майстер підставить активний нік, тож повторний вхід не додасть зайвого ніка.
  resetRecoveryCode();
  clearIslandHistory();
  S.social = null;
  S.cloudOnline = null;
  renderFriendsBadge();
  renderList();
  el.obUser.value = "";
  el.obNick.value = "";
  showOnboarding();
  toast({ icon: "logout", title: t("account.loggedOut"), timeout: 4000 });
}
