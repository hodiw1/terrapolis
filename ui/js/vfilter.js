import { storageGet, storageSet } from "./assets.js";

/* ═══════════════════════════ ВИДИМІСТЬ ВЕРСІЙ ═══════════════════════════ */

// Перемикачі у стилі TLauncher: «Релізи», «Снапшоти», «Старі Beta / Alpha», «Модифіковані».
// Діють у списку версій і завантажувачів під час створення збірки.

const KEY = "tp.versionFilter";
export const FILTER_KEYS = ["releases", "snapshots", "old", "modified"];
const DEFAULTS = { releases: true, snapshots: false, old: false, modified: true };

export function getVersionFilter() {
  const saved = storageGet(KEY);
  const filter = { ...DEFAULTS };
  if (saved && typeof saved === "object") for (const key of FILTER_KEYS) if (typeof saved[key] === "boolean") filter[key] = saved[key];
  // Без жодного типу версій список був би порожнім.
  if (!filter.releases && !filter.snapshots && !filter.old) filter.releases = true;
  return filter;
}

export function setVersionFilter(patch) {
  const next = { ...getVersionFilter(), ...patch };
  if (!next.releases && !next.snapshots && !next.old) next.releases = true;
  storageSet(KEY, next);
  return next;
}
