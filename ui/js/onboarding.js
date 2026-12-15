import { closeAccountPop, resetRecoveryCode } from "./account.js";
import { invoke } from "./api.js";
import { initial, paintAvatar } from "./assets.js";
import { $, el } from "./dom.js";
import { applyI18n, t } from "./i18n.js";
import { loadProject, renderTop, stopServerPing } from "./instances.js";
import { closeMenu } from "./menu.js";
import { holdIsland, setIsland } from "./island.js";
import { renderNickNote } from "./quick.js";
import { applyProfiles, nickState } from "./profiles.js";
import { motion } from "./motion.js";
import { setLoading } from "./project.js";
import { switchTab } from "./render.js";
import { paintSounds } from "./settings.js";
import { renderHeads } from "./skins.js";
import { startSocial, stopSocial } from "./social.js";
import { NICK_RE, S, USER_RE, activeProfile } from "./state.js";
import { DEFAULT_THEME, applyTheme, isKnownTheme, markTheme, onboardingThemes, renderThemeGrid } from "./theme.js";
import { toast } from "./toast.js";
import { errHuman, openModal } from "./ui.js";
import { esc } from "./util.js";

/* ═══════════════════════════ ПЕРШИЙ ЗАПУСК ═══════════════════════════ */

/** Майстер першого запуску: крок 1 — нік і палітра, крок 2 — проєкт (можна пропустити). */
// recovery — код відновлення, введений через «Маю код відновлення» (порожньо — звичайний вхід).
export const OB = { step: 1, theme: "emerald", busy: false, nickTouched: false, recovery: "" };
/** `TP1-<username>-<64 hex>` → { username, code } (пробіли й переноси рядків ігноруються). */
function parseRecoveryCode(raw) {
  const code = String(raw || "").replace(/\s+/g, "");
  const match = /^TP1-([A-Za-z0-9_]{3,20})-([0-9a-fA-F]{64})$/i.exec(code);
  return match ? { username: match[1], code } : null;
}
/** Кнопка «Маю код відновлення» ↔ «Без коду відновлення» і заблоковане поле @username. */
export function paintRecoveryChoice() {
  const on = Boolean(OB.recovery);
  el.obRecoverText.dataset.i18n = on ? "ob.codeRemove" : "ob.haveCode";
  el.obRecoverText.textContent = t(el.obRecoverText.dataset.i18n);
  el.obRecoverBtn.classList.toggle("on", on);
  el.obUser.readOnly = on;
  if (on) {
    el.obUserHint.classList.remove("error");
    el.obUserHint.textContent = t("ob.codeAdded", { user: parseRecoveryCode(OB.recovery)?.username || "" });
  } else userState(el.obUser, el.obUserHint, "ob.userHint");
}
/** «Маю код відновлення»: вікно для коду → @username підставляється з коду, далі звичайний крок 1. */
export async function onRecoverClick() {
  if (OB.busy) return;
  if (OB.recovery) {
    OB.recovery = "";
    paintRecoveryChoice();
    el.obUser.focus();
    return;
  }
  let picked = null;
  const choice = openModal({
    icon: "key",
    title: t("ob.codeTitle"),
    html: `<p>${esc(t("ob.codeText"))}</p>
      <div class="field rc-field">
        <label for="rcCode">${esc(t("ob.codeLabel"))}</label>
        <textarea id="rcCode" class="rc-code" rows="3" spellcheck="false" autocomplete="off" placeholder="TP1-username-…"></textarea>
        <span class="hint" id="rcHint">${esc(t("ob.codeHint"))}</span>
      </div>`,
    buttons: [
      { id: "cancel", label: t("common.cancel"), kind: "ghost" },
      {
        id: "ok",
        label: t("ob.codeUse"),
        kind: "primary",
        onClick: () => {
          picked = parseRecoveryCode($("rcCode")?.value);
          if (picked) return true;
          $("rcCode")?.classList.add("invalid");
          const hint = $("rcHint");
          if (hint) {
            hint.classList.add("error");
            hint.textContent = t("ob.codeBad");
          }
          $("rcCode")?.focus();
          return false;
        }
      }
    ]
  });
  $("rcCode")?.addEventListener("input", (event) => {
    event.target.classList.remove("invalid");
    const hint = $("rcHint");
    hint.classList.remove("error");
    hint.textContent = t("ob.codeHint");
  });
  requestAnimationFrame(() => $("rcCode")?.focus());
  if ((await choice) !== "ok" || !picked) return;
  OB.recovery = picked.code;
  el.obError1.hidden = true;
  el.obUser.value = picked.username.toLowerCase();
  el.obUser.classList.remove("invalid");
  if (!OB.nickTouched) {
    el.obNick.value = picked.username.slice(0, 16);
    nickState(el.obNick, el.obNickHint, "ob.nickHint");
  }
  paintRecoveryChoice();
  el.obNick.focus();
}
/** Списки проєктів: у майстрі та у вкладці «Проєкт», коли проєкт не підключено. */
function projectPickers() {
  return [el.obProjects, el.projPicker].filter(Boolean);
}
export function markPicked() {
  for (const container of projectPickers()) {
    for (const button of container.querySelectorAll(".pl-item")) {
      const on = button.dataset.code === S.pickedProject;
      button.classList.toggle("on", on);
      button.setAttribute("aria-checked", on);
    }
  }
}
export function renderProjectList() {
  const list = S.projectList;
  for (const container of projectPickers()) {
    if (!list) {
      container.innerHTML = `<div class="pl-state">${esc(t("ob.loadingProjects"))}</div>`;
      continue;
    }
    if (!list.length) {
      container.innerHTML = `<div class="pl-state">${esc(S.projectListError || t("ob.noProjects"))}</div>`;
      continue;
    }
    container.innerHTML = list
      .map((project, index) => `<button type="button" class="pl-item" role="radio" aria-checked="false" data-code="${esc(project.code)}"><span class="avatar" data-pl="${index}"></span><span class="pl-text"><b>${esc(project.title)}</b><span>${esc(project.description)}</span></span></button>`)
      .join("");
    list.forEach((project, index) => paintAvatar(container.querySelector(`[data-pl="${index}"]`), initial(project.title), [project.icon]));
  }
  markPicked();
}
let projectListSeq = 0;
export async function loadProjectList() {
  const my = ++projectListSeq;
  S.projectList = null;
  S.projectListError = "";
  S.pickedProject = "";
  renderProjectList();
  let list = [];
  let error = "";
  try {
    list = await invoke("list_projects");
  } catch (failure) {
    error = errHuman(failure);
  }
  if (my !== projectListSeq) return;
  S.projectList = list;
  S.projectListError = error;
  if (list.length === 1) S.pickedProject = list[0].code;
  renderProjectList();
}
export function onProjectPick(event, input) {
  const button = event.target.closest(".pl-item");
  if (!button) return;
  S.pickedProject = button.dataset.code;
  input.value = "";
  input.classList.remove("invalid");
  markPicked();
}
/** Кроки майстра: 1 — @username, нік і палітра; 2 — проєкт; 3 — вікно оновлення до v0.4.1
 *  (лише @username для гравців, які вже користувалися лаунчером). */
export function setObStep(step, animate = true) {
  const back = step < OB.step && OB.step !== 3;
  OB.step = step;
  el.obStep1.hidden = step !== 1;
  el.obForm.hidden = step !== 2;
  el.obMigrate.hidden = step !== 3;
  el.obSteps.hidden = step === 3;
  el.obSteps.querySelectorAll("li").forEach((li, index) => {
    li.classList.toggle("on", index + 1 === step);
    li.classList.toggle("done", index + 1 < step);
  });
  const shown = step === 1 ? el.obStep1 : step === 2 ? el.obForm : el.obMigrate;
  if (animate) {
    motion(
      shown,
      [
        { opacity: 0, transform: `translate3d(${back ? -18 : 18}px, 0, 0)` },
        { opacity: 1, transform: "none" }
      ],
      360
    );
  }
  if (step === 2) {
    el.obError.hidden = true;
    if (!S.projectList) loadProjectList();
    else renderProjectList();
  } else if (step === 3) requestAnimationFrame(() => el.migUser.select());
  else requestAnimationFrame(() => (el.obUser.value ? el.obNick : el.obUser).focus());
}
function prepareOnboardingScreen() {
  closeMenu();
  closeAccountPop();
  holdIsland();
  stopServerPing();
  el.app.hidden = true;
  el.onboarding.hidden = false;
  stopSocial();
  OB.busy = false;
  applyI18n();
  el.boot.classList.add("gone");
}
export function showOnboarding() {
  prepareOnboardingScreen();
  OB.theme = isKnownTheme(S.settings?.theme) ? S.settings.theme : DEFAULT_THEME;
  OB.nickTouched = false;
  applyTheme(OB.theme);
  renderThemeGrid(el.obThemes, OB.theme, onboardingThemes(OB.theme));
  const profile = activeProfile();
  if (profile && !el.obNick.value) {
    el.obNick.value = profile.nickname;
    OB.nickTouched = true;
  }
  el.obError1.hidden = true;
  el.obError.hidden = true;
  el.obCode.value = "";
  OB.recovery = "";
  paintRecoveryChoice();
  paintSounds();
  nickState(el.obNick, el.obNickHint, "ob.nickHint");
  setObStep(1, false);
}
/** Оновлення з v0.4.0 (або офлайн-ім'я виявилося зайнятим): фокусоване вікно вибору @username.
 *  Ніки, скіни, палітра, збірки й проєкт уже на місці — після підтвердження одразу звичний інтерфейс. */
export function showMigration() {
  prepareOnboardingScreen();
  applyTheme(S.settings?.theme);
  const conflict = Boolean(S.account?.conflict);
  el.migUser.value = (conflict ? "" : S.account?.suggested || activeProfile()?.nickname || "").toLowerCase();
  el.migError.hidden = true;
  paintMigration();
  setObStep(3, false);
}
/** Тексти вікна оновлення: звичайне оновлення до v0.4.1 або «ім'я вже зайняте». */
export function paintMigration() {
  const conflict = Boolean(S.account?.conflict);
  el.migBadge.textContent = conflict ? t("mig.conflictBadge") : t("mig.badge");
  el.migTitle.textContent = conflict ? t("mig.conflictTitle", { user: S.account?.username || "" }) : t("mig.title");
  el.migSub.textContent = conflict ? t("mig.conflictSub") : t("mig.sub");
  userState(el.migUser, el.migHint, "mig.hint");
}
function setObBusy(on, button) {
  OB.busy = on;
  if (button) setLoading(button, on);
  for (const node of [el.obBack, el.obSkip, el.obNext, el.obSubmit, el.migSubmit, el.obRecoverBtn]) if (node !== button) node.disabled = on;
}
/** Підсвічування поля @username (3–20 символів). */
export function userState(input, hint, defaultKey) {
  const value = input.value.trim().replace(/^@/, "");
  const invalid = value.length > 0 && !USER_RE.test(value);
  input.classList.toggle("invalid", invalid);
  hint.classList.toggle("error", invalid);
  hint.textContent = invalid ? t("ob.userBad") : t(defaultKey);
  return !invalid && value.length > 0;
}
function rejectField(input, hint, key) {
  input.classList.add("invalid");
  hint.classList.add("error");
  hint.textContent = t(key);
  input.focus();
}
/** Результат реєстрації @username (ClaimOutcome): акаунт, ніки, палітра. */
function applyClaim(outcome) {
  S.account = outcome.account;
  // Новий акаунт чи новий код відновлення: вкладка «Акаунт» перечитає його з бекенда.
  resetRecoveryCode();
  applyProfiles(outcome.profiles);
  if (S.settings && outcome.theme) S.settings.theme = outcome.theme;
  const user = outcome.account.username;
  if (outcome.restored) toast({ icon: "users", title: t("ob.restored", { user }), timeout: 6000 });
  else if (outcome.offline) toast({ icon: "alert", tone: "warn", title: t("ob.offlineCreated", { user }), timeout: 9000 });
  // Вхід за кодом відновлення: використаний код уже замінено новим (або заміна чекає на мережу).
  if (outcome.rotated) toast({ icon: "key", title: t("ob.codeRotated"), timeout: 12000 });
  else if (outcome.rotation_pending) toast({ icon: "alert", tone: "warn", title: t("ob.codePending"), timeout: 12000 });
}
/** Крок 1 → 2: @username (перевірка унікальності — `register_account` у Supabase; без інтернету —
 *  офлайн-створення з відкладеною синхронізацією), перший ігровий нік і палітра. */
export async function onObStep1(event) {
  event.preventDefault();
  if (OB.busy) return;
  el.obError1.hidden = true;
  const username = el.obUser.value.trim().replace(/^@/, "").toLowerCase();
  const nickname = el.obNick.value.trim() || username.slice(0, 16);
  if (!USER_RE.test(username)) return rejectField(el.obUser, el.obUserHint, "ob.userBad");
  if (!NICK_RE.test(nickname)) return rejectField(el.obNick, el.obNickHint, "profiles.nickBad");
  setObBusy(true, el.obNext);
  try {
    applyClaim(await invoke("onboarding_account", { username, nickname, theme: OB.theme, recoveryCode: OB.recovery || null }));
    OB.recovery = "";
    paintRecoveryChoice();
    el.obNick.value = nickname;
    setObStep(2);
  } catch (error) {
    el.obError1.textContent = errHuman(error);
    el.obError1.hidden = false;
  } finally {
    setObBusy(false, el.obNext);
  }
}
/** Вікно оновлення: зареєструвати @username і повернутися до звичного інтерфейсу. */
export async function onMigrate(event) {
  event.preventDefault();
  if (OB.busy) return;
  el.migError.hidden = true;
  const username = el.migUser.value.trim().replace(/^@/, "").toLowerCase();
  if (!USER_RE.test(username)) return rejectField(el.migUser, el.migHint, "ob.userBad");
  setObBusy(true, el.migSubmit);
  try {
    applyClaim(await invoke("claim_username", { username }));
    showApp();
    setIsland("ok", t("mig.done", { user: S.account.username }));
  } catch (error) {
    el.migError.textContent = errHuman(error);
    el.migError.hidden = false;
  } finally {
    setObBusy(false, el.migSubmit);
  }
}
/** Крок 2: підключити обраний проєкт або введений код / owner/repo. */
export async function onOnboardingSubmit(event) {
  event.preventDefault();
  if (OB.busy) return;
  el.obError.hidden = true;
  const code = el.obCode.value.trim() || S.pickedProject;
  if (!code) {
    el.obCode.classList.add("invalid");
    el.obError.textContent = t("ob.needCode");
    el.obError.hidden = false;
    el.obCode.focus();
    return;
  }
  setObBusy(true, el.obSubmit);
  el.obSubmit.querySelector(".btn-text").textContent = t("ob.checking");
  try {
    S.binding = await invoke("connect_project", { code });
    await finishOnboarding();
  } catch (error) {
    el.obError.textContent = errHuman(error);
    el.obError.hidden = false;
  } finally {
    setObBusy(false, el.obSubmit);
    el.obSubmit.querySelector(".btn-text").textContent = t("ob.submit");
  }
}
/** «Пропустити»: увійти без проєкту — власні збірки можна створювати й запускати одразу. */
export async function onObSkip() {
  if (OB.busy) return;
  setObBusy(true, el.obSkip);
  try {
    await finishOnboarding();
  } catch (error) {
    el.obError.textContent = errHuman(error);
    el.obError.hidden = false;
  } finally {
    setObBusy(false, el.obSkip);
  }
}
async function finishOnboarding() {
  await invoke("finish_onboarding");
  showApp();
}
export function onObTheme(event) {
  const button = event.target.closest("[data-theme]");
  if (!button || button.dataset.theme === OB.theme) return;
  OB.theme = button.dataset.theme;
  applyTheme(OB.theme);
  markTheme(el.obThemes, OB.theme);
}
/** `cached` — список збірок із диска, прочитаний ще до показу вікна. */
export function showApp(cached = null) {
  el.onboarding.hidden = true;
  el.app.hidden = false;
  el.boot.classList.add("gone");
  renderTop();
  renderHeads();
  renderNickNote();
  requestAnimationFrame(() => switchTab("home", false));
  loadProject({ cached });
  // Друзі та бейдж заявок: перший знімок за мить, далі — фонове оновлення.
  startSocial();
}
