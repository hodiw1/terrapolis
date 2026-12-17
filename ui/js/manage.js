import { onPlay } from "./actions.js";
import { invoke } from "./api.js";
import { $, el } from "./dom.js";
import { lang, t } from "./i18n.js";
import { ICONS } from "./icons.js";
import { selectInstance } from "./instances.js";
import { setIsland } from "./island.js";
import { MOTION, WAVE_MS, dismiss, holdMotion, settled, swapPane, waveIndex } from "./motion.js";
import { setLoading } from "./project.js";
import { S, dormant } from "./state.js";
import { closeModal, copyText, errHuman, openModal } from "./ui.js";
import { esc, formatSize } from "./util.js";

/* ═══════════════════════════ КЕРУВАННЯ ЗБІРКОЮ ═══════════════════════════ */

// Сервери (servers.dat із живим пінгом і «Зайти на сервер»), одиночні світи з резервними
// копіями, галерея скріншотів, консоль гри в реальному часі, швидкі папки й безпечне очищення.

const TABS = ["servers", "worlds", "shots", "console", "folders"];
const TAB_ICON = { servers: "server", worlds: "globeWorld", shots: "image", console: "terminal", folders: "folder" };
const FOLDERS = ["mods", "config", "resourcepacks", "shaderpacks", "saves", "logs", "screenshots", "crash-reports", "backups"];
const MAX_LINES = 5000;
const PING_PARALLEL = 4;
const THUMB_PARALLEL = 3;

function dateText(ms) {
  if (!ms) return "—";
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return "—";
  return date.toLocaleString(lang === "en" ? "en-GB" : "uk-UA", { day: "2-digit", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });
}

/** Рівень рядка журналу: log4j `[thread/LEVEL]`, `[LEVEL]`; стек-трейси успадковують рівень попереднього рядка. */
function lineLevel(text, previous = "info") {
  const tagged = /[[/](FATAL|ERROR|SEVERE|WARN|WARNING|INFO|DEBUG|TRACE)\]/i.exec(text);
  if (tagged) {
    const level = tagged[1].toUpperCase();
    if (level === "FATAL" || level === "ERROR" || level === "SEVERE") return "error";
    if (level === "WARN" || level === "WARNING") return "warn";
    return "info";
  }
  if (/^\s+at |^\s*Caused by:|^\s*\.\.\. \d+ more|^[\w.$]+(Exception|Error)(:|$)/.test(text)) return previous === "info" ? "error" : previous;
  return previous === "error" && /^\s/.test(text) ? "error" : "info";
}

/** data: URL → Blob (fetch для data: заборонений CSP `connect-src`). */
function dataUrlBlob(url) {
  const [head, body] = String(url).split(",", 2);
  const mime = /data:([^;]+)/.exec(head)?.[1] || "application/octet-stream";
  const bin = atob(body || "");
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new Blob([bytes], { type: mime });
}

async function copyImage(dataUrl) {
  let blob = dataUrlBlob(dataUrl);
  // Буфер обміну Chromium приймає лише PNG.
  if (blob.type !== "image/png") {
    const bitmap = await createImageBitmap(blob);
    const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
    canvas.getContext("2d").drawImage(bitmap, 0, 0);
    blob = await canvas.convertToBlob({ type: "image/png" });
  }
  await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
}

/** Обмежена кількість одночасних запитів (пінг серверів, мініатюри). */
function pool(limit) {
  let active = 0;
  const queue = [];
  const next = () => {
    if (active >= limit || !queue.length) return;
    active++;
    const job = queue.shift();
    job().finally(() => {
      active--;
      next();
    });
  };
  return (job) => {
    queue.push(job);
    next();
  };
}

/** Вікно керування збіркою. `tab`: servers | worlds | shots | console | folders. */
export async function openManageDialog(id = S.activeId, tab = "servers") {
  const inst = S.view?.instances.find((i) => i.id === id);
  if (!inst) return;
  const G = {
    tab: TABS.includes(tab) ? tab : "servers",
    servers: [],
    ping: new Map(),
    editing: -1,
    worlds: [],
    shots: [],
    thumbs: new Map(),
    viewer: null,
    lines: [],
    offset: null,
    level: "all",
    query: "",
    auto: true,
    running: false,
    pollTimer: 0,
    cleanArmed: 0
  };
  const running = () => S.running === id;
  const tabsHtml = TABS.map(
    (name) => `<button type="button" role="tab" data-mg="${name}">${ICONS[TAB_ICON[name]]}<span>${esc(t("mg.tab." + name))}</span></button>`
  ).join("");
  const folderButtons = FOLDERS.map(
    (name) => `<button class="mg-folder" type="button" data-folder="${name}">${ICONS.folder}<span><b>${esc(name)}</b><small>${esc(t("mg.f." + name))}</small></span></button>`
  ).join("");
  const html = `<p class="create-lead">${esc(t("mg.lead"))}</p>
    <div class="mg" id="mgRoot">
      <div class="kind-tabs mg-tabs" id="mgTabs" role="tablist">${tabsHtml}</div>
      <section class="mg-pane" data-pane="servers" hidden>
        <form class="mg-add" id="mgSrvForm" novalidate autocomplete="off">
          <input type="text" id="mgSrvName" maxlength="64" spellcheck="false" placeholder="${esc(t("mg.srvNamePh"))}" aria-label="${esc(t("mg.srvName"))}">
          <input type="text" id="mgSrvIp" maxlength="260" spellcheck="false" placeholder="play.example.org:25565" aria-label="${esc(t("mg.srvIp"))}">
          <button class="btn btn-ghost btn-sm" type="button" id="mgSrvCancel" hidden>${esc(t("common.cancel"))}</button>
          <button class="btn btn-primary btn-sm" type="submit" id="mgSrvAdd"><span class="btn-spin" aria-hidden="true"></span><span class="btn-text">${esc(t("mg.srvAdd"))}</span></button>
        </form>
        <div class="mg-bar"><span class="hint" id="mgSrvHint"></span><button class="btn btn-ghost btn-sm" type="button" id="mgSrvRefresh">${ICONS.refresh}<span>${esc(t("mg.srvRefresh"))}</span></button></div>
        <div class="mod-list mg-list" id="mgSrvList"></div>
      </section>
      <section class="mg-pane" data-pane="worlds" hidden>
        <div class="mg-bar"><span class="hint" id="mgWorldHint"></span>
          <span class="mg-bar-actions"><button class="btn btn-ghost btn-sm" type="button" data-folder="saves">${ICONS.folder}<span>saves</span></button><button class="btn btn-ghost btn-sm" type="button" data-folder="backups">${ICONS.archive}<span>${esc(t("mg.backups"))}</span></button></span></div>
        <div class="mod-list mg-list" id="mgWorldList"></div>
      </section>
      <section class="mg-pane" data-pane="shots" hidden>
        <div class="mg-bar"><span class="hint" id="mgShotHint"></span><button class="btn btn-ghost btn-sm" type="button" data-folder="screenshots">${ICONS.folder}<span>${esc(t("mg.openFolder"))}</span></button></div>
        <div class="shot-grid" id="mgShots"></div>
      </section>
      <section class="mg-pane" data-pane="console" hidden>
        <div class="con-tools">
          <div class="seg seg-sm" id="conLevel" role="radiogroup" aria-label="${esc(t("con.level"))}">
            <button type="button" role="radio" data-level="all">${esc(t("con.all"))}</button><button type="button" role="radio" data-level="info">INFO</button><button type="button" role="radio" data-level="warn">WARN</button><button type="button" role="radio" data-level="error">ERROR</button>
          </div>
          <label class="mods-search con-search">${ICONS.search}<input type="text" id="conQuery" spellcheck="false" autocomplete="off" placeholder="${esc(t("con.searchPh"))}"></label>
          <label class="toggle-inline" for="conAuto"><span class="switch"><input type="checkbox" id="conAuto" checked><span></span></span><span>${esc(t("con.autoscroll"))}</span></label>
          <span class="con-actions">
            <button class="icon-sm" type="button" id="conCopy" title="${esc(t("con.copy"))}" aria-label="${esc(t("con.copy"))}">${ICONS.copy}</button>
            <button class="icon-sm" type="button" id="conSave" title="${esc(t("con.save"))}" aria-label="${esc(t("con.save"))}">${ICONS.save}</button>
            <button class="icon-sm" type="button" id="conClear" title="${esc(t("con.clear"))}" aria-label="${esc(t("con.clear"))}">${ICONS.trash}</button>
          </span>
        </div>
        <div class="con-state" id="conState"><i class="con-dot" aria-hidden="true"></i><span></span><small id="conCount"></small></div>
        <div class="console selectable" id="conBody" role="log" aria-live="off" tabindex="0"></div>
      </section>
      <section class="mg-pane" data-pane="folders" hidden>
        <div class="mg-folders">${folderButtons}</div>
        <div class="mg-clean">
          <div class="mg-clean-head">${ICONS.broom}<span><b>${esc(t("mg.cleanTitle"))}</b><small>${esc(t("mg.cleanLead"))}</small></span></div>
          <label class="check"><input type="checkbox" id="clCache" checked><span>${esc(t("mg.cleanCache"))}<small>${esc(t("mg.cleanCacheHint"))}</small></span></label>
          <label class="check"><input type="checkbox" id="clConfigs"><span>${esc(t("mg.cleanConfigs"))}<small>${esc(t("mg.cleanConfigsHint"))}</small></span></label>
          <label class="check"><input type="checkbox" id="clOptions"><span>${esc(t("mg.cleanOptions"))}<small>${esc(t("mg.cleanOptionsHint"))}</small></span></label>
          <div class="mg-clean-go"><span class="hint" id="clHint"></span><button class="btn btn-danger-solid btn-sm" type="button" id="clGo"><span class="btn-spin" aria-hidden="true"></span><span class="btn-text">${esc(t("mg.cleanGo"))}</span></button></div>
        </div>
      </section>
    </div>`;

  const choice = openModal({
    icon: "layers",
    title: t("mg.title", { name: inst.name }),
    html,
    xl: true,
    kind: "manage",
    buttons: [{ id: "done", label: t("common.done"), kind: "primary" }]
  });
  const root = $("mgRoot");
  const live = () => root.isConnected;
  const sheetHost = el.modal.querySelector(".modal-card");

  /* ───────── вкладки ───────── */

  const showTab = (name) => {
    const forward = TABS.indexOf(name) > TABS.indexOf(G.tab);
    G.tab = name;
    for (const button of $("mgTabs").querySelectorAll("[data-mg]")) {
      const on = button.dataset.mg === name;
      button.classList.toggle("on", on);
      button.setAttribute("aria-selected", String(on));
    }
    const old = root.querySelector(".mg-pane:not([hidden], .leaving)");
    const next = root.querySelector(`.mg-pane[data-pane="${name}"]`);
    if (old && old !== next) swapPane(old, next, forward ? 1 : -1);
    else next.hidden = false;
    if (name === "servers") loadServers();
    else if (name === "worlds") loadWorlds();
    else if (name === "shots") loadShots();
    else if (name === "console") startConsole();
    else if (name === "folders") renderClean();
    if (name !== "console") stopConsole();
  };

  const openFolder = (folder) => invoke("open_instance_subfolder", { instanceId: id, folder }).catch((error) => setIsland("error", errHuman(error)));

  /* ───────── сервери ───────── */

  const pinger = pool(PING_PARALLEL);
  const pingCell = (ip) => {
    const p = G.ping.get(ip);
    if (!p) return `<span class="srv-ping" data-state="wait"><i aria-hidden="true"></i><b>${esc(t("mg.pinging"))}</b></span>`;
    if (!p.online) return `<span class="srv-ping" data-state="off"><i aria-hidden="true"></i><b>${esc(t("mg.offline"))}</b></span>`;
    return `<span class="srv-ping" data-state="on"><i aria-hidden="true"></i><b>${esc(t("mg.players", { n: p.players, max: p.max_players }))}</b><small>${esc(p.latency_ms + " ms" + (p.version ? " · " + p.version : ""))}</small></span>`;
  };
  const serverIcon = (server) => {
    const icon = server.icon || G.ping.get(server.ip)?.favicon || "";
    return icon.startsWith("data:image/png;base64,") ? `<img class="mg-ico" src="${esc(icon)}" alt="" draggable="false">` : `<span class="mg-ico mg-ico-empty" aria-hidden="true">${ICONS.server}</span>`;
  };
  /** `enter` — список щойно відкрито: рядки з'являються хвилею. Відповіді серверів перемальовують їх на місці. */
  const renderServers = (enter = false) => {
    const box = $("mgSrvList");
    if (!box || !live()) return;
    if (enter) holdMotion(WAVE_MS);
    const lock = running();
    $("mgSrvHint").textContent = lock ? t("mg.srvRunning") : G.servers.length ? t("mg.srvCount", { n: G.servers.length }) : "";
    $("mgSrvAdd").disabled = lock;
    if (!G.servers.length) {
      box.innerHTML = `<div class="empty small">${esc(t("mg.srvNone"))}</div>`;
      return;
    }
    box.innerHTML = G.servers
      .map((server, index) => {
        const motd = G.ping.get(server.ip)?.motd || "";
        return `<div class="mod-row mg-row srv-row${enter ? " enter" : ""}${G.editing === index ? " editing" : ""}" data-i="${index}" style="--stagger-i:${waveIndex(index)}">
          ${serverIcon(server)}
          <span class="mod-info"><b>${esc(server.name || server.ip)}</b><small class="mono">${esc(server.ip)}</small>${motd ? `<span class="mod-desc srv-motd">${esc(motd)}</span>` : ""}</span>
          ${pingCell(server.ip)}
          <span class="row-actions">
            <button class="btn btn-primary btn-sm" type="button" data-srv="join"${S.busy || S.running || S.updating ? " disabled" : ""}>${ICONS.play}<span>${esc(t("mg.join"))}</span></button>
            <button class="icon-sm" type="button" data-srv="edit" title="${esc(t("mg.edit"))}" aria-label="${esc(t("mg.edit"))}"${lock ? " disabled" : ""}>${ICONS.edit}</button>
            <button class="icon-sm danger" type="button" data-srv="remove" title="${esc(t("mg.remove"))}" aria-label="${esc(t("mg.remove"))}"${lock ? " disabled" : ""}>${ICONS.trash}</button>
          </span>
        </div>`;
      })
      .join("");
  };
  const pingAll = (force = false, enter = false) => {
    for (const server of G.servers) {
      const ip = server.ip;
      if (!force && G.ping.has(ip)) continue;
      G.ping.delete(ip);
      pinger(async () => {
        let status = { online: false };
        try {
          status = await invoke("server_status", { address: ip });
        } catch {
          /* недоступний — так і покажемо */
        }
        await settled();
        if (!live()) return;
        G.ping.set(ip, status);
        if (G.tab === "servers") renderServers();
      });
    }
    renderServers(enter);
  };
  const loadServers = async () => {
    try {
      G.servers = await invoke("instance_servers", { instanceId: id });
    } catch (error) {
      G.servers = [];
      setIsland("error", errHuman(error));
    }
    await settled();
    if (!live()) return;
    pingAll(false, true);
  };
  const resetForm = () => {
    G.editing = -1;
    $("mgSrvName").value = "";
    $("mgSrvIp").value = "";
    $("mgSrvIp").classList.remove("invalid");
    $("mgSrvCancel").hidden = true;
    $("mgSrvAdd").querySelector(".btn-text").textContent = t("mg.srvAdd");
  };
  const saveServers = async (list) => {
    const payload = list.map((server) => ({ name: server.name, ip: server.ip, index: Number.isInteger(server.index) ? server.index : null }));
    const fresh = await invoke("save_instance_servers", { instanceId: id, servers: payload });
    G.servers = fresh;
    return fresh;
  };
  /** Записи з позицією у файлі — щоб бекенд зберіг іконку та невідомі поля. */
  const indexed = () => G.servers.map((server, index) => ({ ...server, index }));

  $("mgSrvForm").addEventListener("submit", async (event) => {
    event.preventDefault();
    const name = $("mgSrvName").value.trim();
    const ip = $("mgSrvIp").value.trim();
    if (!/^(\[[0-9a-fA-F:]+\]|[A-Za-z0-9._-]+)(:\d{1,5})?$/.test(ip)) {
      $("mgSrvIp").classList.add("invalid");
      $("mgSrvIp").focus();
      return;
    }
    const button = $("mgSrvAdd");
    setLoading(button, true);
    try {
      const list = indexed();
      if (G.editing >= 0 && list[G.editing]) list[G.editing] = { ...list[G.editing], name, ip };
      else list.unshift({ name, ip, index: null });
      await saveServers(list);
      setIsland("ok", t(G.editing >= 0 ? "mg.srvSaved" : "mg.srvAdded", { name: name || ip }));
      resetForm();
      pingAll();
    } catch (error) {
      setIsland("error", errHuman(error));
    } finally {
      if (button.isConnected) setLoading(button, false);
      renderServers();
    }
  });
  $("mgSrvIp").addEventListener("input", (event) => event.target.classList.remove("invalid"));
  $("mgSrvCancel").addEventListener("click", () => {
    resetForm();
    renderServers();
  });
  $("mgSrvRefresh").addEventListener("click", () => pingAll(true));
  $("mgSrvList").addEventListener("click", async (event) => {
    const button = event.target.closest("[data-srv]");
    const row = event.target.closest(".srv-row");
    if (!button || !row || button.disabled) return;
    const index = Number(row.dataset.i);
    const server = G.servers[index];
    if (!server) return;
    const act = button.dataset.srv;
    if (act === "join") {
      if (S.busy || S.running || S.updating) return;
      closeModal("join");
      if (S.activeId !== id) await selectInstance(id);
      setIsland("busy", t("mg.joining", { server: server.name || server.ip }));
      onPlay({ server: server.ip });
    } else if (act === "edit") {
      G.editing = index;
      $("mgSrvName").value = server.name;
      $("mgSrvIp").value = server.ip;
      $("mgSrvCancel").hidden = false;
      $("mgSrvAdd").querySelector(".btn-text").textContent = t("common.save");
      $("mgSrvIp").focus();
      renderServers();
    } else if (act === "remove") {
      button.disabled = true;
      try {
        const list = indexed().filter((_, i) => i !== index);
        await new Promise((resolve) => dismiss(row, resolve));
        await saveServers(list);
        if (G.editing === index) resetForm();
        setIsland("ok", t("mg.srvRemoved", { name: server.name || server.ip }));
      } catch (error) {
        setIsland("error", errHuman(error));
      }
      renderServers();
    }
  });

  /* ───────── світи ───────── */

  const modeText = (mode) => (mode ? t("mg.mode." + mode) : "");
  const renderWorlds = (enter = false) => {
    const box = $("mgWorldList");
    if (!box || !live()) return;
    const total = G.worlds.reduce((sum, w) => sum + (w.size_bytes || 0), 0);
    $("mgWorldHint").textContent = G.worlds.length ? t("mg.worldCount", { n: G.worlds.length, size: formatSize(total) }) : "";
    if (!G.worlds.length) {
      box.innerHTML = `<div class="empty small">${esc(t("mg.worldNone"))}</div>`;
      return;
    }
    box.innerHTML = G.worlds
      .map((world, index) => {
        const icon = world.icon ? `<img class="mg-ico" src="${esc(world.icon)}" alt="" draggable="false">` : `<span class="mg-ico mg-ico-empty" aria-hidden="true">${ICONS.globeWorld}</span>`;
        const chips = [modeText(world.game_mode), world.version, world.cheats ? t("mg.cheats") : ""].filter(Boolean).map((c) => `<span class="chip">${esc(c)}</span>`).join("");
        return `<div class="mod-row mg-row world-row${enter ? " enter" : ""}${world.broken ? " missing" : ""}" data-folder="${esc(world.folder)}" style="--stagger-i:${waveIndex(index)}">
          ${icon}
          <span class="mod-info"><b>${esc(world.name)}</b><small>${esc(world.broken ? t("mg.worldBroken") : t("mg.worldMeta", { date: dateText(world.last_played), size: formatSize(world.size_bytes) }))}</small><span class="chips">${chips}</span></span>
          <span class="row-actions">
            <button class="btn btn-ghost btn-sm" type="button" data-world="backup"${running() ? " disabled" : ""}><span class="btn-spin" aria-hidden="true"></span><span class="btn-text">${ICONS.archive}${esc(t("mg.backup"))}</span></button>
            <button class="icon-sm" type="button" data-world="open" title="${esc(t("mg.openFolder"))}" aria-label="${esc(t("mg.openFolder"))}">${ICONS.folder}</button>
          </span>
        </div>`;
      })
      .join("");
  };
  const loadWorlds = async () => {
    const box = $("mgWorldList");
    if (!G.worlds.length) box.innerHTML = '<div class="skeleton"></div><div class="skeleton"></div>';
    try {
      G.worlds = await invoke("instance_worlds", { instanceId: id });
    } catch (error) {
      G.worlds = [];
      setIsland("error", errHuman(error));
    }
    await settled();
    renderWorlds(true);
  };
  $("mgWorldList").addEventListener("click", async (event) => {
    const button = event.target.closest("[data-world]");
    const row = event.target.closest(".world-row");
    if (!button || !row || button.disabled) return;
    const folder = row.dataset.folder;
    if (button.dataset.world === "open") {
      invoke("open_world_folder", { instanceId: id, folder }).catch((error) => setIsland("error", errHuman(error)));
      return;
    }
    setLoading(button, true);
    setIsland("busy", t("mg.backingUp", { name: folder }));
    try {
      const report = await invoke("backup_world", { instanceId: id, folder });
      setIsland("ok", t("mg.backupDone", { name: folder, size: formatSize(report.size_bytes) }));
    } catch (error) {
      setIsland("error", errHuman(error));
    } finally {
      if (button.isConnected) setLoading(button, false);
    }
  });

  /* ───────── скріншоти ───────── */

  const thumbs = pool(THUMB_PARALLEL);
  let observer = null;
  const paintThumb = (tile, url) => {
    const box = tile.querySelector(".shot-img");
    if (box && !box.firstChild) box.innerHTML = `<img src="${esc(url)}" alt="" draggable="false">`;
    tile.classList.add("ready");
  };
  const requestThumb = (tile) => {
    const name = tile.dataset.name;
    if (G.thumbs.has(name)) return paintThumb(tile, G.thumbs.get(name));
    thumbs(async () => {
      if (!live() || !tile.isConnected) return;
      try {
        const url = await invoke("screenshot_thumb", { instanceId: id, name });
        G.thumbs.set(name, url);
        if (tile.isConnected) paintThumb(tile, url);
      } catch {
        tile.classList.add("broken");
      }
    });
  };
  const renderShots = () => {
    const box = $("mgShots");
    if (!box || !live()) return;
    const total = G.shots.reduce((sum, s) => sum + (s.size_bytes || 0), 0);
    $("mgShotHint").textContent = G.shots.length ? t("mg.shotCount", { n: G.shots.length, size: formatSize(total) }) : "";
    observer?.disconnect();
    if (!G.shots.length) {
      box.innerHTML = `<div class="empty small">${esc(t("mg.shotNone"))}</div>`;
      return;
    }
    box.innerHTML = G.shots
      .map(
        (shot, index) =>
          `<button class="shot enter" type="button" data-name="${esc(shot.name)}" data-i="${index}" style="--stagger-i:${waveIndex(index)}" title="${esc(shot.name)}"><span class="shot-img"></span><small>${esc(dateText(shot.modified))}</small></button>`
      )
      .join("");
    // Мініатюри — лише для видимих плиток (і трохи наперед).
    observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (!entry.isIntersecting) continue;
          observer.unobserve(entry.target);
          requestThumb(entry.target);
        }
      },
      { root: el.modalText.closest(".modal-card") || null, rootMargin: "200px" }
    );
    for (const tile of box.querySelectorAll(".shot")) observer.observe(tile);
  };
  const loadShots = async () => {
    try {
      G.shots = await invoke("instance_screenshots", { instanceId: id });
    } catch (error) {
      G.shots = [];
      setIsland("error", errHuman(error));
    }
    await settled();
    renderShots();
  };

  const closeViewer = () => {
    const node = G.viewer;
    if (!node) return;
    G.viewer = null;
    for (const child of sheetHost.children) if (child !== node) child.inert = false;
    dismiss(node, () => node.remove());
  };
  const openViewer = async (index) => {
    const shot = G.shots[index];
    if (!shot) return;
    let node = G.viewer;
    if (!node) {
      node = document.createElement("div");
      node.className = "shot-view";
      node.tabIndex = -1;
      node.setAttribute("role", "dialog");
      node.setAttribute("aria-modal", "true");
      node.innerHTML = `<div class="shot-view-card">
          <header class="shot-view-head"><b class="shot-view-name"></b><small class="shot-view-meta"></small>
            <span class="shot-view-actions">
              <button class="btn btn-ghost btn-sm" type="button" data-view="copy">${ICONS.copy}<span>${esc(t("mg.copyImage"))}</span></button>
              <button class="btn btn-ghost btn-sm" type="button" data-view="folder">${ICONS.folder}<span>${esc(t("mg.openFolder"))}</span></button>
              <button class="icon-sm" type="button" data-view="close" aria-label="${esc(t("common.close"))}">${ICONS.close}</button>
            </span></header>
          <div class="shot-view-stage"><button class="shot-nav prev" type="button" data-view="prev" aria-label="${esc(t("mg.prev"))}">${ICONS.prev}</button><div class="shot-view-img"><span class="spinner"></span></div><button class="shot-nav next" type="button" data-view="next" aria-label="${esc(t("mg.next"))}">${ICONS.next}</button></div>
        </div>`;
      node.addEventListener("click", async (event) => {
        if (event.target === node) return closeViewer();
        const button = event.target.closest("[data-view]");
        if (!button) return;
        const act = button.dataset.view;
        const current = Number(node.dataset.i);
        if (act === "close") closeViewer();
        else if (act === "prev") openViewer((current - 1 + G.shots.length) % G.shots.length);
        else if (act === "next") openViewer((current + 1) % G.shots.length);
        else if (act === "folder") openFolder("screenshots");
        else if (act === "copy") {
          const url = node.dataset.url;
          if (!url) return;
          try {
            await copyImage(url);
            setIsland("ok", t("mg.copied"));
          } catch (error) {
            setIsland("error", t("mg.copyFailed") + " " + errHuman(error));
          }
        }
      });
      node.addEventListener("keydown", (event) => {
        if (event.key === "Escape") {
          event.stopPropagation();
          closeViewer();
        } else if (event.key === "ArrowLeft") openViewer((Number(node.dataset.i) - 1 + G.shots.length) % G.shots.length);
        else if (event.key === "ArrowRight") openViewer((Number(node.dataset.i) + 1) % G.shots.length);
      });
      holdMotion(MOTION.modal);
      for (const child of sheetHost.children) child.inert = true;
      sheetHost.append(node);
      G.viewer = node;
      node.focus();
    }
    node.dataset.i = String(index);
    node.dataset.url = "";
    node.querySelector(".shot-view-name").textContent = shot.name;
    node.querySelector(".shot-view-meta").textContent = dateText(shot.modified) + " · " + formatSize(shot.size_bytes);
    const stage = node.querySelector(".shot-view-img");
    const thumb = G.thumbs.get(shot.name);
    stage.innerHTML = thumb ? `<img class="blurred" src="${esc(thumb)}" alt="">` : '<span class="spinner"></span>';
    try {
      const url = await invoke("screenshot_full", { instanceId: id, name: shot.name });
      if (G.viewer !== node || node.dataset.i !== String(index)) return;
      node.dataset.url = url;
      stage.innerHTML = `<img src="${esc(url)}" alt="${esc(shot.name)}" draggable="false">`;
    } catch (error) {
      if (G.viewer === node) stage.innerHTML = `<div class="empty small">${esc(errHuman(error))}</div>`;
    }
  };
  $("mgShots").addEventListener("click", (event) => {
    const tile = event.target.closest(".shot");
    if (tile) openViewer(Number(tile.dataset.i));
  });

  /* ───────── консоль гри ───────── */

  const conBody = $("conBody");
  const visibleLine = (line) => (G.level === "all" || line.level === G.level) && (!G.query || line.lower.includes(G.query));
  const lineHtml = (line) => `<div class="con-line lv-${line.level}">${esc(line.text)}</div>`;
  const renderConsole = () => {
    const shown = G.lines.filter(visibleLine);
    conBody.innerHTML = shown.length ? shown.map(lineHtml).join("") : `<div class="con-empty">${esc(t(G.lines.length ? "con.noMatch" : "con.empty"))}</div>`;
    $("conCount").textContent = G.lines.length ? t("con.count", { shown: shown.length, n: G.lines.length }) : "";
    if (G.auto) conBody.scrollTop = conBody.scrollHeight;
  };
  const renderConState = () => {
    const state = $("conState");
    state.dataset.state = G.running ? "on" : "off";
    state.querySelector("span").textContent = t(G.running ? "con.live" : "con.idle");
  };
  const appendText = (text) => {
    if (!text) return;
    const fresh = [];
    let previous = G.lines.at(-1)?.level || "info";
    for (const raw of text.split("\n")) {
      const line = raw.replace(/\r$/, "");
      if (!line) continue;
      const level = lineLevel(line, previous);
      previous = level;
      fresh.push({ text: line, lower: line.toLowerCase(), level });
    }
    G.lines.push(...fresh);
    const overflow = G.lines.length - MAX_LINES;
    if (overflow > 0) {
      G.lines.splice(0, overflow);
      renderConsole();
      return;
    }
    conBody.querySelector(".con-empty")?.remove();
    const matched = fresh.filter(visibleLine);
    if (matched.length) conBody.insertAdjacentHTML("beforeend", matched.map(lineHtml).join(""));
    $("conCount").textContent = t("con.count", { shown: conBody.childElementCount, n: G.lines.length });
    if (G.auto) conBody.scrollTop = conBody.scrollHeight;
  };
  const pollConsole = async () => {
    clearTimeout(G.pollTimer);
    G.pollTimer = 0;
    if (!live() || G.tab !== "console") return;
    if (!dormant()) {
      try {
        const chunk = await invoke("game_log", { instanceId: id, offset: G.offset });
        if (!live() || G.tab !== "console") return;
        if (chunk.reset) {
          G.lines = [];
          renderConsole();
        }
        G.offset = chunk.offset;
        if (G.running !== chunk.running) {
          G.running = chunk.running;
          renderConState();
        }
        appendText(chunk.text);
      } catch (error) {
        $("conState").querySelector("span").textContent = errHuman(error);
      }
    }
    // Гра запущена — оновлення двічі на секунду; інакше рідше (раптом гру запустять).
    G.pollTimer = setTimeout(pollConsole, G.running ? 500 : 2000);
  };
  const startConsole = () => {
    renderConState();
    if (!G.pollTimer) pollConsole();
  };
  const stopConsole = () => {
    clearTimeout(G.pollTimer);
    G.pollTimer = 0;
  };
  const markLevel = () => {
    for (const button of $("conLevel").querySelectorAll("[data-level]")) {
      const on = button.dataset.level === G.level;
      button.classList.toggle("on", on);
      button.setAttribute("aria-checked", String(on));
    }
  };
  $("conLevel").addEventListener("click", (event) => {
    const button = event.target.closest("[data-level]");
    if (!button || button.dataset.level === G.level) return;
    G.level = button.dataset.level;
    markLevel();
    renderConsole();
  });
  let queryTimer = 0;
  $("conQuery").addEventListener("input", (event) => {
    clearTimeout(queryTimer);
    queryTimer = setTimeout(() => {
      G.query = event.target.value.trim().toLowerCase();
      renderConsole();
    }, 150);
  });
  $("conAuto").addEventListener("change", (event) => {
    G.auto = event.target.checked;
    if (G.auto) conBody.scrollTop = conBody.scrollHeight;
  });
  // Прокрутили вгору — автоскрол вимикається, донизу — вмикається знову.
  conBody.addEventListener("scroll", () => {
    const bottom = conBody.scrollHeight - conBody.scrollTop - conBody.clientHeight < 24;
    if (bottom !== G.auto) {
      G.auto = bottom;
      $("conAuto").checked = bottom;
    }
  });
  $("conCopy").addEventListener("click", async () => {
    const text = G.lines.filter(visibleLine).map((l) => l.text).join("\n");
    if (!text) return;
    setIsland((await copyText(text)) ? "ok" : "error", t("con.copied"));
  });
  $("conSave").addEventListener("click", async () => {
    try {
      const path = await invoke("save_game_log", { instanceId: id });
      if (path) setIsland("ok", t("con.saved"));
    } catch (error) {
      setIsland("error", errHuman(error));
    }
  });
  $("conClear").addEventListener("click", () => {
    G.lines = [];
    renderConsole();
  });

  /* ───────── папки й очищення ───────── */

  const renderClean = () => {
    const go = $("clGo");
    const lock = running();
    go.disabled = lock || Boolean(S.busy);
    $("clHint").textContent = lock ? t("mg.cleanRunning") : G.cleanArmed ? t("mg.cleanConfirm") : "";
    go.querySelector(".btn-text").textContent = t(G.cleanArmed ? "mg.cleanSure" : "mg.cleanGo");
  };
  $("clGo").addEventListener("click", async (event) => {
    const button = event.currentTarget;
    const cache = $("clCache").checked;
    const configs = $("clConfigs").checked;
    const options = $("clOptions").checked;
    if (!cache && !configs && !options) {
      $("clHint").textContent = t("mg.cleanPick");
      return;
    }
    // Двокрокове підтвердження прямо в картці (друге модальне вікно закрило б це).
    if (!G.cleanArmed) {
      G.cleanArmed = setTimeout(() => {
        G.cleanArmed = 0;
        if (live()) renderClean();
      }, 5000);
      renderClean();
      return;
    }
    clearTimeout(G.cleanArmed);
    G.cleanArmed = 0;
    setLoading(button, true);
    try {
      const report = await invoke("clean_instance", { instanceId: id, cache, configs, options });
      setIsland("ok", t("mg.cleaned", { n: report.removed, size: formatSize(report.freed_bytes) }));
    } catch (error) {
      setIsland("error", errHuman(error));
    } finally {
      if (button.isConnected) {
        setLoading(button, false);
        renderClean();
      }
    }
  });

  /* ───────── події ───────── */

  $("mgTabs").addEventListener("click", (event) => {
    const button = event.target.closest("[data-mg]");
    if (button && button.dataset.mg !== G.tab) showTab(button.dataset.mg);
  });
  root.addEventListener("click", (event) => {
    const folder = event.target.closest("[data-folder]");
    if (folder && !folder.closest(".world-row")) openFolder(folder.dataset.folder);
  });
  root.addEventListener(
    "error",
    (event) => {
      if (event.target.matches?.("img.mg-ico")) event.target.outerHTML = `<span class="mg-ico mg-ico-empty" aria-hidden="true">${ICONS.server}</span>`;
    },
    true
  );
  // Гра запустилась / закрилась, поки вікно відкрите — кнопки й підказки оновлюються.
  const onGameState = () => {
    if (!live()) return;
    if (G.tab === "servers") renderServers();
    else if (G.tab === "worlds") renderWorlds();
    else if (G.tab === "folders") renderClean();
  };
  document.addEventListener("game:state", onGameState);

  markLevel();
  showTab(G.tab);
  await choice;
  stopConsole();
  observer?.disconnect();
  clearTimeout(G.cleanArmed);
  document.removeEventListener("game:state", onGameState);
  if (G.viewer) {
    G.viewer.remove();
    G.viewer = null;
    for (const child of sheetHost.children) child.inert = false;
  }
}
