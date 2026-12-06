<script setup lang="ts">
/**
 * 删除拦截弹窗：删除资源预检到关联资源时展示依赖树（多层：一类资源
 * 一个节点，节点内明细附下一层占用计数）。仅提供关闭入口——存在关联
 * 资源时删除必然被服务端拒绝，不给必败的确认按钮。
 * 样式为 SFC 自包含（不依赖全局组件样式包）。
 */
import { onBeforeUnmount, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useFocusTrap } from "../composables/useFocusTrap";
import { useModalStack } from "../composables/useModalStack";
import type { DependencyNode } from "../types/api/generated/DependencyNode";

defineProps<{
  /** 被删资源名称（展示于引导语） */
  name: string;
  /** 依赖树（空数组不会传入：调用方在空树时走普通确认框） */
  nodes: DependencyNode[];
}>();

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();

const dialogRef = ref<HTMLElement | null>(null);

onBeforeUnmount(useModalStack(() => emit("close")));
useFocusTrap(dialogRef);

/** 资源类型标签：kind 为后端下发的标识，文案统一走 logs.resource_types */
function kindLabel(kind: string): string {
  return t(`logs.resource_types.${kind}`);
}
</script>

<template>
  <Teleport to="body">
  <div class="modal-overlay" @click.self="emit('close')">
    <div ref="dialogRef" class="modal-dialog delete-blocked-dialog" role="dialog" aria-modal="true" :aria-label="t('dependency.title')">
      <header class="modal-header">
        <h3 class="modal-title">{{ t("dependency.title") }}</h3>
        <button type="button" class="modal-close" :aria-label="t('common.close')" @click="emit('close')">&times;</button>
      </header>
      <div class="modal-body">
        <p class="delete-blocked-intro">{{ t("dependency.intro", { name }) }}</p>
        <ul class="delete-blocked-tree">
          <li v-for="node in nodes" :key="node.kind" class="dep-node">
            <div class="dep-node-header">
              <span class="dep-kind">{{ kindLabel(node.kind) }}</span>
              <span class="dep-count">{{ node.count }}</span>
            </div>
            <ul v-if="node.items.length" class="dep-items">
              <li v-for="item in node.items" :key="item.name" class="dep-item">
                <span class="dep-item-name">{{ item.name }}</span>
                <span v-if="item.children.length" class="dep-item-children">
                  <template v-for="(child, index) in item.children" :key="child.kind">
                    <span v-if="index > 0" class="dep-sep">·</span>
                    {{ kindLabel(child.kind) }} {{ child.count }}
                  </template>
                </span>
              </li>
            </ul>
            <!-- 明细抽样不足总数时提示，防止误以为已全部展示 -->
            <p v-if="node.items.length && node.items.length < node.count" class="dep-sample-hint">
              {{ t("dependency.sample_hint", { shown: node.items.length, count: node.count }) }}
            </p>
          </li>
        </ul>
      </div>
      <footer class="modal-footer">
        <button type="button" class="btn-secondary" @click="emit('close')">
          {{ t("common.close") }}
        </button>
      </footer>
    </div>
  </div>
  </Teleport>
</template>

<style scoped>
/* 外壳/页头/页脚样式见全局 styles/components/modals.css；此处仅保留
   依赖树专属样式 */
.delete-blocked-dialog {
  max-width: 520px;
}

.delete-blocked-intro {
  margin: 0 0 0.75rem;
  color: var(--color-text);
}

.delete-blocked-tree {
  margin: 0;
  padding: 0;
  list-style: none;
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}

.dep-node {
  border: 1px solid var(--color-border);
  border-radius: 6px;
  padding: 0.5rem 0.75rem;
}

.dep-node-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
}

.dep-kind {
  font-weight: 600;
  color: var(--color-text);
}

.dep-count {
  font-weight: 600;
  color: var(--color-danger);
}

.dep-items {
  margin: 0.375rem 0 0;
  padding: 0 0 0 1rem;
  list-style: none;
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
}

.dep-item-name {
  color: var(--color-text);
}

.dep-item-children {
  color: var(--color-text-secondary);
  font-size: 0.85em;
}

.dep-sep {
  margin: 0 0.25rem;
}

.dep-sample-hint {
  margin: 0.375rem 0 0;
  color: var(--color-text-secondary);
  font-size: 0.85em;
}
</style>
