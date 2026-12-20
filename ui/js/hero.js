import { invoke } from "./api.js";
import { heroFrameReady, paintHeroImage, resolveAsset } from "./assets.js";
import { $, el } from "./dom.js";
import { plural, t } from "./i18n.js";
import { mergeInstance, renderServer } from "./instances.js";
import { setIsland } from "./island.js";
import { syncCatalogTab } from "./layout.js";
import { renderPlay, renderRamNote } from "./play.js";
import { MOTION, holdMotion, slideIn } from "./motion.js";
import { drawHead, loadSkin } from "./skins.js";
import { S, activeProfile, current } from "./state.js";
import { isRedesigned } from "./theme.js";
import { errHuman } from "./ui.js";
import { esc, formatSize, loaderIcon, loaderName, runsJavaMods } from "./util.js";
import { VISIBILITIES } from "./visibility.js";

/** Довше на картинку не чекаємо: текст з'являється сам, а фон проявиться, щойно завантажиться. */
const FRAME_WAIT_MS = 120;
let shownId = "";
let nextId = "";
/** Інша збірка: текст і кросфейд фону стартують в одному кадрі — коли новий фон уже декодовано. */
async function swapHero(id) {
  if (nextId === id) return;
  nextId = id;
  holdMotion(FRAME_WAIT_MS + MOTION.hero);
  await Promise.race([heroFrameReady(current()), new Promise((resolve) => setTimeout(resolve, FRAME_WAIT_MS))]);
  if (!document.hidden) await new Promise(requestAnimationFrame);
  // Поки чекали, вибрали іншу збірку: її зміна вже в дорозі.
  if (nextId !== id) return;
  nextId = "";
  shownId = id;
  renderHero();
  for (const node of [el.badgeMc.parentElement, el.instName, el.instMeta, $("playWrap").parentElement]) slideIn(node, 0, 12);
}
export function renderHero() {
  const inst = current();
  if (shownId && inst && inst.id !== shownId) return swapHero(inst.id);
  shownId = inst?.id || "";
  nextId = "";
  syncCatalogTab(inst);
  el.badgeOffline.hidden = !(inst && S.view?.offline && !inst.custom);
  // «Модифікована»: у збірку проєкту додано власні моди / ресурс-паки (власні збірки не мають еталону).
  $("badgeModified").hidden = !(inst && !inst.custom && inst.installed && inst.modified);
  if (!inst) {
    el.instName.textContent = S.viewError ? t("list.error") : S.view ? t("home.empty") : "";
    el.instName.classList.toggle("small", Boolean(S.viewError));
    el.instMeta.textContent = S.viewError || "";
    el.badgeMc.hidden = true;
    el.badgeLoader.hidden = true;
    renderAuthorBadge(null);
    el.badgeServer.hidden = true;
    renderRamNote();
    el.modsBtn.hidden = true;
    el.coopBtn.hidden = true;
    $("vpnBtn").hidden = true;
    $("manageBtn").hidden = true;
    $("consoleBtn").hidden = true;
    el.healthBadge.hidden = true;
    el.heroMark.hidden = true;
    paintHeroImage(null);
    renderPlay();
    return;
  }
  el.instName.textContent = inst.name;
  el.instName.classList.remove("small");

  el.badgeMc.hidden = !inst.minecraft_version;
  el.badgeMc.textContent = "Minecraft " + inst.minecraft_version;
  const loader = loaderName(inst.loader);
  el.badgeLoader.hidden = !loader || (loader === "Vanilla" && !inst.custom);
  el.badgeLoader.innerHTML = loaderIcon(inst.loader) + esc(loader + (inst.loader_version ? " " + inst.loader_version : ""));
  renderAuthorBadge(inst);

  const plain = !runsJavaMods(inst.loader);
  el.heroMark.hidden = !inst.custom;
  el.heroMark.innerHTML = inst.custom ? loaderIcon(inst.loader) : "";
  // «Контент» — моди, ресурс-паки й шейдери; ванільній збірці доступні ресурс-паки.
  el.modsBtn.hidden = !inst.custom;
  el.modsBtn.disabled = false;
  el.modsBtn.title = t("home.modsTitle");
  // «Гра з другом» і бейдж Інспектора — для власних збірок із модами.
  const tools = inst.custom && !plain;
  el.coopBtn.hidden = !tools;
  // Radmin VPN — лише для збірок, сервер яких у віртуальній мережі (`vpn` в instances.json).
  $("vpnBtn").hidden = !inst.vpn;
  // Керування збіркою (сервери, світи, скріншоти, папки) і консоль гри (за налаштуванням).
  $("manageBtn").hidden = !(inst.installed || inst.custom);
  $("consoleBtn").hidden = !S.settings?.show_console;
  const health = tools && inst.installed ? S.health[inst.id] : null;
  el.healthBadge.hidden = !health;
  if (health) {
    const state = health.errors ? "bad" : health.warnings ? "warn" : "ok";
    el.healthBadge.dataset.state = state;
    el.healthText.textContent =
      state === "ok" ? t(isRedesigned() ? "ins.badgeReady" : "ins.badgeOk") : plural(health.errors || health.warnings, health.errors ? "plural.problems" : "plural.warnings");
  }

  const meta = [];
  if (inst.custom) {
    meta.push(inst.origin || t("home.customMeta"), inst.installed ? t("inst.installed") : t("home.notInstalledMeta"));
    if (!plain) meta.push(plural(inst.mods_count || 0, "plural.mods"));
    if (VISIBILITIES.includes(inst.visibility)) {
      meta.push(t("vis." + inst.visibility) + (inst.visibility !== "private" && inst.published ? " (" + t("vis.publishedTag") + ")" : ""));
    }
  }
  else if (inst.update_available) meta.push(t("home.updateMeta", { from: inst.local_version || "?", to: inst.remote_version }));
  else if (inst.installed) meta.push(t("home.installedMeta", { v: inst.local_version || "—" }));
  else meta.push(t("home.notInstalledMeta"));
  if (inst.size_bytes) meta.push(formatSize(inst.size_bytes));
  if (!inst.installed) meta.push(t("play.subFirst"));
  el.instMeta.textContent = meta.join(" · ");

  paintHeroImage(inst);
  renderRamNote();
  renderServer();
  renderPlay();
}
/* бейдж «Автор»: міні-іконка + ім'я поруч із версією Minecraft і завантажувачем */

const AUTHOR_ICON = '<svg viewBox="0 0 24 24"><circle cx="12" cy="8" r="4"/><path d="M4 21c0-4.4 3.6-7 8-7s8 2.6 8 7"/></svg>';
let authorSeq = 0;
export function renderAuthorBadge(inst) {
  const my = ++authorSeq;
  const ico = el.badgeAuthorIco;
  const neutral = () => {
    ico.className = "ba-ico neutral";
    ico.innerHTML = AUTHOR_ICON;
  };
  el.badgeAuthor.hidden = !inst;
  if (!inst) return;
  if (inst.custom) {
    // Власна збірка: @username гравця з головою його скіна, або «Автор невідомий».
    const user = S.account?.username;
    if (inst.hide_author || !user) {
      el.badgeAuthorName.textContent = t("author.unknown");
      neutral();
      return;
    }
    el.badgeAuthorName.textContent = "@" + user;
    ico.className = "ba-ico";
    ico.innerHTML = '<canvas class="head" width="16" height="16"></canvas>';
    const canvas = ico.firstChild;
    const profile = activeProfile();
    loadSkin(profile).then((img) => my === authorSeq && drawHead(canvas, img, profile?.nickname, 16));
    return;
  }
  // Збірка проєкту: ім'я й кандидати іконок рахує бекенд (author → autor.png → проєкт).
  const author = inst.author || {};
  el.badgeAuthorName.textContent = author.name || t("author.unknown");
  neutral();
  if (!author.icons?.length) return;
  resolveAsset(author.icons).then((url) => {
    if (my !== authorSeq || !url) return;
    ico.className = "ba-ico";
    ico.innerHTML = `<img src="${esc(url)}" alt="" draggable="false">`;
  });
}
export async function toggleAuthor(id) {
  const inst = S.view?.instances.find((i) => i.id === id);
  if (!inst?.custom) return;
  const hidden = !inst.hide_author;
  try {
    mergeInstance(await invoke("set_custom_author_hidden", { instanceId: id, hidden }));
    setIsland("ok", t(hidden ? "author.hidden" : "author.shown", { name: inst.name }));
  } catch (error) {
    setIsland("error", errHuman(error));
  }
}
