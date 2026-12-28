<script setup lang="ts">
/**
 * 硬件实体清单弹窗（ENTITY-MIB / ENTITY-SENSOR-MIB）：
 * - 页签「实体」：GET /devices/{id}/entities，按父索引分组展示（组标题行含父实体
 *   名称），表格列：索引/类别/名称/描述/型号/序列号/制造商/硬件版本/固件版本/
 *   软件版本/FRU；
 * - 页签「传感器」：GET /devices/{id}/sensors，表格列：实体索引/类型/量纲/精度/
 *   读数/状态/名称；
 * - 同步：POST /devices/{id}/entities/sync（一次写实体 + 传感器）后重新加载。
 */
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { apiGet, apiPost } from "../../api/client";
import { formatDateTime } from "../../utils/formatter";
import { useSyncTimer } from "../../composables/useSyncTimer";
import ModalShell from "../ModalShell.vue";
import NavIcon from "../NavIcon.vue";
import type { DeviceEntity } from "../../types/api/generated/DeviceEntity";
import type { DeviceSensor } from "../../types/api/generated/DeviceSensor";
import type { DeviceWithDetails } from "../../types/api/generated/DeviceWithDetails";

const props = defineProps<{ deviceId: string; embedded?: boolean; readonly?: boolean }>();

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();

// loading 初始加载 / syncing 同步中 / ready 就绪 / empty 无数据 / error 失败
type LoadPhase = "loading" | "syncing" | "ready" | "empty" | "error";

const phase = ref<LoadPhase>("loading");
const errorMsg = ref("");
const deviceName = ref("");
const entities = ref<DeviceEntity[]>([]);
const sensors = ref<DeviceSensor[]>([]);
const tab = ref<"entities" | "sensors">("entities");

// SNMP 同步计时反馈：页脚按钮显示「同步中... Ns」，等待页文案同样带已耗时秒数
const { syncing, run, label } = useSyncTimer();

async function loadData(): Promise<void> {
  phase.value = "loading";
  const deviceResult = await apiGet<DeviceWithDetails>(`/api/resources/devices/${props.deviceId}`);
  if (!deviceResult.success) {
    phase.value = "error";
    errorMsg.value = t("device.entity.load_failed");
    return;
  }
  deviceName.value = deviceResult.data?.name || "";

  const entityResult = await apiGet<DeviceEntity[]>(`/api/resources/devices/${props.deviceId}/entities`);
  if (!entityResult.success) {
    phase.value = "error";
    errorMsg.value = `${t("device.entity.load_failed")}: ${entityResult.message || ""}`;
    return;
  }
  const sensorResult = await apiGet<DeviceSensor[]>(`/api/resources/devices/${props.deviceId}/sensors`);
  entities.value = entityResult.data || [];
  sensors.value = sensorResult.success ? sensorResult.data || [] : [];
  phase.value = entities.value.length === 0 ? "empty" : "ready";
}

async function syncData(): Promise<void> {
  phase.value = "syncing";
  const result = await apiPost<unknown>(`/api/resources/devices/${props.deviceId}/entities/sync`, {});
  if (!result.success) {
    phase.value = "error";
    errorMsg.value = `${t("device.entity.sync_failed")}: ${result.message || ""}`;
    return;
  }
  await loadData();
}

function orDash(value: string | number | null | undefined): string {
  return value === null || value === undefined || value === "" ? "-" : String(value);
}

// E13：实体别名映射的接口 ifIndex 列表（unknown → number[] 收窄）
function aliasIfindexes(e: DeviceEntity): number[] {
  return Array.isArray(e.interface_ifindexes) ? (e.interface_ifindexes as number[]) : [];
}

// 实体表按父索引分组展示：根实体（parent_index 空/0）键为 0 排最前，
// 其余组按父索引升序、组内按 ent_index 升序；组标题行附带父实体名称便于对照，
// 行内父索引列随之省去（信息已由分组标题承载）
const groupedEntities = computed(() => {
  const groups = new Map<number, DeviceEntity[]>();
  for (const e of entities.value) {
    const key = e.parent_index ?? 0;
    const list = groups.get(key);
    if (list) list.push(e);
    else groups.set(key, [e]);
  }
  return Array.from(groups.entries())
    .toSorted((a, b) => a[0] - b[0])
    .map(([parent, list]) => ({
      parent,
      parentEntity:
        parent === 0
          ? null
          : (entities.value.find((x) => x.ent_index === parent) ?? null),
      items: list.toSorted((a, b) => a.ent_index - b.ent_index)
    }));
});

loadData();
</script>

<template>
  <ModalShell size="lg" :embedded="embedded" @close="emit('close')">
    <template #title>
      {{ t("device.entity.title") }} - {{ deviceName }}
      <template v-if="phase === 'ready'">
        ({{ entities.length }} {{ t("common.records") }})
      </template>
    </template>
    <div class="modal-body-scroll">
      <div v-if="phase === 'loading' || phase === 'syncing'" class="modal-loading" role="status" aria-live="polite">
        <div class="spinner"></div>
        <p class="loading-text">
          {{ label(t("device.entity.loading"), t("device.entity.syncing")) }}
        </p>
      </div>
      <div v-else-if="phase === 'error'" class="modal-loading">
        <p class="mac-lldp-text-error">{{ errorMsg }}</p>
      </div>
      <div v-else-if="phase === 'empty'" class="modal-loading">
        <p class="mac-lldp-text-muted">{{ t("device.entity.empty") }}</p>
        <button v-if="!props.readonly" type="button" class="icon-btn btn-primary" :title="t('device.sync_from_snmp')" @click="run(syncData)">
          <NavIcon name="refresh" />
        </button>
      </div>
      <div v-else>
        <div class="tab-toolbar">
          <div class="tab-buttons">
            <button type="button" class="tab-btn" :class="{ active: tab === 'entities' }" @click="tab = 'entities'">
              {{ t("device.entity.tab_entities") }} ({{ entities.length }})
            </button>
            <button type="button" class="tab-btn" :class="{ active: tab === 'sensors' }" @click="tab = 'sensors'">
              {{ t("device.entity.tab_sensors") }} ({{ sensors.length }})
            </button>
          </div>
        </div>

        <table v-if="tab === 'entities'" class="lldp-table entity-table">
          <thead>
            <tr>
              <th class="lldp-col-index">{{ t("device.entity.col_ent_index") }}</th>
              <th>{{ t("device.entity.col_class") }}</th>
              <th>{{ t("device.entity.col_name") }}</th>
              <th>{{ t("device.entity.col_descr") }}</th>
              <th>{{ t("device.entity.col_model") }}</th>
              <th>{{ t("device.entity.col_serial") }}</th>
              <th>{{ t("device.entity.col_mfg") }}</th>
              <th>{{ t("device.entity.col_hw") }}</th>
              <th>{{ t("device.entity.col_fw") }}</th>
              <th>{{ t("device.entity.col_sw") }}</th>
              <th>{{ t("device.entity.col_fru") }}</th>
              <th>{{ t("device.entity.col_interfaces") }}</th>
            </tr>
          </thead>
          <tbody>
            <template v-for="group in groupedEntities" :key="group.parent">
              <tr class="entity-group-row">
                <td colspan="12" class="entity-group-cell">
                  <template v-if="group.parent === 0">{{ t("device.entity.group_root") }}</template>
                  <template v-else>{{ t("device.entity.group_parent") }} {{ group.parent }}</template>
                  <template v-if="group.parentEntity"> · {{ group.parentEntity.name || group.parentEntity.descr }}</template>
                  <span class="entity-group-count">({{ group.items.length }})</span>
                </td>
              </tr>
              <tr v-for="e in group.items" :key="e.ent_index">
                <td class="lldp-index">{{ e.ent_index }}</td>
                <td>
                  <span class="status-badge status-reserved">{{ orDash(e.ent_class) }}</span>
                </td>
                <td class="lldp-port">{{ orDash(e.name) }}</td>
                <td class="lldp-desc" :title="e.descr || ''">{{ orDash(e.descr) }}</td>
                <td>{{ orDash(e.model_name) }}</td>
                <td>{{ orDash(e.serial_num) }}</td>
                <td>{{ orDash(e.mfg_name) }}</td>
                <td>{{ orDash(e.hw_rev) }}</td>
                <td>{{ orDash(e.fw_rev) }}</td>
                <td>{{ orDash(e.sw_rev) }}</td>
                <td>{{ e.is_fru === null ? "-" : (e.is_fru ? t("device.entity.fru_yes") : t("device.entity.fru_no")) }}</td>
                <!-- E13：别名映射出的接口 ifIndex（entAliasMappingIdentifier） -->
                <td class="lldp-port">{{ aliasIfindexes(e).join("、") || "-" }}</td>
              </tr>
            </template>
          </tbody>
        </table>

        <table v-else class="lldp-table">
          <thead>
            <tr>
              <th class="lldp-col-index">{{ t("device.sensors.col_ent_index") }}</th>
              <th>{{ t("device.sensors.col_name") }}</th>
              <th class="lldp-col-index">{{ t("device.sensors.col_type") }}</th>
              <th class="lldp-col-index">{{ t("device.sensors.col_scale") }}</th>
              <th class="lldp-col-index">{{ t("device.sensors.col_precision") }}</th>
              <th>{{ t("device.sensors.col_value") }}</th>
              <th>{{ t("device.sensors.col_unit") }}</th>
              <th class="lldp-col-index">{{ t("device.sensors.col_status") }}</th>
              <th>{{ t("device.sensors.col_updated") }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="sensors.length === 0">
              <td colspan="9" class="lldp-desc">{{ t("device.sensors.empty") }}</td>
            </tr>
            <tr v-for="(s, i) in sensors" :key="`${s.ent_index}-${i}`">
              <td class="lldp-index">{{ s.ent_index }}</td>
              <td class="lldp-port">{{ orDash(s.name) }}</td>
              <td class="lldp-index">{{ orDash(s.sensor_type) }}</td>
              <td class="lldp-index">{{ orDash(s.sensor_scale) }}</td>
              <td class="lldp-index">{{ orDash(s.sensor_precision) }}</td>
              <td>{{ orDash(s.sensor_value) }}</td>
              <td>{{ orDash(s.sensor_unit) }}</td>
              <td class="lldp-index">{{ orDash(s.sensor_status) }}</td>
              <td class="lldp-desc">{{ formatDateTime(s.updated_at) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
    <template v-if="!props.readonly" #footer>
      <button type="button" class="btn-primary" :disabled="syncing" @click="run(syncData)">
        {{ label(t("device.sync_from_snmp"), t("common.syncing")) }}
      </button>
    </template>
  </ModalShell>
</template>
