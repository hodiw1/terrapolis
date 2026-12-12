import { renderAccountPop, renderPresenceDot } from "./account.js";
import { invoke } from "./api.js";
import { el } from "./dom.js";
import { NICK_TTL_MS, dropCached, getCached, putCached, putMissing, signature } from "./skincache.js";
import { S, activeProfile } from "./state.js";

/* ═══════════════════════════ СКІНИ ═══════════════════════════ */

/** Декодовані скіни кешуються; один запит на профіль, навіть якщо його чекають кілька місць. */
const skinJobs = new Map();

/** Свіжий скін з диска (IPC) → IndexedDB. Повертає декодований скін або null. */
async function fetchOwnSkin(id) {
  try {
    const bytes = await invoke("get_skin", { profileId: id });
    if (bytes && bytes.length) return await putCached("p:" + id, new Uint8Array(bytes));
  } catch {
    /* пошкоджений файл — стандартний персонаж */
  }
  return null;
}

/**
 * Скін ігрового ніка: спершу з IndexedDB (миттєво, без IPC), а звірка з файлом на диску — у фоні.
 * Якщо скін на диску інший (замінили на іншому екрані / вручну), кеш і голови оновлюються.
 */
export function loadSkin(profile) {
  if (!profile?.has_skin) return Promise.resolve(null);
  const id = profile.id;
  let job = skinJobs.get(id);
  if (!job) {
    job = (async () => {
      const cached = await getCached("p:" + id);
      if (cached?.png) {
        try {
          const bitmap = await createImageBitmap(cached.png);
          revalidateOwn(id, cached.sig);
          return bitmap;
        } catch {
          /* пошкоджений запис — читаємо з диска */
        }
      }
      return fetchOwnSkin(id);
    })();
    skinJobs.set(id, job);
  }
  return job;
}

function revalidateOwn(id, sig) {
  invoke("get_skin", { profileId: id })
    .then(async (bytes) => {
      if (!bytes?.length) {
        await dropCached("p:" + id);
        return;
      }
      const data = new Uint8Array(bytes);
      if (signature(data) === sig) return;
      skinJobs.set(id, putCached("p:" + id, data).catch(() => null));
      renderHeads();
      document.dispatchEvent(new CustomEvent("skins:changed", { detail: { id } }));
    })
    .catch(() => {});
}

export function forgetSkin(id) {
  skinJobs.delete(id);
  dropCached("p:" + id);
  document.dispatchEvent(new CustomEvent("skins:changed", { detail: { id } }));
}

/** Голови гравців за ніком (друзі в грі): декодований аватар 8×8 або скін, з IndexedDB → Rust-кеш → Ely.by. */
const nickJobs = new Map();

export function loadNickHead(nickname) {
  const nick = String(nickname || "").trim();
  if (!/^[A-Za-z0-9_]{3,16}$/.test(nick)) return Promise.resolve(null);
  const key = "n:" + nick.toLowerCase();
  let job = nickJobs.get(key);
  if (!job) {
    job = (async () => {
      const cached = await getCached(key);
      const fresh = cached && Date.now() - cached.at < NICK_TTL_MS;
      if (cached && fresh) return cached.head ? createImageBitmap(cached.head).catch(() => null) : null;
      try {
        const bytes = await invoke("nickname_skin", { nickname: nick });
        if (!bytes?.length) {
          await putMissing(key);
          return null;
        }
        await putCached(key, new Uint8Array(bytes));
        const stored = await getCached(key);
        return stored?.head ? await createImageBitmap(stored.head) : null;
      } catch {
        // Без мережі — хоча б застарілий аватар.
        return cached?.head ? createImageBitmap(cached.head).catch(() => null) : null;
      }
    })();
    nickJobs.set(key, job);
  }
  return job;
}
function crispCanvas(canvas, cssSize) {
  const ratio = window.devicePixelRatio || 1;
  const size = Math.max(8, Math.round((cssSize * ratio) / 8) * 8);
  if (canvas.width !== size) {
    canvas.width = size;
    canvas.height = size;
  }
  const ctx = canvas.getContext("2d");
  ctx.imageSmoothingEnabled = false;
  return ctx;
}
/** Голова персонажа: обличчя 8×8 + шар шолома, без розмиття. */
export function drawHead(canvas, skin, nick, cssSize) {
  const ctx = crispCanvas(canvas, cssSize || canvas.clientWidth || 32);
  const size = canvas.width;
  ctx.clearRect(0, 0, size, size);
  // Готовий аватар 8×8 з кешу голів.
  if (skin && skin.width === 8) {
    ctx.drawImage(skin, 0, 0, size, size);
    return;
  }
  if (skin) {
    const k = skin.width / 64;
    ctx.drawImage(skin, 8 * k, 8 * k, 8 * k, 8 * k, 0, 0, size, size);
    ctx.drawImage(skin, 40 * k, 8 * k, 8 * k, 8 * k, 0, 0, size, size);
    return;
  }
  const gradient = ctx.createLinearGradient(0, 0, size, size);
  gradient.addColorStop(0, "#34d399");
  gradient.addColorStop(1, "#22b8cf");
  ctx.fillStyle = gradient;
  ctx.fillRect(0, 0, size, size);
  ctx.fillStyle = "#04130d";
  ctx.font = `800 ${Math.round(size * 0.5)}px "Segoe UI", system-ui, sans-serif`;
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.fillText((nick || "?").slice(0, 1).toUpperCase(), size / 2, size / 2 + size * 0.03);
}
export function isSlim(skin) {
  if (skin.height !== skin.width) return false;
  const k = skin.width / 64;
  // willReadFrequently: читання пікселів без зупинки GPU.
  const probe = new OffscreenCanvas(skin.width, skin.height).getContext("2d", { willReadFrequently: true });
  probe.drawImage(skin, 0, 0);
  const data = probe.getImageData(54 * k, 20 * k, 2 * k, 12 * k).data;
  for (let i = 3; i < data.length; i += 4) if (data[i] !== 0) return false;
  return true;
}
/** Фронтальний вигляд персонажа з розгортки скіна (64×64 або старий 64×32). */
export function drawBody(canvas, skin) {
  const ctx = canvas.getContext("2d");
  const W = canvas.width;
  const H = canvas.height;
  const u = W / 16;
  ctx.imageSmoothingEnabled = false;
  ctx.clearRect(0, 0, W, H);

  if (!skin) {
    const parts = [
      ["#2dd4bf", 4, 0, 8, 8],
      ["#155e75", 4, 8, 8, 12],
      ["#0f766e", 0, 8, 4, 12],
      ["#0f766e", 12, 8, 4, 12],
      ["#1e3a5f", 4, 20, 4, 12],
      ["#1e3a5f", 8, 20, 4, 12]
    ];
    for (const [color, x, y, w, h] of parts) {
      ctx.fillStyle = color;
      ctx.globalAlpha = 0.55;
      ctx.fillRect(x * u, y * u, w * u, h * u);
    }
    ctx.globalAlpha = 1;
    return;
  }

  const k = skin.width / 64;
  const modern = skin.height === skin.width;
  const arm = modern && isSlim(skin) ? 3 : 4;
  const part = (sx, sy, sw, sh, dx, dy, mirror) => {
    if (mirror) {
      ctx.save();
      ctx.translate((dx + sw) * u, dy * u);
      ctx.scale(-1, 1);
      ctx.drawImage(skin, sx * k, sy * k, sw * k, sh * k, 0, 0, sw * u, sh * u);
      ctx.restore();
    } else {
      ctx.drawImage(skin, sx * k, sy * k, sw * k, sh * k, dx * u, dy * u, sw * u, sh * u);
    }
  };
  const rightArmX = 4 - arm;
  // базовий шар
  part(8, 8, 8, 8, 4, 0);
  part(20, 20, 8, 12, 4, 8);
  part(44, 20, arm, 12, rightArmX, 8);
  part(4, 20, 4, 12, 4, 20);
  if (modern) {
    part(36, 52, arm, 12, 12, 8);
    part(20, 52, 4, 12, 8, 20);
  } else {
    part(44, 20, arm, 12, 12, 8, true);
    part(4, 20, 4, 12, 8, 20, true);
  }
  // другий шар (шолом, куртка, рукави, штани)
  part(40, 8, 8, 8, 4, 0);
  if (modern) {
    part(20, 36, 8, 12, 4, 8);
    part(44, 36, arm, 12, rightArmX, 8);
    part(52, 52, arm, 12, 12, 8);
    part(4, 36, 4, 12, 4, 20);
    part(4, 52, 4, 12, 8, 20);
  }
}
export async function renderHeads() {
  const profile = activeProfile();
  const skin = await loadSkin(profile);
  drawHead(el.topHead, skin, profile?.nickname, 32);
  el.topNick.textContent = profile ? profile.nickname : "—";
  el.topUser.textContent = S.account?.username ? "@" + S.account.username : "@—";
  renderPresenceDot();
  if (!el.accountPop.hidden) renderAccountPop();
}
