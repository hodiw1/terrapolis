import { setAccountPane } from "./account.js";
import { invoke } from "./api.js";
import { el } from "./dom.js";
import { Dropdown } from "./dropdown.js";
import { t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { setIsland } from "./island.js";
import { applyProfiles } from "./profiles.js";
import { switchTab } from "./render.js";
import { getCached } from "./skincache.js";
import { loadSkin } from "./skins.js";
import { S, activeProfile } from "./state.js";
import { isRedesigned } from "./theme.js";
import { errText, esc } from "./util.js";

/* ═══════════════════════════ «ВИ ГРАЄТЕ ЯК <НІК>» (під кнопками дій) ═══════════════════════════ */

// Рядок під «Грати»: клік відкриває список ігрових ніків — не треба йти у вкладку «Акаунт»,
// щоб зіграти під іншим ніком. Під час встановлення чи гри вибір заблоковано.

let nickDd = null;
let nickSig = "";
/** id профілю → object URL голови 8×8 з кешу IndexedDB. */
const heads = new Map();

export function initNickPicker() {
  if (nickDd) return;
  nickDd = new Dropdown({ className: "nick-dd", minWidth: 220, up: isRedesigned, onOpen: loadHeads, onChange: onNick });
  nickDd.mount(el.nickPick);
  document.addEventListener("skins:changed", (event) => {
    const url = heads.get(event.detail?.id);
    if (url) URL.revokeObjectURL(url);
    heads.delete(event.detail?.id);
    renderNickNote();
  });
}

async function onNick(id) {
  if (!id || id === S.activeProfile) return;
  const profile = S.profiles.find((p) => p.id === id);
  try {
    applyProfiles(await invoke("set_active_profile", { profileId: id }));
    if (profile) setIsland("ok", t("qb.nickSet", { nick: profile.nickname }));
  } catch (error) {
    nickDd.setValue(S.activeProfile);
    setIsland("error", errText(error));
  }
}

/** Останній пункт списку: вкладка «Акаунт» → «Нікнейми та скіни», поле нового ніка. */
function openNicknames() {
  switchTab("profiles");
  setAccountPane("skins");
  requestAnimationFrame(() => el.newNick.focus());
}

function headIcon(profile) {
  const url = profile.has_skin && heads.get(profile.id);
  if (url) return `<img class="nick-head" src="${esc(url)}" alt="" draggable="false">`;
  return `<span class="nick-head nick-letter">${esc((profile.nickname || "?").slice(0, 1).toUpperCase())}</span>`;
}

/** Голови профілів зі скінами — під час відкриття списку: з IndexedDB, а якщо їх там ще немає — з диска. */
async function loadHeads() {
  const missing = S.profiles.filter((p) => p.has_skin && !heads.has(p.id));
  await Promise.all(
    missing.map(async (profile) => {
      let cached = await getCached("p:" + profile.id);
      if (!cached?.head) {
        await loadSkin(profile);
        cached = await getCached("p:" + profile.id);
      }
      if (cached?.head && !heads.has(profile.id)) heads.set(profile.id, URL.createObjectURL(cached.head));
    })
  );
  if (missing.some((p) => heads.has(p.id))) renderNickNote();
}

export function renderNickNote() {
  if (!nickDd) return;
  const active = activeProfile();
  el.nickPick.hidden = !active;
  el.nickEmpty.hidden = Boolean(active);
  if (!active) {
    nickDd.close();
    el.nickEmpty.innerHTML = t("home.noNick");
    nickSig = "";
    return;
  }
  // Викликається часто (прогрес встановлення) — перемальовуємо лише при зміні стану.
  const locked = Boolean(S.busy) || Boolean(S.running) || Boolean(S.updating);
  const prefix = t("home.playingAs");
  const sig = JSON.stringify([prefix, locked, S.activeProfile, S.profiles.map((p) => [p.id, p.nickname, p.has_skin, heads.get(p.id)])]);
  if (sig === nickSig) return;
  nickSig = sig;
  nickDd.opts.prefix = prefix;
  nickDd.setItems(
    [
      ...S.profiles.map((p) => ({ value: p.id, label: p.nickname, icon: headIcon(p) })),
      { value: "", label: t("ap.addNick"), icon: ICONS.plus, action: openNicknames }
    ],
    S.activeProfile
  );
  nickDd.setDisabled(locked);
  // Голову активного ніка видно одразу, без відкриття списку (у «Класиці» її ховає CSS).
  if (isRedesigned() && active.has_skin && !heads.has(active.id)) loadHeads();
  // Підказка — на обгортці: вимкнена кнопка не отримує подій вказівника.
  delete el.nickPick.dataset.tip;
  el.nickPick.title = t(locked ? "qb.locked" : "qb.change");
}
