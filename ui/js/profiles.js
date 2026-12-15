import { renderAccountCard } from "./account.js";
import { invoke, once } from "./api.js";
import { el } from "./dom.js";
import { renderAuthorBadge } from "./hero.js";
import { lang, t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { setIsland } from "./island.js";
import { dismiss, isMoving, settled } from "./motion.js";
import { renderNickNote } from "./quick.js";
import { showSkin } from "./skin3d.js";
import { drawHead, forgetSkin, loadSkin, renderHeads } from "./skins.js";
import { NICK_RE, PROFILE_LIMIT, S, activeProfile, current, reduceMotion } from "./state.js";
import { confirmDialog, errHuman } from "./ui.js";
import { errText, esc } from "./util.js";

/* ═══════════════════════════ ПРОФІЛІ ═══════════════════════════ */

export function applyProfiles(view) {
  S.profiles = view.profiles;
  S.activeProfile = view.active_profile;
  renderHeads();
  renderAuthorBadge(current());
  renderNickNote();
  if (S.tab === "profiles") renderProfiles();
}
function renderSlots() {
  const used = S.profiles.length;
  const left = Math.max(0, PROFILE_LIMIT - used);
  el.slotsText.textContent = t(left ? "slots.left" : "slots.full", { used, max: PROFILE_LIMIT, left });
  [...el.slotsPips.children].forEach((pip, index) => pip.classList.toggle("on", index < used));
  el.newNick.disabled = !left;
  el.addProfileBtn.disabled = !left;
}

let skinSeq = 0;
let listSig = "";

/** Скільки ніків було під час минулого малювання — щоб картка слотів плавно змінила висоту. */
let slotCount = null;

/** FLIP лише через transform: фон картки (::before) розтягується зі старого прямокутника в
 *  новий, а вміст переїжджає з центра в центр — висота самої картки не анімується. */
function resizeSlots(before) {
  const after = el.slotsCard.getBoundingClientRect();
  if (!after.height || Math.abs(after.height - before.height) < 1 || reduceMotion.matches || document.hidden) return;
  const timing = { duration: 320, easing: "cubic-bezier(0.22, 1, 0.36, 1)" };
  const shift = before.top - after.top;
  el.slotsCard.animate([{ transform: `translate3d(0, ${shift}px, 0) scaleY(${before.height / after.height})` }, { transform: "none" }], { ...timing, pseudoElement: "::before" });
  el.slotsBody.animate([{ transform: `translate3d(0, ${shift + (before.height - after.height) / 2}px, 0)` }, { transform: "none" }], timing);
}

export async function renderProfiles() {
  const resized = slotCount !== null && slotCount !== S.profiles.length && S.tab === "profiles" && !isMoving();
  const before = resized ? el.slotsCard.getBoundingClientRect() : null;
  slotCount = S.profiles.length;
  renderAccountCard();
  renderSlots();
  const profile = activeProfile();
  el.stageNick.textContent = profile ? profile.nickname : "—";
  el.skinUpload.disabled = !profile;
  el.skinReset.disabled = !profile?.has_skin;
  const my = ++skinSeq;
  loadSkin(profile).then(async (skin) => {
    // Створення WebGL і заливання текстури — після переходу між вкладками.
    await settled();
    // Поки декодувався скін, гравець міг обрати інший нік.
    if (my === skinSeq) showSkin(el.skinBody, skin);
  });

  // Список перебудовується лише коли змінилися самі профілі (чи мова).
  const sig = JSON.stringify([lang, S.activeProfile, S.profiles]);
  const stale = [...el.profileList.querySelectorAll("canvas[data-head]")];
  if (sig === listSig && stale.length === S.profiles.length) {
    paintListHeads();
    return;
  }
  listSig = sig;

  el.profileList.classList.toggle("intro", !el.profileList.querySelector(".profile-row"));
  el.profileList.innerHTML = S.profiles
    .map((p, index) => {
      const on = p.id === S.activeProfile;
      return `<div class="profile-row${on ? " on" : ""}" data-profile="${esc(p.id)}" tabindex="0" role="button" aria-pressed="${on}" style="animation-delay:${Math.min(index, 8) * 30}ms">
        <canvas class="head" data-head="${esc(p.id)}" width="40" height="40"></canvas>
        <span><b>${esc(p.nickname)}</b><small>${on ? t("profiles.active") + " · " : ""}${p.has_skin ? t("profiles.ownSkin") : t("profiles.defaultSkin")}</small></span>
        <span class="row-actions">
          ${on ? "" : `<button class="btn btn-ghost btn-sm" type="button" data-act="select">${t("profiles.makeActive")}</button>`}
          <button class="icon-sm" type="button" data-act="skin" title="${esc(t("profiles.skinFor"))}" aria-label="${esc(t("profiles.skinFor"))}">${ICONS.shirt}</button>
          <button class="icon-sm danger" type="button" data-act="remove" title="${esc(t("profiles.remove"))}" aria-label="${esc(t("profiles.remove"))}">${ICONS.trash}</button>
        </span>
      </div>`;
    })
    .join("");

  paintListHeads();
  if (before) resizeSlots(before);

  // Активний профіль змінився: рамка «перетікає» зі старої картки на нову (лише opacity/transform).
  const previous = profilesActiveShown;
  profilesActiveShown = S.activeProfile;
  if (previous && previous !== S.activeProfile) {
    const oldRow = el.profileList.querySelector(`[data-profile="${CSS.escape(previous)}"]`);
    const newRow = el.profileList.querySelector(`[data-profile="${CSS.escape(S.activeProfile)}"]`);
    oldRow?.classList.add("was-on");
    newRow?.classList.remove("on");
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        oldRow?.classList.remove("was-on");
        newRow?.classList.add("on");
      })
    );
  }
}
let profilesActiveShown = null;

function paintListHeads() {
  for (const canvas of el.profileList.querySelectorAll("canvas[data-head]")) {
    const p = S.profiles.find((x) => x.id === canvas.dataset.head);
    loadSkin(p).then((img) => drawHead(canvas, img, p?.nickname, 40));
  }
}
/** Нативний діалог вибору .png (IFileOpenDialog у фоновому STA-потоці): перевірку розміру
 *  й збереження робить бекенд — без передачі мегабайтного масиву байтів через IPC. */
export async function pickSkin(profileId) {
  if (!profileId || S.picking) return;
  S.picking = true;
  try {
    const view = await invoke("pick_skin", { profileId });
    if (!view) return;
    forgetSkin(profileId);
    applyProfiles(view);
    renderProfiles();
    setIsland("ok", t("profiles.skinSaved"));
  } catch (error) {
    setIsland("error", errHuman(error));
  } finally {
    S.picking = false;
  }
}
export async function onProfileAction(row, action) {
  const id = row.dataset.profile;
  const profile = S.profiles.find((p) => p.id === id);
  if (!profile) return;
  try {
    if (action === "select" || !action) {
      if (id !== S.activeProfile) applyProfiles(await invoke("set_active_profile", { profileId: id }));
    } else if (action === "skin") {
      pickSkin(id);
    } else if (action === "remove") {
      if (S.profiles.length <= 1) {
        setIsland("warn", t("profiles.lastOne"));
        return;
      }
      const ok = await confirmDialog({ icon: "trash", tone: "danger", title: t("profiles.removeTitle", { nick: profile.nickname }), html: t("profiles.removeText"), ok: t("delete.go"), danger: true });
      if (!ok) return;
      const view = await invoke("remove_profile", { profileId: id });
      forgetSkin(id);
      // Картка спершу плавно зникає, потім список перебудовується.
      await new Promise((resolve) => (row ? dismiss(row, resolve, 240) : resolve()));
      applyProfiles(view);
    }
  } catch (error) {
    setIsland("error", errText(error));
  }
}
export function nickState(input, hint, defaultKey) {
  const value = input.value.trim();
  const invalid = value.length > 0 && !NICK_RE.test(value);
  input.classList.toggle("invalid", invalid);
  hint.classList.toggle("error", invalid);
  hint.textContent = invalid ? t("profiles.nickBad") : t(defaultKey);
  return !invalid && value.length > 0;
}
export async function onAddProfile(event) {
  event.preventDefault();
  if (S.profiles.length >= PROFILE_LIMIT) return;
  const nickname = el.newNick.value.trim();
  if (!NICK_RE.test(nickname)) {
    el.newNick.classList.add("invalid");
    el.newNickHint.classList.add("error");
    el.newNickHint.textContent = t("profiles.nickBad");
    el.newNick.focus();
    return;
  }
  await once("add-profile", async () => {
    try {
      applyProfiles(await invoke("add_profile", { nickname }));
      el.newNick.value = "";
      nickState(el.newNick, el.newNickHint, "profiles.nickRule");
      setIsland("ok", t("profiles.added", { nick: nickname }));
    } catch (error) {
      el.newNick.classList.add("invalid");
      el.newNickHint.classList.add("error");
      el.newNickHint.textContent = errText(error);
    }
  });
}
