/* Synchronous first-paint theme bootstrap; keep dependency-free and CSP-compatible. */
(() => {
  let theme = null;
  let wallpaper = true;
  try {
    const saved = localStorage.getItem("foims-theme");
    theme = saved === "light" || saved === "dark" ? saved : null;
    wallpaper = localStorage.getItem("foims-wallpaper") !== "0";
  } catch {
    // Storage can be disabled; fall back to the system appearance.
  }
  if (!theme) {
    theme = window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }
  document.documentElement.dataset.theme = theme;
  document.documentElement.dataset.wallpaper = wallpaper ? "visible" : "hidden";
})();
