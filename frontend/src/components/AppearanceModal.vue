<script setup lang="ts">
/**
 * 个性化设置：界面风格、明暗模式与壁纸开关。
 * 选择经 useTheme 立即写入文档和 localStorage，不经过后端或额外保存步骤。
 */
import { useI18n } from "vue-i18n";
import ModalShell from "./ModalShell.vue";
import NavIcon from "./NavIcon.vue";
import { useTheme, type AppearanceStyle, type ThemeMode } from "../composables/useTheme";

defineEmits<{ close: [] }>();

const { t } = useI18n();
const {
  theme,
  appearanceStyle,
  wallpaperVisible,
  setTheme,
  setAppearanceStyle,
  setWallpaperVisible
} = useTheme();

const STYLE_OPTIONS: Array<{
  value: AppearanceStyle;
  titleKey: string;
  descriptionKey: string;
}> = [
  {
    value: "glass",
    titleKey: "appearance.glass",
    descriptionKey: "appearance.glass_description"
  },
  {
    value: "simple",
    titleKey: "appearance.simple",
    descriptionKey: "appearance.simple_description"
  }
];

const MODE_OPTIONS: Array<{ value: ThemeMode; labelKey: string; icon: string }> = [
  { value: "light", labelKey: "appearance.light", icon: "sun" },
  { value: "dark", labelKey: "appearance.dark", icon: "moon" }
];
</script>

<template>
  <ModalShell
    size="sm"
    :title="t('appearance.title')"
    @close="$emit('close')"
  >
    <div class="appearance-settings">
      <p class="appearance-description">{{ t("appearance.description") }}</p>

      <fieldset class="appearance-section">
        <legend class="appearance-section-title">{{ t("appearance.style") }}</legend>
        <div class="appearance-style-grid">
          <button
            v-for="option in STYLE_OPTIONS"
            :key="option.value"
            type="button"
            class="appearance-style-option"
            :class="{ selected: appearanceStyle === option.value }"
            :aria-pressed="appearanceStyle === option.value"
            @click="setAppearanceStyle(option.value)"
          >
            <span class="appearance-preview" :class="`preview-${option.value}`" aria-hidden="true">
              <span class="preview-sidebar"></span>
              <span class="preview-content">
                <span class="preview-toolbar"></span>
                <span class="preview-card"></span>
                <span class="preview-card preview-card-short"></span>
              </span>
              <span class="preview-check">
                <NavIcon name="check" />
              </span>
            </span>
            <span class="appearance-option-copy">
              <span class="appearance-option-title">{{ t(option.titleKey) }}</span>
              <span class="appearance-option-description">{{ t(option.descriptionKey) }}</span>
            </span>
          </button>
        </div>
      </fieldset>

      <fieldset class="appearance-section">
        <legend class="appearance-section-title">{{ t("appearance.mode") }}</legend>
        <div class="appearance-mode-switch" role="group" :aria-label="t('appearance.mode')">
          <button
            v-for="option in MODE_OPTIONS"
            :key="option.value"
            type="button"
            class="appearance-mode-option"
            :class="{ selected: theme === option.value }"
            :aria-pressed="theme === option.value"
            @click="setTheme(option.value)"
          >
            <NavIcon :name="option.icon" />
            {{ t(option.labelKey) }}
          </button>
        </div>
      </fieldset>

      <div class="appearance-wallpaper-row">
        <span class="appearance-wallpaper-icon" aria-hidden="true">
          <NavIcon name="wallpaper" />
        </span>
        <span class="appearance-option-copy">
          <span class="appearance-option-title">{{ t("appearance.wallpaper") }}</span>
          <span class="appearance-option-description">{{ t("appearance.wallpaper_description") }}</span>
        </span>
        <button
          type="button"
          class="appearance-switch"
          role="switch"
          :aria-checked="wallpaperVisible"
          :aria-label="t('appearance.wallpaper')"
          @click="setWallpaperVisible(!wallpaperVisible)"
        >
          <span class="appearance-switch-thumb" aria-hidden="true"></span>
        </button>
      </div>

      <p class="appearance-storage-note">{{ t("appearance.stored_locally") }}</p>
    </div>

    <template #footer>
      <button type="button" class="btn btn-primary" @click="$emit('close')">
        {{ t("common.close") }}
      </button>
    </template>
  </ModalShell>
</template>

<style scoped>
.appearance-settings {
  display: flex;
  flex-direction: column;
  gap: 1.25rem;
}

.appearance-description,
.appearance-option-description,
.appearance-storage-note {
  color: var(--color-text-muted);
  font-size: 0.8125rem;
  line-height: 1.55;
}

.appearance-description {
  margin: -0.25rem 0 0.15rem;
}

.appearance-section {
  min-width: 0;
  border: 0;
}

.appearance-section-title {
  margin-bottom: 0.65rem;
  color: var(--color-text);
  font-size: 0.875rem;
  font-weight: 600;
}

.appearance-style-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 0.75rem;
}

.appearance-style-option {
  display: flex;
  min-width: 0;
  flex-direction: column;
  gap: 0.65rem;
  padding: 0.65rem;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-lg);
  background: var(--color-bg-white);
  color: var(--color-text);
  text-align: left;
  cursor: pointer;
  transition:
    border-color var(--transition-fast),
    background-color var(--transition-fast),
    box-shadow var(--transition-fast);
}

.appearance-style-option:hover {
  border-color: var(--color-border-dark);
  background: var(--color-background-hover);
}

.appearance-style-option.selected {
  border-color: var(--color-primary);
  box-shadow: 0 0 0 2px var(--color-primary-element-light);
}

.appearance-preview {
  position: relative;
  display: flex;
  width: 100%;
  height: 92px;
  overflow: hidden;
  border: 1px solid var(--color-border-light);
  border-radius: var(--radius-md);
  background: var(--color-bg);
}

.preview-sidebar {
  width: 24%;
  border-right: 1px solid var(--color-border-light);
  background: var(--glass-surface);
}

.preview-content {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 6px;
  padding: 9px;
  background: var(--glass-surface-soft);
}

.preview-toolbar {
  width: 52%;
  height: 6px;
  border-radius: 3px;
  background: var(--color-border-maxcontrast);
  opacity: 0.55;
}

.preview-card {
  flex: 1;
  border: 1px solid var(--glass-border);
  border-radius: 5px;
  background: var(--glass-card);
  box-shadow: var(--shadow-sm);
}

.preview-card-short {
  flex: 0 0 24px;
}

.preview-simple .preview-sidebar,
.preview-simple .preview-content,
.preview-simple .preview-card {
  border-color: var(--color-border);
  box-shadow: none;
}

.preview-simple .preview-content {
  background: var(--color-bg-secondary);
}

.preview-check {
  position: absolute;
  top: 6px;
  right: 6px;
  display: none;
  width: 20px;
  height: 20px;
  place-items: center;
  border-radius: 50%;
  background: var(--color-primary);
  color: var(--color-text-on-accent);
}

.preview-check svg {
  width: 13px;
  height: 13px;
}

.selected .preview-check {
  display: grid;
}

.appearance-option-copy {
  display: flex;
  min-width: 0;
  flex-direction: column;
  gap: 0.15rem;
}

.appearance-option-title {
  color: var(--color-text);
  font-size: 0.875rem;
  font-weight: 600;
}

.appearance-option-description {
  font-size: 0.75rem;
}

.appearance-mode-switch {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 4px;
  padding: 4px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-md);
  background: var(--color-bg-secondary);
}

.appearance-mode-option {
  display: inline-flex;
  height: 34px;
  align-items: center;
  justify-content: center;
  gap: 0.4rem;
  border: 0;
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--color-text-muted);
  cursor: pointer;
  transition:
    background-color var(--transition-fast),
    color var(--transition-fast);
}

.appearance-mode-option svg {
  width: 16px;
  height: 16px;
}

.appearance-mode-option.selected {
  background: var(--color-bg-white);
  color: var(--color-text);
  box-shadow: var(--shadow-sm);
  font-weight: 600;
}

.appearance-wallpaper-row {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  padding-top: 0.15rem;
}

.appearance-wallpaper-icon {
  display: grid;
  width: 34px;
  height: 34px;
  flex: 0 0 34px;
  place-items: center;
  border-radius: var(--radius-md);
  background: var(--color-bg-secondary);
  color: var(--color-text-secondary);
}

.appearance-wallpaper-icon svg {
  width: 18px;
  height: 18px;
}

.appearance-wallpaper-row .appearance-option-copy {
  flex: 1;
}

.appearance-switch {
  position: relative;
  width: 42px;
  height: 24px;
  flex: 0 0 42px;
  padding: 0;
  border: 1px solid var(--color-border-dark);
  border-radius: 999px;
  background: var(--color-background-darker);
  cursor: pointer;
  transition: background-color var(--transition-fast);
}

.appearance-switch-thumb {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 18px;
  height: 18px;
  border-radius: 50%;
  background: var(--color-text-on-accent);
  box-shadow: 0 1px 3px rgb(30 40 14 / 20%);
  transition: transform var(--transition-fast);
}

.appearance-switch[aria-checked="true"] {
  border-color: var(--color-primary);
  background: var(--color-primary);
}

.appearance-switch[aria-checked="true"] .appearance-switch-thumb {
  transform: translateX(18px);
}

.appearance-storage-note {
  padding-top: 0.75rem;
  border-top: 1px solid var(--color-border-light);
}

@media (width <= 480px) {
  .appearance-style-grid {
    grid-template-columns: 1fr;
  }

  .appearance-preview {
    height: 76px;
  }
}
</style>
