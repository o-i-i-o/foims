<script setup lang="ts">
/**
 * 组织管理页：两栏布局——左栏组织树（展开/折叠/搜索过滤 + 节点 CRUD + 层级模板
 * 管理），右栏选中节点的详情面板（人员/房间两视图切换）。数据层为 TanStack
 * Query：树/模板/可用类型三查询（可用类型元数据基本不变，staleTime Infinity
 * 仅首次请求），写操作经 useMutation 后失效缓存。搜索为客户端过滤：命中节点
 * 显示并强制展开其祖先链。
 */
import { computed, provide, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useMutation, useQuery, useQueryClient } from "@tanstack/vue-query";
import { apiDelete, apiGet } from "../api/client";
import { showErrorWithDetail, showToast } from "../composables/useToast";
import { useCsvTransfer } from "../composables/useCsvTransfer";
import { resolveOrgIcon } from "../config/orgConfig";
import type { Paged } from "../types/api";
import type { OrganizationTreeNode } from "../types/api/generated/OrganizationTreeNode";
import type { OrgTemplate } from "../types/api/generated/OrgTemplate";
import type { DependencyNode } from "../types/api/generated/DependencyNode";
import { fetchDeleteDependencies } from "../api/resources";
import ConfirmModal from "../components/ConfirmModal.vue";
import CsvImportResultModal from "../components/CsvImportResultModal.vue";
import DeleteBlockedModal from "../components/DeleteBlockedModal.vue";
import PageActions from "../components/PageActions.vue";
import OrgDetailPanel from "../components/org/OrgDetailPanel.vue";
import OrgNodeModal from "../components/org/OrgNodeModal.vue";
import OrgTreeNode from "../components/org/OrgTreeNode.vue";
import TemplateModal from "../components/org/TemplateModal.vue";
import { queryKeys } from "../utils/queryKeys";
import { isSectionReadonly } from "../utils/roleCapabilities";
import { useAuthStore } from "../stores/auth";

const { t } = useI18n();
const queryClient = useQueryClient();
const auth = useAuthStore();
const readonly = computed(() => isSectionReadonly("organization", auth.role));
/** 组织数据整体导入导出（ZIP），与系统数据管理同权限口径 */
const canTransferData = computed(() => !isSectionReadonly("system", auth.role));

function invalidateAfterImport(): void {
  const keys = [
    queryKeys.organizationsTree,
    ["org-available-types"],
    ["org-templates"],
    ["org-rooms"],
    ["employees"],
    queryKeys.rooms,
  ];
  for (const key of keys) {
    void queryClient.invalidateQueries({ queryKey: key });
  }
}

const {
  setImportFileInput,
  importing,
  importResultVisible,
  importResults,
  exporting,
  triggerImportCsv,
  handleImportFile,
  exportCsvData
} = useCsvTransfer({ mode: "module", onImported: invalidateAfterImport });

const treeQuery = useQuery({
  queryKey: queryKeys.organizationsTree,
  queryFn: async (): Promise<OrganizationTreeNode[]> => {
    const result = await apiGet<OrganizationTreeNode[]>("/api/resources/organizations/tree");
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return Array.isArray(result.data) ? result.data : [];
  }
});

const treeData = computed<OrganizationTreeNode[]>(() =>
  treeQuery.isError.value ? [] : (treeQuery.data.value ?? [])
);

const availableTypesQuery = useQuery({
  queryKey: ["org-available-types"],
  queryFn: async (): Promise<{ types: string[]; icons: Record<string, string> }> => {
    const result = await apiGet<{ types?: string[]; icons?: Record<string, string> }>(
      "/api/resources/org-templates/available-types"
    );
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return { types: result.data?.types ?? [], icons: result.data?.icons ?? {} };
  },
  // 可用类型元数据基本不变：仅首次请求后永久缓存
  staleTime: Infinity
});

// 模板列表查询：树节点图标/徽标随树一起加载（与弹窗共用同键缓存，自动去重）
const templatesQuery = useQuery({
  queryKey: ["org-templates"],
  queryFn: async (): Promise<OrgTemplate[]> => {
    const result = await apiGet<Paged<OrgTemplate>>("/api/resources/org-templates");
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return Array.isArray(result.data?.items) ? result.data.items : [];
  }
});

/** 模板图标映射 { templateId: { type_name: icon } }（同名类型互不覆盖） */
const templateIconsById = computed<Record<string, Record<string, string>>>(() => {
  const map: Record<string, Record<string, string>> = {};
  for (const tpl of templatesQuery.data.value ?? []) {
    // icons 为 JsonValue，模板编辑器保存的对象形态（type → 图标名）按对象收窄
    if (tpl.icons && typeof tpl.icons === "object" && !Array.isArray(tpl.icons)) {
      map[tpl.id] = tpl.icons as Record<string, string>;
    }
  }
  return map;
});

/** 节点图标解析：所属模板 icons → API icons → 关键词匹配 → 默认 */
function resolveIcon(orgType: unknown, templateId: string | null): string {
  return resolveOrgIcon(orgType, templateIconsById.value[templateId ?? ""] ?? {}, availableTypesQuery.data.value?.icons ?? {});
}

const searchInput = ref("");
const searchKeyword = ref("");
let searchTimer: number | undefined;

watch(searchInput, (value) => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => {
    searchKeyword.value = value.trim().toLowerCase();
    // 清空搜索即整树重渲染：展开/折叠状态还原
    if (!searchKeyword.value) {
      renderEpoch.value += 1;
    }
  }, 300);
});

/**
 * 搜索命中集合：visible 为命中节点及其祖先链；expand 为纯祖先命中
 * （自身不匹配但后代匹配）的强制展开集合。过滤与展开均由响应式
 * 计算派生，不触碰 DOM。
 */
const searchState = computed(() => {
  const keyword = searchKeyword.value;
  if (!keyword) {
    return null;
  }
  const visible = new Set<string>();
  const expand = new Set<string>();
  function walk(nodes: OrganizationTreeNode[]): boolean {
    let hit = false;
    for (const node of nodes) {
      const selfHit = node.name.toLowerCase().includes(keyword);
      const childHit = walk(node.children ?? []);
      if (selfHit || childHit) {
        visible.add(node.id);
        if (!selfHit) {
          expand.add(node.id);
        }
        hit = true;
      }
    }
    return hit;
  }
  walk(treeData.value);
  return { visible, expand };
});

const allExpanded = ref(false);

// 树渲染代际：数据变化或清空搜索时整树重挂载，节点展开态还原
const renderEpoch = ref(0);
watch(treeQuery.data, () => {
  renderEpoch.value += 1;
});

function toggleAll() {
  allExpanded.value = !allExpanded.value;
}

// 选中节点：选中按 id 存储（树刷新后经查找派生节点对象，
// 重命名/删除自动跟随），右栏详情面板随之联动
const selectedOrgId = ref("");

function findNode(nodes: OrganizationTreeNode[], id: string): OrganizationTreeNode | null {
  for (const node of nodes) {
    if (node.id === id) {
      return node;
    }
    const found = findNode(node.children ?? [], id);
    if (found) {
      return found;
    }
  }
  return null;
}

const selectedNode = computed(() =>
  selectedOrgId.value ? findNode(treeData.value, selectedOrgId.value) : null
);

// 默认选中首个根节点：树数据就绪后右栏立即有内容；已有选中态（含删除后的
// 失效 id）不劫持，避免搜索过滤变化时静默改选
watch(treeData, (nodes) => {
  const first = nodes[0];
  if (!selectedOrgId.value && first) {
    selectedOrgId.value = first.id;
  }
});

function selectOrg(node: OrganizationTreeNode): void {
  selectedOrgId.value = node.id;
}

const orgModal = reactive<{ open: boolean; mode: string; node: OrganizationTreeNode | null; parentId: string }>({
  open: false,
  mode: "add-root",
  node: null,
  parentId: ""
});
const templateModalOpen = ref(false);
const deletingOrg = ref<OrganizationTreeNode | null>(null);

provide("orgTreeCtx", {
  keyword: searchKeyword,
  allExpanded,
  search: searchState,
  selectedId: selectedOrgId,
  readonly,
  resolveIcon,
  onSelect: selectOrg,
  onAction
});

function openTemplateManagement(): void {
  if (!readonly.value) templateModalOpen.value = true;
}

function openAddRoot(): void {
  if (readonly.value) return;
  orgModal.mode = "add-root";
  orgModal.node = null;
  orgModal.parentId = "";
  orgModal.open = true;
}

function onAction(node: OrganizationTreeNode, action: string): void {
  if (readonly.value) return;
  if (action === "add-child") {
    orgModal.mode = "add-child";
    orgModal.node = null;
    orgModal.parentId = node.id;
    orgModal.open = true;
  } else if (action === "edit") {
    orgModal.mode = "edit";
    orgModal.node = node;
    orgModal.parentId = "";
    orgModal.open = true;
  } else if (action === "delete") {
    void guardDeleteOrg(node);
  }
}

// 删除拦截弹窗：预检到关联资源时展示依赖树（替代单行 toast 提示）
const blockedDelete = reactive<{ open: boolean; name: string; nodes: DependencyNode[] }>({
  open: false,
  name: "",
  nodes: []
});

/**
 * 有关联资源时展示依赖树；无关联或预检失败时继续删除确认。
 * 预检失败不阻断操作，最终关联约束由服务端事务校验。
 */
async function guardDeleteOrg(node: OrganizationTreeNode): Promise<void> {
  if (readonly.value) return;
  const nodes = await fetchDeleteDependencies("organizations", node.id);
  if (!nodes || nodes.length === 0) {
    deletingOrg.value = node;
    return;
  }
  blockedDelete.name = node.name;
  blockedDelete.nodes = nodes;
  blockedDelete.open = true;
}

const deleteOrgMutation = useMutation({
  mutationFn: (node: OrganizationTreeNode) => apiDelete(`/api/resources/organizations/${node.id}`),
  onSuccess: (result) => {
    if (result.success) {
      showToast(t("organization.delete_success"), "success");
      queryClient.invalidateQueries({ queryKey: queryKeys.organizationsTree });
    } else {
      showErrorWithDetail(t("common.operation_failed"), result.message);
    }
  }
});

function handleDeleteOrgConfirmed() {
  const node = deletingOrg.value;
  deletingOrg.value = null;
  if (node) {
    deleteOrgMutation.mutate(node);
  }
}

function invalidateTree() {
  queryClient.invalidateQueries({ queryKey: queryKeys.organizationsTree });
}

// 组织节点保存后可用类型可能变化（新根类型），同步失效可用类型缓存
function handleOrgSaved() {
  invalidateTree();
  queryClient.invalidateQueries({ queryKey: ["org-available-types"] });
}

watch(readonly, (value) => {
  if (!value) return;
  orgModal.open = false;
  templateModalOpen.value = false;
  deletingOrg.value = null;
  blockedDelete.open = false;
});
</script>

<template>
  <section id="organization" class="content-section active" :aria-label="t('nav.organization')">
    <PageActions>
      <template v-if="canTransferData">
        <button type="button" class="btn btn-secondary btn-sm" :disabled="exporting" @click="exportCsvData('organization')">
          {{ t("import_export.export_data") }}
        </button>
        <button type="button" class="btn btn-secondary btn-sm" :disabled="importing" @click="triggerImportCsv">
          {{ t("import_export.import_data") }}
        </button>
      </template>
      <button type="button" class="btn btn-secondary btn-sm" @click="toggleAll">
        {{ t(allExpanded ? "organization.collapse_all" : "organization.expand_all") }}
      </button>
      <input
        v-model="searchInput"
        type="text"
        class="form-control form-control-sm org-search-input"
        :placeholder="t('organization.search_placeholder')"
        :aria-label="t('organization.search_placeholder')"
      >
      <button v-if="!readonly" type="button" class="btn btn-secondary btn-sm" @click="openTemplateManagement">
        {{ t("org_template.management") }}
      </button>
      <button v-if="!readonly" type="button" class="btn btn-primary btn-sm" @click="openAddRoot">
        {{ t("organization.add_node") }}
      </button>
    </PageActions>
    <input :ref="setImportFileInput" type="file" accept=".zip" hidden @change="handleImportFile">
    <div class="org-page-layout">
      <div class="org-tree-panel">
        <div class="org-tree-container" role="tree" :aria-label="t('nav.organization')">
          <div v-if="treeQuery.isError.value" class="org-empty-state">{{ treeQuery.error.value?.message }}</div>
          <div v-else-if="treeData.length === 0 && !treeQuery.isLoading.value" class="org-empty-state">
            {{ t("organization.empty") }}
          </div>
          <!-- key 为渲染代际：数据变化/清空搜索时整树重挂载还原展开态 -->
          <div v-else :key="renderEpoch">
            <OrgTreeNode v-for="root in treeData" :key="root.id" :node="root" />
          </div>
        </div>
      </div>

      <!-- 右栏：选中组织的人员/房间详情 -->
      <OrgDetailPanel :node="selectedNode" :readonly="readonly" />
    </div>

    <!-- 组织节点新增/编辑 -->
    <OrgNodeModal
      :open="orgModal.open"
      :mode="orgModal.mode"
      :node="orgModal.node"
      :parent-id="orgModal.parentId"
      @close="orgModal.open = false"
      @saved="handleOrgSaved"
    />

    <!-- 层级模板管理 -->
    <TemplateModal :open="templateModalOpen" @close="templateModalOpen = false" />

    <CsvImportResultModal :open="importResultVisible" :results="importResults" @close="importResultVisible = false" />

    <ConfirmModal
      v-if="deletingOrg"
      :message="t('organization.delete_confirm', { name: deletingOrg.name })"
      danger
      @confirm="handleDeleteOrgConfirmed"
      @cancel="deletingOrg = null"
    />
    <!-- 删除拦截弹窗：预检到关联资源时替代确认框展示依赖树 -->
    <DeleteBlockedModal
      v-if="blockedDelete.open"
      :name="blockedDelete.name"
      :nodes="blockedDelete.nodes"
      @close="blockedDelete.open = false"
    />
  </section>
</template>

<!-- 页面级样式（@layer pages/responsive）：树节点被递归子组件、模板编辑器
 被弹窗跨组件命中，豁免 scoped 走全局层（规则见 docs/CSS-style.md §一）；
 经 <style src> 随本页路由懒加载 -->
<style src="../styles/pages/organization.css"></style>


