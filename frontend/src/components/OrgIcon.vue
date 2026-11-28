<script setup lang="ts">
/**
 * 组织节点图标渲染：
 * 已知 key 渲染带语义配色的 SVG（结构化形状，避免 v-html）；
 * 空值或未知 key 统一用默认图标。
 */
import { computed } from "vue";
import { DEFAULT_ORG_ICON, ORG_ICONS, ORG_ICON_COLORS } from "../config/orgConfig";
import type { OrgIconShape } from "../config/orgConfig";

const props = withDefaults(
  defineProps<{
    icon?: string;
  }>(),
  { icon: "" }
);

// 已知 key → 对应形状；空值或未知 key 回退默认图标
const shapes = computed<OrgIconShape[] | null>(
  () => ORG_ICONS[props.icon] ?? ORG_ICONS[DEFAULT_ORG_ICON] ?? null
);

const color = computed(
  () => ORG_ICON_COLORS[props.icon] || ORG_ICON_COLORS[DEFAULT_ORG_ICON]
);
</script>

<template>
  <span v-if="shapes" class="org-icon" :style="{ color }" aria-hidden="true">
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="1.8"
      stroke-linecap="round"
      stroke-linejoin="round"
    >
      <component :is="shape.tag" v-for="(shape, index) in shapes" :key="index" v-bind="shape.attrs" />
    </svg>
  </span>
</template>

<style scoped>
.org-icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  line-height: 1;
}

.org-icon svg {
  width: 100%;
  height: 100%;
}
</style>
