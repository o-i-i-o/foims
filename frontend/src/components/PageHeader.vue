<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { useRoute } from "vue-router";
import { NAV_ITEMS } from "../router";
import { activeSectionTabs } from "../composables/useSubTabs";
import { SECTION_SUB_TABS } from "../config/subNavigation";

const { t } = useI18n();
const route = useRoute();

const parentTitle = computed(() => {
  const item = NAV_ITEMS.find((entry) => entry.name === route.name);
  return item ? t(item.title) : "";
});

const childTitle = computed(() => {
  const name = String(route.name ?? "");
  const tab = activeSectionTabs[name];
  return SECTION_SUB_TABS[name]?.find((entry) => entry.id === tab)?.titleKey ?? "";
});

const breadcrumb = computed(() => {
  const items = [t("nav.home")];
  if (parentTitle.value) {
    items.push(parentTitle.value);
  }
  if (childTitle.value) {
    items.push(t(childTitle.value));
  }
  return items;
});
</script>

<template>
  <header class="page-header">
    <nav class="breadcrumb" :aria-label="t('nav.breadcrumb')">
      <span v-for="(item, index) in breadcrumb" :key="`${item}-${index}`">{{ item }}</span>
    </nav>
    <div id="page-header-actions" class="page-actions" aria-live="polite"></div>
  </header>
</template>
