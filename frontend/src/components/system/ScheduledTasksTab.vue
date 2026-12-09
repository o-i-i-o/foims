<script setup lang="ts">
/**
 * 定时任务页签：无分页列表
 * （8 列 + 表头排序）+ 立即执行/启停/编辑/日志/删除五行操作。
 * 编辑走详情接口回填（列表行数据不含 config 明细场景由弹窗兜底）。
 */
import { computed, reactive, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery, useQueryClient } from "@tanstack/vue-query";
import {
  deleteScheduledTask,
  getScheduledTask,
  listScheduledTasks,
  runScheduledTask,
  toggleScheduledTask,
  type TaskMessagePayload
} from "../../api/scheduledTasks";
import { formatDateTime } from "../../utils/formatter";
import { isSectionReadonly } from "../../utils/roleCapabilities";
import { showErrorWithDetail, showToast } from "../../composables/useToast";
import { onThSort, sortClass, type SortableTable } from "../../composables/usePagedList";
import ConfirmModal from "../ConfirmModal.vue";
import ModalShell from "../ModalShell.vue";
import NavIcon from "../NavIcon.vue";
import ScheduledTaskModal from "./ScheduledTaskModal.vue";
import SystemSectionCard from "./SystemSectionCard.vue";
import TaskLogsModal from "./TaskLogsModal.vue";
import type { ScheduledTask } from "../../types/api/generated/ScheduledTask";

const props = withDefaults(defineProps<{ active?: boolean }>(), { active: false });

const { t } = useI18n();
const queryClient = useQueryClient();

const readonly = isSectionReadonly("system");

const sort = reactive<{ by: string; order: "asc" | "desc" }>({ by: "created_at", order: "desc" });
// 无分页列表复用排序工具：sortClass/onThSort 只消费 sort 与 toggleSort
const sortList: SortableTable = {
  sort,
  toggleSort(key: string): void {
    if (sort.by === key) {
      sort.order = sort.order === "asc" ? "desc" : "asc";
    } else {
      sort.by = key;
      sort.order = "asc";
    }
  }
};

const tasksQuery = useQuery({
  queryKey: computed(() => ["scheduled-tasks", { sortBy: sort.by, sortOrder: sort.order }]),
  queryFn: async () => {
    const result = await listScheduledTasks(sort.by, sort.order);
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

const tasks = computed<ScheduledTask[]>(() => (Array.isArray(tasksQuery.data.value) ? tasksQuery.data.value : []));

// 内置任务独立展示：主表仅保留用户创建的任务，内置任务收进弹窗只读查看
const userTasks = computed(() => tasks.value.filter((task) => !task.is_system));
const builtinTasks = computed(() => tasks.value.filter((task) => task.is_system));
const showBuiltinModal = ref(false);

// task_type 为动态翻译键：键缺失时 t() 原样返回键名，此时回退原始枚举值
function typeLabel(taskType: string): string {
  const typeKey = `scheduled_tasks.task_types.${taskType}`;
  return t(typeKey) === typeKey ? taskType || "" : t(typeKey);
}

function refetch(): void {
  queryClient.invalidateQueries({ queryKey: ["scheduled-tasks"] });
}

const confirmAction = ref<null | { type: "run" | "delete"; task: ScheduledTask }>(null); // { type, task }
const confirmMessage = computed(() => {
  if (!confirmAction.value) {
    return "";
  }
  return confirmAction.value.type === "run"
    ? t("scheduled_tasks.confirm_run")
    : t("scheduled_tasks.confirm_delete");
});

const runningId = ref<string | null>(null);
const togglingId = ref<string | null>(null);
const deletingId = ref<string | null>(null);

function handleConfirm(): void {
  const action = confirmAction.value;
  confirmAction.value = null;
  if (!action) {
    return;
  }
  if (action.type === "run") {
    void doRun(action.task);
  } else {
    void doDelete(action.task);
  }
}

async function doRun(task: ScheduledTask): Promise<void> {
  if (runningId.value) {
    return;
  }
  runningId.value = task.id;
  try {
    const result = await runScheduledTask(task.id);
    if (result.success) {
      const runResult = result.data?.result;
      if (runResult?.ok) {
        showToast(
          t("common.detail_join", {
            message: t("scheduled_tasks.run_success"),
            detail: translateTaskMessage(runResult.ok)
          }),
          "success"
        );
      } else if (runResult?.err) {
        showErrorWithDetail(t("scheduled_tasks.run_failed"), translateTaskMessage(runResult.err));
      } else {
        showToast(t("scheduled_tasks.run_success"), "success");
      }
      refetch();
    } else {
      showErrorWithDetail(t("scheduled_tasks.run_failed"), result.message || "");
    }
  } finally {
    runningId.value = null;
  }
}

// 任务结果消息翻译：{"key","params"?} 按 key+params 翻译
function translateTaskMessage(payload: TaskMessagePayload): string {
  return t(payload.key, payload.params ?? {});
}

// last_result 存执行状态（success/failed），其余值不展示
function lastResultText(value: string | null): string {
  if (value === "success") {
    return t("common.success");
  }
  if (value === "failed") {
    return t("common.failed");
  }
  return "-";
}

// 启停切换：处理期间防抖，连点会在请求返回前再次切换，最终状态被切回原样
async function doToggle(task: ScheduledTask): Promise<void> {
  if (togglingId.value) {
    return;
  }
  togglingId.value = task.id;
  try {
    const result = await toggleScheduledTask(task.id);
    if (result.success) {
      showToast(t("scheduled_tasks.toggle_success"), "success");
      refetch();
    } else {
      showToast(t("scheduled_tasks.toggle_failed"), "error");
    }
  } finally {
    togglingId.value = null;
  }
}

async function doDelete(task: ScheduledTask): Promise<void> {
  if (deletingId.value) {
    return;
  }
  deletingId.value = task.id;
  try {
    const result = await deleteScheduledTask(task.id);
    if (result.success) {
      showToast(t("scheduled_tasks.delete_success"), "success");
      refetch();
    } else {
      showErrorWithDetail(t("scheduled_tasks.delete_failed"), result.message || "");
    }
  } finally {
    deletingId.value = null;
  }
}

const editingTask = ref<ScheduledTask | null>(null);
const showTaskModal = ref(false);
const logsTaskName = ref("");
const showLogsModal = ref(false);

async function openEdit(task: ScheduledTask): Promise<void> {
  // 列表行数据不含完整 config 明细，编辑前拉取详情回填
  const result = await getScheduledTask(task.id);
  if (!result.success) {
    showErrorWithDetail(t("common.load_failed"), result.message || "");
    return;
  }
  editingTask.value = result.data;
  showTaskModal.value = true;
}

function openCreate(): void {
  editingTask.value = null;
  showTaskModal.value = true;
}
</script>

<template>
  <div class="tab-content system-list-tab" :class="{ active: props.active }">
    <SystemSectionCard icon="clock" :title="t('system.scheduled_tasks')">
      <template #actions>
        <div class="card-header-actions">
          <button type="button" class="btn btn-secondary btn-sm" @click="showBuiltinModal = true">
            {{ t("scheduled_tasks.builtin") }}
          </button>
          <button v-if="!readonly" type="button" class="btn btn-primary btn-sm" @click="openCreate">
            {{ t("scheduled_tasks.create") }}
          </button>
        </div>
      </template>
      <div class="table-container">
      <!-- id 对应 tables.css 的 #scheduled-tasks-table fixed 列宽（迁移时丢失，补回） -->
      <table id="scheduled-tasks-table" class="data-table" :aria-label="t('system.scheduled_tasks')">
        <thead>
          <tr>
            <th class="index-column">{{ t("common.index") }}</th>
            <th :class="sortClass(sortList, 'name')" @click="onThSort($event, sortList, 'name')">{{ t("common.name") }}</th>
            <th class="col-center" :class="sortClass(sortList, 'task_type')" @click="onThSort($event, sortList, 'task_type')">{{ t("common.type") }}</th>
            <th>{{ t("scheduled_tasks.cron") }}</th>
            <th class="col-center" :class="sortClass(sortList, 'enabled')" @click="onThSort($event, sortList, 'enabled')">{{ t("scheduled_tasks.status") }}</th>
            <th class="col-center" :class="sortClass(sortList, 'last_run_at')" @click="onThSort($event, sortList, 'last_run_at')">{{ t("scheduled_tasks.last_run") }}</th>
            <th class="col-center" :class="sortClass(sortList, 'last_result')" @click="onThSort($event, sortList, 'last_result')">{{ t("scheduled_tasks.last_result") }}</th>
            <th class="col-center">{{ t("common.actions") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="tasksQuery.isError.value" class="empty-row">
            <td colspan="8" class="table-error-cell">{{ tasksQuery.error.value?.message || t("scheduled_tasks.load_failed") }}</td>
          </tr>
          <tr v-else-if="userTasks.length === 0" class="empty-row">
            <td colspan="8" class="text-center">{{ t("scheduled_tasks.no_tasks") }}</td>
          </tr>
          <tr v-for="(task, index) in userTasks" v-else :key="task.id">
            <td class="index-column">{{ index + 1 }}</td>
            <td>
              {{ task.name }}
              <span v-if="task.is_system" class="task-system-badge" :title="t('scheduled_tasks.system_readonly_tip')">
                {{ t("scheduled_tasks.system_badge") }}
              </span>
            </td>
            <td class="col-center">{{ typeLabel(task.task_type) }}</td>
            <td><code>{{ task.cron_expression }}</code></td>
            <td class="col-center">
              <span class="status-badge" :class="task.enabled ? 'status-active' : 'status-inactive'">
                {{ task.enabled ? t("scheduled_tasks.enabled") : t("scheduled_tasks.disabled") }}
              </span>
            </td>
            <td class="col-center">{{ formatDateTime(task.last_run_at) }}</td>
            <td class="col-center">{{ lastResultText(task.last_result) }}</td>
            <td v-if="!readonly" class="col-center">
              <button
                type="button"
                class="icon-btn btn-success"
                :disabled="runningId === task.id"
                :data-tooltip="t('scheduled_tasks.run_now')"
                :aria-label="t('scheduled_tasks.run_now')"
                @click="confirmAction = { type: 'run', task }"
              >
                <NavIcon name="play" />
              </button>
              <button
                type="button"
                class="icon-btn btn-warning"
                :disabled="togglingId === task.id || task.is_system"
                :data-tooltip="
                  task.is_system
                    ? t('scheduled_tasks.system_readonly_tip')
                    : t(task.enabled ? 'scheduled_tasks.disable' : 'scheduled_tasks.enable')
                "
                :aria-label="t(task.enabled ? 'scheduled_tasks.disable' : 'scheduled_tasks.enable')"
                @click="doToggle(task)"
              >
                <NavIcon name="power" />
              </button>
              <button
                type="button"
                class="icon-btn btn-secondary"
                :disabled="task.is_system"
                :data-tooltip="task.is_system ? t('scheduled_tasks.system_readonly_tip') : t('common.edit')"
                :aria-label="t('common.edit')"
                @click="openEdit(task)"
              >
                <NavIcon name="edit" />
              </button>
              <button
                type="button"
                class="icon-btn btn-secondary"
                :data-tooltip="t('scheduled_tasks.view_logs')"
                :aria-label="t('scheduled_tasks.view_logs')"
                @click="logsTaskName = task.name; showLogsModal = true"
              >
                <NavIcon name="list" />
              </button>
              <button
                type="button"
                class="icon-btn btn-danger"
                :disabled="deletingId === task.id || task.is_system"
                :data-tooltip="task.is_system ? t('scheduled_tasks.system_readonly_tip') : t('common.delete')"
                :aria-label="t('common.delete')"
                @click="confirmAction = { type: 'delete', task }"
              >
                <NavIcon name="trash" />
              </button>
            </td>
          </tr>
        </tbody>
      </table>
      </div>
    </SystemSectionCard>

    <ScheduledTaskModal v-if="showTaskModal" :task="editingTask" @close="showTaskModal = false" @saved="refetch" />
    <ModalShell
      v-if="showBuiltinModal"
      :title="t('scheduled_tasks.builtin_title')"
      size="lg"
      @close="showBuiltinModal = false"
    >
      <p class="form-hint">{{ t("scheduled_tasks.builtin_hint") }}</p>
      <div class="table-container">
        <table class="data-table" :aria-label="t('scheduled_tasks.builtin_title')">
          <thead>
            <tr>
              <th class="index-column">{{ t("common.index") }}</th>
              <th>{{ t("common.name") }}</th>
              <th class="col-center">{{ t("common.type") }}</th>
              <th>{{ t("scheduled_tasks.cron") }}</th>
              <th class="col-center">{{ t("scheduled_tasks.status") }}</th>
              <th class="col-center">{{ t("scheduled_tasks.last_run") }}</th>
              <th class="col-center">{{ t("scheduled_tasks.last_result") }}</th>
              <th class="col-center">{{ t("common.actions") }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="builtinTasks.length === 0" class="empty-row">
              <td colspan="8" class="text-center">{{ t("scheduled_tasks.no_tasks") }}</td>
            </tr>
            <tr v-for="(task, index) in builtinTasks" v-else :key="task.id">
              <td class="index-column">{{ index + 1 }}</td>
              <td>{{ task.name }}</td>
              <td class="col-center">{{ typeLabel(task.task_type) }}</td>
              <td><code>{{ task.cron_expression }}</code></td>
              <td class="col-center">
                <span class="status-badge" :class="task.enabled ? 'status-active' : 'status-inactive'">
                  {{ task.enabled ? t("scheduled_tasks.enabled") : t("scheduled_tasks.disabled") }}
                </span>
              </td>
              <td class="col-center">{{ formatDateTime(task.last_run_at) }}</td>
              <td class="col-center">{{ lastResultText(task.last_result) }}</td>
              <td class="col-center">
                <button
                  type="button"
                  class="icon-btn btn-success"
                  :disabled="readonly || runningId === task.id"
                  :data-tooltip="t('scheduled_tasks.run_now')"
                  :aria-label="t('scheduled_tasks.run_now')"
                  @click="confirmAction = { type: 'run', task }"
                >
                  <NavIcon name="play" />
                </button>
                <button
                  type="button"
                  class="icon-btn btn-secondary"
                  :data-tooltip="t('scheduled_tasks.view_logs')"
                  :aria-label="t('scheduled_tasks.view_logs')"
                  @click="logsTaskName = task.name; showLogsModal = true"
                >
                  <NavIcon name="list" />
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </ModalShell>
    <TaskLogsModal v-if="showLogsModal" :task-name="logsTaskName" @close="showLogsModal = false" />
    <ConfirmModal
      v-if="confirmAction"
      :message="confirmMessage"
      :title="t('common.confirm')"
      :danger="confirmAction.type === 'delete'"
      @confirm="handleConfirm"
      @cancel="confirmAction = null"
    />
  </div>
</template>
