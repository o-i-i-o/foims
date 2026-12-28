<script setup lang="ts">
/**
 * CSV 导入结果弹窗：按表展示新增/更新行数（系统数据管理与资源管理共用）。
 */
import { useI18n } from "vue-i18n";
import ModalShell from "./ModalShell.vue";
import type { ImportResultRow } from "../api/system";

defineProps<{ open: boolean; results: ImportResultRow[] }>();

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();
</script>

<template>
  <ModalShell v-if="open" :title="t('data-management.import_result')" size="lg" @close="emit('close')">
    <div class="import-result-list">
      <div v-for="(item, index) in results" :key="index" class="import-result-item">
        {{ t("import_export.result_item", { table: item.table || "", inserted: item.inserted ?? 0, updated: item.updated ?? 0 }) }}
      </div>
    </div>
  </ModalShell>
</template>

<style scoped>
.import-result-list {
  max-height: 400px;
  overflow-y: auto;
  padding: var(--space-sm);
}

.import-result-item {
  margin-bottom: var(--space-xs);
  padding: var(--space-sm) var(--space-md);
  border: 1px solid var(--glass-border);
  border-left: 3px solid var(--color-primary);
  border-radius: var(--radius-sm);
  background: var(--glass-surface-soft);
  color: var(--color-text);
  font-size: 0.9rem;
  line-height: 1.5;
}
</style>
