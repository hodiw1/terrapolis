/* Оформлення з минулого запуску — ще до стилів і першого кадру, не чекаючи відповіді Rust.
   Звичайний (не module) скрипт: блокує малювання, тож тема не блимає на старті. Копію пише
   theme.js; джерело правди — config.json, і після get_init_info вигляд звіряється з ним. */
(function () {
  try {
    document.documentElement.setAttribute("data-layout", "classic");
    var saved = JSON.parse(localStorage.getItem("terrapolis.look") || "null");
    if (!saved || saved.v !== 1) return;
    var root = document.documentElement;
    var scheme = saved.mode;
    if (scheme === "system") scheme = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
    if (scheme !== "light") scheme = "dark";
    root.setAttribute("data-scheme", scheme);
    Object.entries(saved.attrs || {}).forEach(function (entry) {
      if (/^[a-z-]+$/.test(entry[0]) && /^[a-z_]+$/.test(entry[1])) root.setAttribute("data-" + entry[0], entry[1]);
    });
    Object.entries((saved.vars || {})[scheme] || {}).forEach(function (entry) {
      if (/^--[a-z-]+$/.test(entry[0])) root.style.setProperty(entry[0], String(entry[1]));
    });
  } catch (error) {
    /* копії немає або її пошкоджено — лишається стандартний вигляд */
  }
})();
