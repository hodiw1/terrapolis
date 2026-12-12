/* ═══════════════════════════ КЕШ СКІНІВ (IndexedDB) ═══════════════════════════ */

// Декодовані скіни й аватари голів 8×8 живуть у IndexedDB WebView2: вкладки «Акаунт» і «Друзі»
// та верхня панель показують їх миттєво з диска — без IPC-запиту й мережі. Свіжість перевіряється
// у фоні (stale-while-revalidate), тож змінений скін замінює кешований без затримки інтерфейсу.

const DB_NAME = "terrapolis-skins";
const STORE = "skins";
const VERSION = 1;
/** Скіни друзів за ніком: стільки часу запис вважається свіжим (далі — фонове оновлення). */
export const NICK_TTL_MS = 12 * 60 * 60 * 1000;

let dbPromise = null;

function openDb() {
  if (dbPromise) return dbPromise;
  dbPromise = new Promise((resolve) => {
    if (!globalThis.indexedDB) return resolve(null);
    let request;
    try {
      request = indexedDB.open(DB_NAME, VERSION);
    } catch {
      return resolve(null);
    }
    request.onupgradeneeded = () => {
      const db = request.result;
      if (!db.objectStoreNames.contains(STORE)) db.createObjectStore(STORE, { keyPath: "key" });
    };
    request.onsuccess = () => resolve(request.result);
    // Кеш — лише прискорення: без IndexedDB усе працює як раніше.
    request.onerror = () => resolve(null);
    request.onblocked = () => resolve(null);
  });
  return dbPromise;
}

function run(mode, action) {
  return openDb().then(
    (db) =>
      new Promise((resolve) => {
        if (!db) return resolve(null);
        try {
          const tx = db.transaction(STORE, mode);
          const request = action(tx.objectStore(STORE));
          tx.oncomplete = () => resolve(request?.result ?? null);
          tx.onerror = tx.onabort = () => resolve(null);
        } catch {
          resolve(null);
        }
      })
  );
}

/** { key, png: Blob, head: Blob, sig, at } або null. */
export function getCached(key) {
  return run("readonly", (store) => store.get(key));
}

export function dropCached(key) {
  return run("readwrite", (store) => store.delete(key));
}

/** Короткий підпис вмісту PNG — щоб помітити, що скін на диску змінився. */
export function signature(bytes) {
  let hash = 2166136261;
  for (let i = 0; i < bytes.length; i++) {
    hash ^= bytes[i];
    hash = Math.imul(hash, 16777619);
  }
  return bytes.length + ":" + (hash >>> 0).toString(16);
}

/** Голова 8×8 (обличчя + шар шолома) зі скіна — крихітний PNG для аватарів. */
async function headBlob(bitmap) {
  const k = bitmap.width / 64;
  const canvas = new OffscreenCanvas(8, 8);
  const ctx = canvas.getContext("2d");
  ctx.imageSmoothingEnabled = false;
  ctx.drawImage(bitmap, 8 * k, 8 * k, 8 * k, 8 * k, 0, 0, 8, 8);
  ctx.drawImage(bitmap, 40 * k, 8 * k, 8 * k, 8 * k, 0, 0, 8, 8);
  return canvas.convertToBlob({ type: "image/png" });
}

/** Зберігає скін (байти PNG) і його голову. Повертає декодований скін. */
export async function putCached(key, bytes) {
  const png = new Blob([bytes], { type: "image/png" });
  const bitmap = await createImageBitmap(png);
  let head = null;
  try {
    head = await headBlob(bitmap);
  } catch {
    /* без OffscreenCanvas — лише сам скін */
  }
  await run("readwrite", (store) => store.put({ key, png, head, sig: signature(bytes), at: Date.now() }));
  return bitmap;
}

/** «Скіна немає» теж кешується (на TTL), щоб не питати Rust/мережу щоразу. */
export function putMissing(key) {
  return run("readwrite", (store) => store.put({ key, png: null, head: null, sig: "", at: Date.now() }));
}
