const tauri = window.__TAURI__;
export const invoke = tauri.core.invoke;
export const listen = tauri.event.listen;

const inFlight = new Set();

/** Захист від подвійних кліків: доки дія з цим ключем триває, повторний виклик ігнорується. */
export async function once(key, action) {
  if (inFlight.has(key)) return undefined;
  inFlight.add(key);
  try {
    return await action();
  } finally {
    inFlight.delete(key);
  }
}

function isPending(key) {
  return inFlight.has(key);
}
