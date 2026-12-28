<script setup lang="ts">
/**
 * 定时任务创建/编辑弹窗。
 * 创建仅开放用户任务（执行器类型目录由后端下发）；编辑时名称与执行器类型
 * 不可变，「类型」按 is_system 只读展示 系统内置/自定义。
 * 五段用户 cron 补 0 秒后提交；内置任务直接编辑完整六段表达式。
 */
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery, useQueryClient } from "@tanstack/vue-query";
import { fetchAllPagedItems } from "../../composables/usePagedList";
import {
  createScheduledTask,
  getTaskTypes,
  updateScheduledTask
} from "../../api/scheduledTasks";
import { showErrorWithDetail, showToast } from "../../composables/useToast";
import { taskDisplayName } from "../../utils/taskName";
import ModalShell from "../ModalShell.vue";
import CronExamplesModal from "./CronExamplesModal.vue";
import type { JsonValue } from "../../types/api/generated/serde_json/JsonValue";
import type { ScheduledTask } from "../../types/api/generated/ScheduledTask";
import type { TaskTypeInfo } from "../../types/api/generated/TaskTypeInfo";
import type { Device } from "../../types/api/generated/Device";
import type { Network } from "../../types/api/generated/Network";

type DeviceRow = Device & { snmp_configured: boolean; ip_address: string | null };

interface CronFieldDef {
  min: number;
  max: number;
  allowLastDay?: boolean;
}

const props = withDefaults(
  defineProps<{
    task?: ScheduledTask | null;
  }>(),
  { task: null }
);

const emit = defineEmits<{ close: []; saved: [] }>();
const { t } = useI18n();
const queryClient = useQueryClient();

const isEdit = computed(() => Boolean(props.task));
const isSystem = computed(() => Boolean(props.task?.is_system));

function configObject(config: JsonValue | null): Record<string, JsonValue> {
  if (config !== null && typeof config === "object" && !Array.isArray(config)) {
    return config;
  }
  return {};
}

function configStringArray(config: JsonValue | null, key: string): string[] {
  const value = configObject(config)[key];
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

function configString(config: JsonValue | null, key: string): string {
  const value = configObject(config)[key];
  return typeof value === "string" ? value : "";
}

function configNumber(config: JsonValue | null, key: string): number | null {
  const value = configObject(config)[key];
  return typeof value === "number" ? value : null;
}

const typesQuery = useQuery({
  queryKey: ["task-types"],
  queryFn: async () => {
    const result = await getTaskTypes();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data ?? [];
  }
});

const allTypes = computed<TaskTypeInfo[]>(() => typesQuery.data.value ?? []);
const creatableTypes = computed(() => allTypes.value.filter((item) => item.user_creatable));
const currentTypeInfo = computed(() => allTypes.value.find((item) => item.task_type === taskType.value));
// 离线/采集基准与 Cron 是两个独立维度，按执行器显示真实阈值口径。
const intervalHintKey = computed(() =>
  taskType.value === "agent_offline"
    ? "scheduled_tasks.config_fields.interval_hint_agent_offline"
    : "scheduled_tasks.config_fields.interval_hint"
);

const initialType = props.task?.task_type || "mac_sync";
const name = ref(props.task?.name || "");
// 内置任务的名称是程序定义的身份 system_<task_type>：输入框只展示译名，
// 只读且提交仍用原值，避免把译名写回身份。
const nameField = computed<string>({
  get: () => (isSystem.value ? taskDisplayName(name.value) : name.value),
  set: (value: string) => {
    if (!isSystem.value) {
      name.value = value;
    }
  }
});
const taskType = ref(initialType);
const enabled = ref(props.task ? Boolean(props.task.enabled) : true);

const CRON_FIELD_DEFS: CronFieldDef[] = [
  { min: 0, max: 59 },
  { min: 0, max: 59 },
  { min: 0, max: 23 },
  { min: 1, max: 31, allowLastDay: true },
  { min: 1, max: 12 },
  { min: 0, max: 7 }
];
const FIVE_FIELD_LABEL_KEYS = [
  "scheduled_tasks.cron_fields.minute",
  "scheduled_tasks.cron_fields.hour",
  "scheduled_tasks.cron_fields.day",
  "scheduled_tasks.cron_fields.month",
  "scheduled_tasks.cron_fields.weekday"
];
const SIX_FIELD_LABEL_KEYS = [
  "scheduled_tasks.cron_fields.second",
  ...FIVE_FIELD_LABEL_KEYS
];
const sixFieldCron = ref(
  isSystem.value || (props.task?.cron_expression || "").trim().split(/\s+/).filter(Boolean).length === 6
);
const cronFieldDefs = computed(() => (sixFieldCron.value ? CRON_FIELD_DEFS : CRON_FIELD_DEFS.slice(1)));
const cronLabelKeys = computed(() => (sixFieldCron.value ? SIX_FIELD_LABEL_KEYS : FIVE_FIELD_LABEL_KEYS));

function parseCronFields(expression: string | null | undefined): string[] {
  const fields = (expression || "").trim().split(/\s+/).filter(Boolean);
  if (fields.length === 6) {
    return sixFieldCron.value ? fields : fields.slice(1);
  }
  const five = fields.length === 5 ? fields : ["*", "*", "*", "*", "*"];
  return sixFieldCron.value ? ["0", ...five] : five;
}

const cronFields = ref<string[]>(parseCronFields(props.task?.cron_expression));
const cronInvalid = ref<boolean[]>(cronFieldDefs.value.map(() => false));
const showCronExamples = ref(false);
const cronPreview = computed(() => cronFields.value.join(" "));

const CRON_SEGMENT_PATTERN = /^(\*|\d+|\d+-\d+)(\/\d+)?$/;

function isValidCronFieldValue(value: string, field: CronFieldDef): boolean {
  if (!value) {
    return false;
  }
  return value.split(",").every((part) => {
    if (field.allowLastDay === true && part === "L") {
      return true;
    }
    if (!CRON_SEGMENT_PATTERN.test(part)) {
      return false;
    }
    const [base = "", step] = part.split("/");
    if (step !== undefined && Number(step) < 1) {
      return false;
    }
    if (base === "*") {
      return true;
    }
    const bounds = base.split("-").map(Number);
    if (bounds.some((n) => n < field.min || n > field.max)) {
      return false;
    }
    const start = bounds[0];
    const end = bounds[1];
    return bounds.length < 2 || (start !== undefined && end !== undefined && start <= end);
  });
}

function validateCronFields(): string | null {
  let allValid = true;
  const parts: string[] = [];
  cronFields.value.forEach((value, index) => {
    const field = cronFieldDefs.value[index];
    const valid = field !== undefined && isValidCronFieldValue(value, field);
    cronInvalid.value[index] = !valid;
    if (!valid) {
      allValid = false;
    }
    parts.push(value);
  });
  if (!allValid) {
    return null;
  }
  // 五段输入补秒；六段（含普通任务再次编辑）原样提交，不能重复补秒。
  return !isSystem.value && !sixFieldCron.value && parts.length === 5
    ? `0 ${parts.join(" ")}`
    : parts.join(" ");
}

function clearCronInvalid(index: number): void {
  cronInvalid.value[index] = false;
}

const devicesQuery = useQuery({
  queryKey: ["st-devices"],
  queryFn: ({ signal }) => fetchAllPagedItems<DeviceRow>("/api/resources/devices", { signal }),
  enabled: computed(() => currentTypeInfo.value?.config_form === "mac_sync")
});

const snmpDevices = computed<DeviceRow[]>(() => {
  const items = devicesQuery.data.value?.items ?? [];
  return items.filter((dev) => dev.snmp_configured);
});

const networksQuery = useQuery({
  queryKey: ["st-networks"],
  queryFn: ({ signal }) => fetchAllPagedItems<Network>("/api/resources/networks", { signal }),
  enabled: computed(() => currentTypeInfo.value?.config_form === "mac_sync")
});

const networks = computed<Network[]>(() => networksQuery.data.value?.items ?? []);

const initialConfig = configObject(props.task?.config ?? null);
const selectedDeviceIds = ref<Set<string>>(
  new Set(configStringArray(initialConfig as JsonValue, "device_ids"))
);
const subnetId = ref(configString(initialConfig as JsonValue, "subnet_id"));
const keepDays = ref(String(configNumber(initialConfig as JsonValue, "days") ?? 30));
const staleDays = ref(String(configNumber(initialConfig as JsonValue, "days") ?? 30));
const intervalSecs = ref(String(configNumber(initialConfig as JsonValue, "interval_secs") ?? 300));
const inventoryJitter = ref(String(configNumber(initialConfig as JsonValue, "jitter_secs") ?? 90));
const inventoryConcurrency = ref(
  String(configNumber(initialConfig as JsonValue, "max_concurrency") ?? 2)
);
const inventorySections = ref<string[]>(
  initialConfig.sections === undefined
    ? [...(currentTypeInfo.value?.inventory_sections ?? [])]
    : configStringArray(initialConfig as JsonValue, "sections")
);

// 新建任务切换类型时，用后端默认值初始化该类型表单。
function applyTypeDefaults(taskTypeValue: string): void {
  const info = allTypes.value.find((item) => item.task_type === taskTypeValue);
  if (!info) {
    return;
  }
  const defaults = configObject(info.default_config);
  if (typeof defaults.days === "number") {
    keepDays.value = String(defaults.days);
    staleDays.value = String(defaults.days);
  }
  if (typeof defaults.interval_secs === "number") {
    intervalSecs.value = String(defaults.interval_secs);
  }
  if (typeof defaults.jitter_secs === "number") {
    inventoryJitter.value = String(defaults.jitter_secs);
  }
  if (typeof defaults.max_concurrency === "number") {
    inventoryConcurrency.value = String(defaults.max_concurrency);
  }
  const sections = defaults.sections;
  if (Array.isArray(sections)) {
    inventorySections.value = sections.filter((item): item is string => typeof item === "string");
  }
  const fields = (info.default_cron || "0 * * * * *").split(/\s+/);
  cronFields.value = fields.length === 6 ? fields.slice(1) : parseCronFields(info.default_cron);
  cronInvalid.value = cronFieldDefs.value.map(() => false);
}

function toggleDevice(id: string): void {
  const next = new Set(selectedDeviceIds.value);
  if (next.has(id)) {
    next.delete(id);
  } else {
    next.add(id);
  }
  selectedDeviceIds.value = next;
}

function toggleInventorySection(key: string): void {
  const index = inventorySections.value.indexOf(key);
  if (index >= 0) {
    inventorySections.value.splice(index, 1);
  } else {
    inventorySections.value.push(key);
  }
}

function readInteger(value: string, min: number, max: number): number | null {
  const parsed = Number(value);
  return Number.isInteger(parsed) && parsed >= min && parsed <= max ? parsed : null;
}

const submitInFlight = ref(false);

async function handleSubmit(): Promise<void> {
  if (submitInFlight.value) {
    return;
  }
  if (!name.value.trim() || !taskType.value) {
    showToast(t("scheduled_tasks.required_fields"), "warning");
    return;
  }
  if (!currentTypeInfo.value) {
    showToast(t("common.load_failed"), "warning");
    return;
  }
  const cronExpression = validateCronFields();
  if (!cronExpression) {
    showToast(t("scheduled_tasks.cron_invalid"), "warning");
    return;
  }

  let config: Record<string, JsonValue> = {};
  const form = currentTypeInfo.value?.config_form;
  if (form === "mac_sync") {
    const deviceIds = [...selectedDeviceIds.value];
    if (deviceIds.length === 0) {
      showToast(t("scheduled_tasks.mac_devices_required"), "warning");
      return;
    }
    config = subnetId.value ? { device_ids: deviceIds, subnet_id: subnetId.value } : { device_ids: deviceIds };
  } else if (form === "days") {
    const days = readInteger(taskType.value === "log_cleanup" ? keepDays.value : staleDays.value, 1, 3650);
    if (days === null) {
      showToast(t("scheduled_tasks.config_fields.days_invalid"), "warning");
      return;
    }
    config = { days };
  } else if (form === "interval") {
    const interval = readInteger(intervalSecs.value, 60, 86400);
    if (interval === null) {
      showToast(t("scheduled_tasks.config_fields.interval_invalid"), "warning");
      return;
    }
    config = { interval_secs: interval };
  } else if (form === "inventory") {
    const jitter = readInteger(inventoryJitter.value, 0, 3600);
    const concurrency = readInteger(inventoryConcurrency.value, 1, 64);
    if (jitter === null) {
      showToast(t("scheduled_tasks.config_fields.jitter_invalid"), "warning");
      return;
    }
    if (concurrency === null) {
      showToast(t("scheduled_tasks.config_fields.concurrency_invalid"), "warning");
      return;
    }
    config = {
      jitter_secs: jitter,
      max_concurrency: concurrency,
      sections: [...inventorySections.value]
    };
  }

  submitInFlight.value = true;
  try {
    const result = isEdit.value && props.task
      ? await updateScheduledTask(props.task.id, {
          name: name.value.trim(),
          cron_expression: cronExpression,
          enabled: enabled.value,
          config
        })
      : await createScheduledTask({
          name: name.value.trim(),
          task_type: taskType.value,
          cron_expression: cronExpression,
          enabled: enabled.value,
          config
        });
    if (result.success) {
      showToast(isEdit.value ? t("scheduled_tasks.update_success") : t("scheduled_tasks.create_success"), "success");
      queryClient.invalidateQueries({ queryKey: ["scheduled-tasks"] });
      emit("saved");
      emit("close");
    } else {
      showErrorWithDetail(t("scheduled_tasks.save_failed"), result.message || "");
    }
  } finally {
    submitInFlight.value = false;
  }
}

watch(
  () => allTypes.value.length,
  (length) => {
    if (length === 0) {
      return;
    }
    if (!isEdit.value) {
      applyTypeDefaults(taskType.value);
    } else if (
      taskType.value === "snmp_inventory_sync"
      && initialConfig.sections === undefined
    ) {
      inventorySections.value = [...(currentTypeInfo.value?.inventory_sections ?? [])];
    }
  }
);

function typeLabel(type: string): string {
  const key = `scheduled_tasks.task_types.${type}`;
  const translated = t(key);
  return translated === key ? type : translated;
}

const inventorySectionOptions = computed(() => currentTypeInfo.value?.inventory_sections ?? []);
</script>

<template>
  <ModalShell :title="t(isEdit ? 'scheduled_tasks.edit_task' : 'scheduled_tasks.create_task')" size="md" @close="emit('close')">
    <form @submit.prevent="handleSubmit">
      <div class="form-group">
        <label for="scheduled-task-name"><span>{{ t("scheduled_tasks.name") }}</span><span class="required">*</span></label>
        <input
          id="scheduled-task-name"
          v-model="nameField"
          type="text"
          :required="!isSystem"
          autocomplete="off"
          :readonly="isSystem"
        >
        <small v-if="isSystem" class="hint-text">{{ t("scheduled_tasks.system_identity_locked") }}</small>
      </div>
      <div class="form-group">
        <label for="scheduled-task-type"><span>{{ t("scheduled_tasks.type") }}</span><span class="required">*</span></label>
        <select
          v-if="!isEdit"
          id="scheduled-task-type"
          v-model="taskType"
          required
          @change="applyTypeDefaults(taskType)"
        >
          <option v-for="info in creatableTypes" :key="info.task_type" :value="info.task_type">
            {{ typeLabel(info.task_type) }}
          </option>
        </select>
        <input
          v-else
          id="scheduled-task-type"
          type="text"
          :value="t(isSystem ? 'scheduled_tasks.type_system' : 'scheduled_tasks.type_custom')"
          readonly
        >
      </div>
      <div class="form-group cron-field-group">
        <label><span>{{ t("scheduled_tasks.cron") }}</span><span class="required">*</span></label>
        <div class="cron-field-row" :class="{ 'cron-six-fields': isSystem }">
          <div v-for="(labelKey, index) in cronLabelKeys" :key="labelKey" class="cron-field">
            <input
              v-model="cronFields[index]"
              type="text"
              required
              :title="t(labelKey)"
              :aria-label="t(labelKey)"
              :class="{ 'cron-field-invalid': cronInvalid[index] }"
              @input="clearCronInvalid(index)"
            >
            <span class="cron-field-label">{{ t(labelKey) }}</span>
          </div>
        </div>
        <small class="hint-text cron-preview-hint">
          <span>{{ t("scheduled_tasks.cron_preview") }}</span>:
          <code>{{ cronPreview }}</code>
          <a href="#" @click.prevent="showCronExamples = true">{{ t("scheduled_tasks.cron_hint_link") }}</a>
        </small>
      </div>

      <div v-if="currentTypeInfo?.config_form === 'mac_sync'" class="form-row">
        <div class="form-group form-group-block">
          <span class="group-label"><span>{{ t("scheduled_tasks.config_fields.device") }}</span><span class="required">*</span></span>
          <p v-if="devicesQuery.data.value?.truncated" class="form-hint" role="alert">
            {{ t("common.options_truncated_no_search", {
              loaded: devicesQuery.data.value.items.length,
              total: devicesQuery.data.value.total
            }) }}
          </p>
          <div class="users-checkbox-list">
            <div v-if="devicesQuery.isError.value" class="user-checkbox-item">{{ t("ip.load_failed_short") }}</div>
            <div v-else-if="snmpDevices.length === 0" class="user-checkbox-item">{{ t("ip.no_snmp_device") }}</div>
            <div v-for="dev in snmpDevices" v-else :key="dev.id" class="user-checkbox-item">
              <input
                :id="`scheduled-task-device-${dev.id}`"
                type="checkbox"
                :checked="selectedDeviceIds.has(dev.id)"
                @change="toggleDevice(dev.id)"
              >
              <label :for="`scheduled-task-device-${dev.id}`" class="user-info">
                <span class="user-name">{{ dev.name || dev.hostname || dev.id }}</span>
                <span class="user-email">{{ dev.ip_address || "-" }}</span>
              </label>
            </div>
          </div>
        </div>
        <div class="form-group form-group-block">
          <label for="scheduled-task-subnet-id"><span>{{ t("scheduled_tasks.config_fields.network") }}</span></label>
          <p v-if="networksQuery.data.value?.truncated" class="form-hint" role="alert">
            {{ t("common.options_truncated_no_search", {
              loaded: networksQuery.data.value.items.length,
              total: networksQuery.data.value.total
            }) }}
          </p>
          <select id="scheduled-task-subnet-id" v-model="subnetId">
            <option value="">{{ t("scheduled_tasks.config_fields.all_networks") }}</option>
            <option v-for="net in networks" :key="net.id" :value="net.id">{{ net.name || net.id }}</option>
          </select>
        </div>
      </div>

      <div class="form-row">
        <div v-if="currentTypeInfo?.config_form === 'days' && taskType === 'log_cleanup'" class="form-group">
          <label for="scheduled-task-keep-days">{{ t("scheduled_tasks.config_fields.keep_days") }}</label>
          <input id="scheduled-task-keep-days" v-model="keepDays" type="number" min="1" max="3650">
        </div>
        <div v-if="currentTypeInfo?.config_form === 'days' && taskType === 'ip_status_sync'" class="form-group">
          <label for="scheduled-task-stale-days">{{ t("scheduled_tasks.config_fields.stale_days") }}</label>
          <input id="scheduled-task-stale-days" v-model="staleDays" type="number" min="1" max="3650">
        </div>
        <div v-if="currentTypeInfo?.config_form === 'interval'" class="form-group">
          <label for="scheduled-task-interval">{{ t("scheduled_tasks.config_fields.interval_secs") }}</label>
          <input id="scheduled-task-interval" v-model="intervalSecs" type="number" min="60" max="86400">
          <small class="hint-text">{{ t(intervalHintKey) }}</small>
        </div>
      </div>

      <template v-if="currentTypeInfo?.config_form === 'inventory'">
        <div class="form-row">
          <div class="form-group">
            <label for="inventory-jitter">{{ t("scheduled_tasks.config_fields.jitter") }}</label>
            <input id="inventory-jitter" v-model="inventoryJitter" type="number" min="0" max="3600">
          </div>
          <div class="form-group">
            <label for="inventory-concurrency">{{ t("scheduled_tasks.config_fields.concurrency") }}</label>
            <input id="inventory-concurrency" v-model="inventoryConcurrency" type="number" min="1" max="64">
          </div>
        </div>
        <div class="form-group">
          <span class="group-label">{{ t("scheduled_tasks.config_fields.sections") }}</span>
          <div class="users-checkbox-list snmp-inventory-sections">
            <label v-for="section in inventorySectionOptions" :key="section" class="user-checkbox-item">
              <input
                type="checkbox"
                :checked="inventorySections.includes(section)"
                @change="toggleInventorySection(section)"
              >
              <span class="user-name">{{ t(`scheduled_tasks.inventory_sections.${section}`) }}</span>
            </label>
          </div>
        </div>
      </template>
      <p v-if="currentTypeInfo?.config_form === 'none'" class="form-hint">
        {{ t("scheduled_tasks.config_fields.no_parameters") }}
      </p>
    </form>
    <template #footer>
      <label class="form-switch">
        <span>{{ t("scheduled_tasks.enabled") }}</span>
        <input v-model="enabled" type="checkbox">
      </label>
      <button type="button" class="btn-primary" :disabled="submitInFlight || typesQuery.isPending.value" @click="handleSubmit">
        {{ t("common.save") }}
      </button>
    </template>
  </ModalShell>
  <CronExamplesModal v-if="showCronExamples" @close="showCronExamples = false" />
</template>
