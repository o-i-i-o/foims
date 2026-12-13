import { computed, ref } from "vue";

export type ThemeMode = "light" | "dark";
export type AppearanceStyle = "glass" | "simple";

const THEME_KEY = "foims-theme";
const STYLE_KEY = "foims-appearance";
const WALLPAPER_KEY = "foims-wallpaper";

function readStoredTheme(): ThemeMode | null {
  try {
    const value = localStorage.getItem(THEME_KEY);
    return value === "light" || value === "dark" ? value : null;
  } catch {
    return null;
  }
}

function systemTheme(): ThemeMode {
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

function readWallpaper(): boolean {
  try {
    return localStorage.getItem(WALLPAPER_KEY) !== "0";
  } catch {
    return true;
  }
}

function readAppearanceStyle(): AppearanceStyle {
  try {
    return localStorage.getItem(STYLE_KEY) === "simple" ? "simple" : "glass";
  } catch {
    return "glass";
  }
}

const storedTheme = ref<ThemeMode | null>(readStoredTheme());
const resolvedTheme = ref<ThemeMode>(storedTheme.value ?? systemTheme());
const appearanceStyle = ref<AppearanceStyle>(readAppearanceStyle());
const wallpaperVisible = ref(readWallpaper());

function applyAppearance(): void {
  document.documentElement.dataset.theme = resolvedTheme.value;
  document.documentElement.dataset.appearance = appearanceStyle.value;
  document.body.classList.toggle("no-wallpaper", !wallpaperVisible.value);
  document.documentElement.dataset.wallpaper = wallpaperVisible.value ? "visible" : "hidden";
}

export function initTheme(): void {
  applyAppearance();
  window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", (event) => {
    if (storedTheme.value === null) {
      resolvedTheme.value = event.matches ? "dark" : "light";
      applyAppearance();
    }
  });
}

export function useTheme() {
  const isDark = computed(() => resolvedTheme.value === "dark");

  function setTheme(mode: ThemeMode): void {
    storedTheme.value = mode;
    resolvedTheme.value = mode;
    try {
      localStorage.setItem(THEME_KEY, mode);
    } catch {
      // 存储被禁用时仅在当前文档保留选择
    }
    applyAppearance();
  }

  function toggleTheme(): void {
    setTheme(isDark.value ? "light" : "dark");
  }

  function toggleWallpaper(): void {
    setWallpaperVisible(!wallpaperVisible.value);
  }

  function setWallpaperVisible(visible: boolean): void {
    wallpaperVisible.value = visible;
    try {
      localStorage.setItem(WALLPAPER_KEY, visible ? "1" : "0");
    } catch {
      // 存储被禁用时仅在当前文档保留选择
    }
    applyAppearance();
  }

  function setAppearanceStyle(style: AppearanceStyle): void {
    appearanceStyle.value = style;
    try {
      localStorage.setItem(STYLE_KEY, style);
    } catch {
      // 存储被禁用时仅在当前文档保留选择
    }
    applyAppearance();
  }

  return {
    theme: resolvedTheme,
    isDark,
    appearanceStyle,
    wallpaperVisible,
    setTheme,
    setAppearanceStyle,
    setWallpaperVisible,
    toggleTheme,
    toggleWallpaper
  };
}
