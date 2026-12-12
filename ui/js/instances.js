import { invoke } from "./api.js";
import { initial, instanceIcons, paintArt, paintAvatar, prefetchAssets, projectIcons } from "./assets.js";
import { $, el } from "./dom.js";
import { renderHero } from "./hero.js";
import { lang, plural, t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { idleIsland, setIsland } from "./island.js";
import { settled, whenIdle } from "./motion.js";
import { hideProgress } from "./progress.js";
import { renderRamHint } from "./settings.js";
import { ENABLE_CURSEFORGE, S, current, dormant } from "./state.js";
import { hideTip } from "./tooltip.js";
import { errHuman, leave } from "./ui.js";
import { errText, esc, formatSize, loaderIcon } from "./util.js";

/** Бейдж Інспектора: помилки чи попередження в модах власної збірки. */
function healthTag(inst) {
  const health = S.health[inst.id];
  if (!health || (!health.errors && !health.warnings)) return "";
  const n = health.errors || health.warnings;
  const cls = health.errors ? "bad" : "warn";
  return `<span class="tag ${cls}" title="${esc(t("ins.badgeTitle"))}">${esc(plural(n, health.errors ? "plural.problems" : "plural.warnings"))}</span>`;
}
const healthQueued = new Set();
/** Тиха перевірка модів власних збірок (Інспектор кешує результат, доки файли не змінилися). */
function scheduleHealth(items) {
  for (const inst of items) {
    if (!inst.custom || !inst.installed || !inst.loader || inst.loader === "vanilla") continue;
    const key = `${inst.id}:${inst.mods_count ?? ""}`;
    if (healthQueued.has(key) || S.health[inst.id]?.key === key) continue;
    healthQueued.add(key);
    whenIdle(() =>
      invoke("inspect_custom_instance", { instanceId: inst.id })
        .then((report) => {
          S.health[inst.id] = { errors: report.errors, warnings: report.warnings, key };
          renderList();
          renderHero();
        })
        .catch(() => {})
    );
  }
}
function statusTag(inst) {
  if (S.running === inst.id) return `<span class="tag run">${t("inst.running")}</span>`;
  if (inst.update_available) return `<span class="tag upd">${t("inst.update")}</span>`;
  if (inst.installed) return `<span class="tag ok">${t("inst.installed")}</span>`;
  return `<span class="tag">${t("inst.notInstalled")}</span>`;
}
export function renderList() {
  const list = el.instList;
  if (S.viewError || !S.view) list.dataset.layout = "";
  if (S.viewError) {
    list.innerHTML = `<div class="empty"><span>${esc(t("list.error"))}</span><small>${esc(S.viewError)}</small><button class="btn btn-ghost btn-sm" type="button" data-act="reload">${t("list.retry")}</button></div>`;
    el.instCount.textContent = "0";
    return;
  }
  if (!S.view) {
    list.innerHTML = '<div class="skeleton"></div><div class="skeleton"></div><div class="skeleton"></div>';
    return;
  }
  const items = S.view.instances;
  scheduleHealth(items);
  el.instCount.textContent = String(items.length);

  // Той самий набір збірок — оновлюємо картки на місці: так вибір іншої збірки
  // анімується (рамка й акцентна смужка — через opacity/transform), а не «перемальовується».
  const hasProject = S.view.has_project !== false;
  const available = availablePacks();
  // Список із диска без жодної збірки проєкту — ще не «порожньо», а «чекаємо».
  const waiting = Boolean(S.view.pending) && !items.some((inst) => !inst.custom);
  const layout = [lang, hasProject ? "P" : "L", waiting ? "~" : "", ...items.map((inst) => (inst.custom ? "c:" : "p:") + inst.id)].join("|");
  if (list.dataset.layout === layout && patchList(items)) {
    paintAvailable(available);
    return;
  }

  const projectItems = items.filter((inst) => !inst.custom);
  const customItems = items.filter((inst) => inst.custom);
  const intro = !list.querySelector(".inst-card");
  list.classList.toggle("intro", intro);
  let index = 0;
  const card = (inst) => {
    const on = inst.id === S.activeId;
    const delay = Math.min(index++, 8) * 30;
    return `<div class="inst-card${on ? " on" : ""}" role="option" tabindex="0" aria-selected="${on}" data-id="${esc(inst.id)}" style="animation-delay:${delay}ms">${cardInner(inst)}</div>`;
  };
  const addButton = `<button class="inst-add" type="button" data-act="create" aria-label="${esc(t("create.button"))}" title="${esc(t("create.button"))}">${ICONS.plus}</button>`;
  const importNew = `<button class="inst-add" type="button" data-act="import-new" aria-label="${esc(t("import.newTitle"))}" title="${esc(t("import.newTitle"))}">${ICONS.archive}</button>`;
  const browsePacks = `<button class="inst-add" type="button" data-act="modpacks" aria-label="${esc(t("home.browsePacks"))}" title="${esc(t("home.browsePacks"))}">${ICONS.layers}</button>`;
  const cta = `<button class="inst-cta" type="button" data-act="create">${ICONS.plus}<span><b>${esc(t("create.ctaTitle"))}</b><small>${esc(t(ENABLE_CURSEFORGE ? "create.ctaText" : "create.ctaTextModrinth"))}</small></span></button>`;
  const connect = `<button class="inst-cta inst-cta-soft" type="button" data-goto="project">${ICONS.link}<span><b>${esc(t("home.connectTitle"))}</b><small>${esc(t("home.connectText"))}</small></span></button>`;
  const projectPart = hasProject
    ? `<h3 class="inst-group"><span>${esc(t("home.projectTitle"))}</span></h3>` +
      (projectItems.length ? projectItems.map(card).join("") : waiting ? '<div class="skeleton"></div>' : `<div class="empty small">${esc(t("list.empty"))}</div>`)
    : "";
  const customPart =
    `<h3 class="inst-group"><span>${esc(t("home.customTitle"))}</span><span class="inst-group-acts">${browsePacks}${importNew}${customItems.length ? addButton : ""}</span></h3>` +
    (customItems.length ? customItems.map(card).join("") : cta);
  // Окремий блок: поява схваленої збірки друга не перебудовує картки, що вже на екрані.
  const availablePart = '<div class="inst-available"></div>';
  // Без проєкту — спершу власні збірки, а внизу ненав'язлива пропозиція підключити проєкт.
  list.innerHTML = hasProject ? projectPart + customPart + availablePart : customPart + availablePart + connect;
  list.dataset.layout = layout;
  paintAvailable(available);
  cardSigs.clear();
  cardNodes.clear();
  for (const node of list.querySelectorAll(".inst-card")) cardNodes.set(node.dataset.id, node);
  for (const inst of items) {
    const node = cardNodes.get(inst.id);
    cardSigs.set(inst.id, cardInner(inst));
    paintCard(node, inst);
  }
}
const cardSigs = new Map();
/** id збірки → вузол картки: без querySelector на кожне оновлення. */
const cardNodes = new Map();

/** Спільні збірки друзів зі схваленим доступом, яких ще немає на цьому ПК. */
export function availablePacks() {
  const local = new Set((S.view?.instances || []).map((i) => i.shared_from).filter(Boolean));
  const out = [];
  for (const friend of S.social?.friends || []) {
    for (const pack of friend.packs || []) {
      if (pack.access === "approved" && !local.has(pack.id)) out.push({ ...pack, owner: friend.username });
    }
  }
  return out;
}

/** Збірки друзів, доступ до яких схвалено, але ще не завантажені. */
function paintAvailable(available) {
  const box = el.instList.querySelector(".inst-available");
  if (!box) return;
  const sig = JSON.stringify([lang, available.map((p) => [p.id, p.name, p.owner, p.loader, p.minecraft_version, p.size_bytes])]);
  if (box.dataset.sig === sig) return;
  box.dataset.sig = sig;
  box.innerHTML = available.length ? `<h3 class="inst-group"><span>${esc(t("home.availableTitle"))}</span></h3>` + available.map(availableCard).join("") : "";
}

function availableCard(pack) {
  const details = ["@" + pack.owner, pack.minecraft_version, pack.size_bytes ? formatSize(pack.size_bytes) : ""].filter(Boolean).join(" · ");
  return `<div class="inst-avail" data-avail="${esc(pack.id)}">
      <span class="inst-icon avatar avatar-loader">${loaderIcon(pack.loader)}</span>
      <span class="inst-info"><b>${esc(pack.name)}</b><small>${esc(details)}</small></span>
      <button class="btn btn-primary btn-sm" type="button" data-act="get-pack"><span class="btn-spin" aria-hidden="true"></span><span class="btn-text">${esc(t("friends.download"))}</span></button>
    </div>`;
}
function cardInner(inst) {
  const mods = inst.custom && inst.loader && inst.loader !== "vanilla" ? plural(inst.mods_count || 0, "plural.mods") : "";
  // Назву завантажувача показує іконка (з підказкою), тож у тексті — лише версія та розмір.
  const details = [inst.minecraft_version, mods || formatSize(inst.size_bytes)].filter(Boolean).join(" · ");
  const icon = inst.custom
    ? customIcon(inst)
    : `<span class="inst-icon avatar" data-icon="${esc(inst.id)}"></span>`;
  const more = `<button class="more" type="button" data-more="${esc(inst.id)}" aria-label="${esc(t("inst.more"))}" title="${esc(t("inst.more"))}">${ICONS.more}</button>`;
  return `<span class="inst-art" data-art="${esc(inst.id)}"></span>
      ${icon}
      <span class="inst-info"><b>${esc(inst.name)}</b><span class="inst-sub">${statusTag(inst)}${healthTag(inst)}${inst.loader ? loaderIcon(inst.loader) : ""}<small>${esc(details)}</small></span></span>
      <span class="inst-side">${more}</span>`;
}
/** Значок власної збірки: обрана гравцем іконка або значок завантажувача. */
function customIcon(inst) {
  return isIconUrl(inst.icon)
    ? `<span class="inst-icon avatar has-img"><img class="ready" src="${esc(inst.icon)}" alt="" draggable="false"></span>`
    : `<span class="inst-icon avatar avatar-loader">${loaderIcon(inst.loader)}</span>`;
}
export function isIconUrl(url) {
  return typeof url === "string" && url.startsWith("data:image/png;base64,");
}
function paintCard(node, inst) {
  if (!node || inst.custom) return;
  paintAvatar(node.querySelector("[data-icon]"), initial(inst.name), instanceIcons(inst));
  paintArt(node.querySelector("[data-art]"), inst);
}
/** Оновлює існуючі картки; false — структура змінилась і потрібна повна перебудова. */
function patchList(items) {
  const list = el.instList;
  for (const inst of items) {
    const node = cardNodes.get(inst.id);
    if (!node?.isConnected) return false;
    const inner = cardInner(inst);
    if (cardSigs.get(inst.id) !== inner) {
      node.innerHTML = inner;
      cardSigs.set(inst.id, inner);
      paintCard(node, inst);
    }
    const on = inst.id === S.activeId;
    node.classList.toggle("on", on);
    node.setAttribute("aria-selected", String(on));
  }
  list.classList.remove("intro");
  return true;
}
export function renderServer() {
  const inst = current();
  if (!inst || !inst.server) {
    el.badgeServer.hidden = true;
    return;
  }
  const info = S.server.get(inst.server);
  el.badgeServer.hidden = false;
  el.badgeServer.classList.toggle("online", Boolean(info?.online));
  el.badgeServer.classList.toggle("offline", Boolean(info && !info.online));
  el.serverText.textContent = !info ? t("server.checking") : info.online ? t("server.online", { n: info.players, max: info.max_players }) : t("server.offline");
}
let serverTimer = 0;
async function pingServer() {
  await settled();
  const inst = current();
  if (!inst?.server || dormant()) return;
  const address = inst.server;
  try {
    const info = await invoke("server_status", { address });
    S.server.set(address, info);
  } catch {
    S.server.set(address, { online: false });
  }
  if (current()?.server === address) renderServer();
}
export function stopServerPing() {
  clearInterval(serverTimer);
  serverTimer = 0;
}

export function scheduleServerPing(now) {
  clearInterval(serverTimer);
  if (now) pingServer();
  serverTimer = setInterval(() => {
    if (S.tab === "home") pingServer();
  }, 60000);
}
let saveActiveTimer = 0;
/** Номер останнього вибору збірки: відповідь instance_details для попереднього кліку
 *  (повільна мережа) не перезапише заголовок, опис, кнопки й фон щойно обраної збірки. */
let selectGeneration = 0;
export async function selectInstance(id, { save = true } = {}) {
  if (!S.view?.instances.some((i) => i.id === id)) return;
  const gen = ++selectGeneration;
  const changed = S.activeId !== id;
  if (changed && !S.busy) hideProgress();
  S.activeId = id;
  renderList();
  if (changed || save === false) renderHero();
  if (save && changed) {
    clearTimeout(saveActiveTimer);
    saveActiveTimer = setTimeout(() => invoke("save_settings", { patch: { active_instance: id } }).catch(() => {}), 300);
  }
  scheduleServerPing(true);
  renderRamHint();
  try {
    const fresh = await invoke("instance_details", { instanceId: id });
    if (gen !== selectGeneration || S.activeId !== id || fresh?.id !== id) return;
    mergeInstance(fresh);
  } catch {
    /* без мережі показуємо те, що є */
  }
}
export function mergeInstance(fresh) {
  if (!S.view) return;
  const index = S.view.instances.findIndex((i) => i.id === fresh.id);
  if (index < 0) return;
  S.view.instances[index] = fresh;
  renderList();
  if (fresh.id === S.activeId) renderHero();
}
/** Кожне завантаження списку має номер: застаріла відповідь (після виходу з проєкту,
 *  підключення іншого чи очищення даних) не перезапише свіжий стан. */
export let loadSeq = 0;
/** Скільки разів гравець вибирав збірку на момент показу списку з диска. */
let cachedGeneration = 0;

/** Список із диска, поки мережа відповідає: позначений `pending`, у config.json нічого не пише. */
function showCachedView(view) {
  cachedGeneration = selectGeneration;
  S.view = { ...view, pending: true };
  S.viewError = null;
  S.activeId = view.active_instance;
  if (S.binding && view.name) S.binding.name = view.name;
  renderTop();
  renderList();
  renderHero();
  setIsland("busy", t("status.loading"));
  whenIdle(prefetchAssets);
}

export async function loadProject({ quiet = false, cached = null } = {}) {
  const my = ++loadSeq;
  if (cached) showCachedView(cached);
  else if (!quiet) {
    S.view = null;
    S.viewError = null;
    renderList();
    setIsland("busy", t("status.loading"));
  }
  const request = invoke("load_project");
  if (!cached && !quiet && S.binding) {
    invoke("load_project_cached")
      .then((view) => {
        if (view && my === loadSeq && !S.view && !S.viewError) showCachedView(view);
      })
      .catch(() => {});
  }
  try {
    const view = await request;
    await settled();
    if (my !== loadSeq) return;
    // Гравець уже щось вибрав у списку з диска (або збірка зайнята) — вибір лишається.
    const keep = Boolean(S.busy || S.running || (S.view?.pending && selectGeneration !== cachedGeneration));
    if (S.busy && S.view) {
      const live = S.view.instances.find((i) => i.id === S.activeId);
      const index = view.instances.findIndex((i) => i.id === S.activeId);
      if (live && index >= 0) view.instances[index] = live;
    }
    S.view = view;
    S.viewError = null;
    if (!keep || !view.instances.some((i) => i.id === S.activeId)) S.activeId = view.active_instance;
    if (S.binding && view.name) S.binding.name = view.name;
    prefetchAssets();
    renderTop();
    renderList();
    renderHero();
    if (!S.busy && !S.running) idleIsland();
    selectInstance(S.activeId, { save: false });
  } catch (error) {
    if (my !== loadSeq) return;
    // Список із диска вже на екрані — залишаємо його, показуємо лише помилку.
    if (S.view?.pending) {
      S.view.pending = false;
      renderList();
      setIsland("error", errHuman(error));
      return;
    }
    S.view = null;
    S.viewError = errHuman(error);
    renderList();
    renderHero();
    setIsland("error", errHuman(error));
  }
}
function hasProject() {
  return Boolean(S.binding) && S.view?.has_project !== false;
}
export function renderTop() {
  const linked = hasProject();
  const name = linked ? S.view?.name || S.binding?.name || S.binding?.code || "—" : "Terrapolis";
  el.topProject.textContent = name;
  el.topProject.parentElement.title = linked ? t("nav.project") : t("top.noProject");
  el.topDot.hidden = !linked;
  el.topDot.classList.toggle("off", Boolean(S.view?.offline));
  const icons = linked ? projectIcons() : [];
  paintAvatar(el.brand, initial(name), icons);
  paintAvatar(el.topAvatar, initial(name), icons);
}
export async function openFolder(id) {
  try {
    await invoke("open_instance_folder", { instanceId: id || S.activeId });
  } catch (error) {
    setIsland("error", errText(error));
  }
}
/* меню картки */

export function closeMenu() {
  if (el.instMenu.hidden || el.instMenu.classList.contains("closing")) return;
  S.menuFor = null;
  leave(el.instMenu, "closing", 140, () => {
    if (S.menuFor === null) el.instMenu.hidden = true;
    el.instMenu.classList.remove("closing");
  });
}
export function openMenu(button, id) {
  if (S.menuFor === id && !el.instMenu.hidden) {
    closeMenu();
    return;
  }
  S.menuFor = id;
  hideTip();
  const locked = Boolean(S.busy) || Boolean(S.running) || S.updating;
  const target = S.view?.instances.find((i) => i.id === id);
  const item = (act) => el.instMenu.querySelector(`[data-act="${act}"]`);
  const vanilla = !target?.loader || target.loader === "vanilla";
  // Інструменти власної збірки з модами: Інспектор, оновлення, «Гра з другом»; відеокарта — для будь-якої власної.
  const tools = Boolean(target?.custom && !vanilla);
  for (const act of ["inspect", "updates"]) {
    item(act).hidden = !tools;
    item(act).disabled = locked || !target?.installed;
  }
  item("coop").hidden = !tools;
  item("coop").disabled = locked;
  item("gpu").hidden = !target?.custom;
  // Пресет графіки — окремо для кожної збірки, що вже є на диску.
  item("graphics").hidden = !target?.installed && !target?.custom;
  // Сервери / світи / скріншоти й консоль — для будь-якої збірки, що вже є на диску.
  item("manage").hidden = !target?.installed && !target?.custom;
  item("console").hidden = !target?.installed;
  item("folder").disabled = !target?.installed && !target?.custom;
  // Контент: власна збірка — повний каталог (ванільна — ресурс-паки); збірка проєкту — перегляд модів.
  item("mods").hidden = vanilla && !target?.custom;
  item("mods").disabled = !target?.custom && !target?.installed;
  item("repair").disabled = locked || !target?.installed;
  item("debug").hidden = Boolean(target?.custom);
  item("debug").disabled = Boolean(S.busy) || S.updating || S.running === id || !target?.installed;
  item("import").disabled = Boolean(S.busy) || S.updating || S.running === id;
  // Видимість для друзів — лише для власних збірок.
  item("visibility").hidden = !target?.custom;
  item("visibility").disabled = Boolean(S.busy) || S.updating;
  item("icon").hidden = !target?.custom;
  item("import").disabled = item("import").disabled || (!target?.custom && S.net === false);
  // Автор власної збірки: показувати @username чи «Автор невідомий».
  item("author").hidden = !target?.custom;
  const authorText = $("menuAuthorText");
  authorText.dataset.i18n = target?.hide_author ? "menu.showAuthor" : "menu.hideAuthor";
  authorText.textContent = t(authorText.dataset.i18n);
  // Експорт у .zip — для власних збірок.
  item("export").hidden = !target?.custom;
  item("export").disabled = Boolean(S.busy) || S.updating || S.running === id;
  // Власна збірка, яку ще не завантажено, — «Забути»; завантажена — «Видалити…» (з вибором «й забути»).
  const forgettable = Boolean(target?.custom && !target.installed);
  item("forget").hidden = !forgettable;
  item("forget").disabled = Boolean(S.busy) || S.running === id;
  item("delete").hidden = forgettable;
  item("delete").disabled = Boolean(S.busy) || S.running === id || (!target?.installed && !target?.custom);

  el.instMenu.classList.remove("closing");
  el.instMenu.hidden = false;
  // Поява з display: none сама перезапускає анімацію — примусовий перерахунок не потрібен.
  const rect = button.getBoundingClientRect();
  const width = el.instMenu.offsetWidth;
  const height = el.instMenu.offsetHeight;
  const below = rect.bottom + 6 + height <= window.innerHeight - 8;
  const top = below ? rect.bottom + 6 : Math.max(8, rect.top - height - 6);
  el.instMenu.classList.toggle("up", !below);
  el.instMenu.style.left = Math.max(8, rect.right - width) + "px";
  el.instMenu.style.top = top + "px";
  el.instMenu.querySelector("button:not(:disabled):not([hidden])")?.focus();
}
