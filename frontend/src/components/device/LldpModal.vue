<script setup lang="ts">
/**
 * LLDP 邻居弹窗：
 * - 加载设备名 + GET /devices/{id}/lldp-neighbors，表格六列：序号/本地端口/
 *   邻居设备/邻居端口/Chassis ID/系统描述；
 * - 邻居端口展示：neighbor_port_id 非 MAC 格式时优先取 port_id，
 *   否则退回 port_desc，再退回 port_id；
 * - 系统描述列 title 悬停展示全文；
 * - 同步：POST /devices/{id}/lldp/sync 后重新加载；空数据态提供同步按钮。
 */
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { apiGet, apiPost } from "../../api/client";
import { useSyncTimer } from "../../composables/useSyncTimer";
import ModalShell from "../ModalShell.vue";
import NavIcon from "../NavIcon.vue";
import type { DeviceLldp } from "../../types/api/generated/DeviceLldp";
import type { DeviceWithDetails } from "../../types/api/generated/DeviceWithDetails";

const props = defineProps<{ deviceId: string; embedded?: boolean; readonly?: boolean }>();

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();

// loading 初始加载 / syncing 同步中 / ready 就绪 / empty 无数据 / error 失败
type LoadPhase = "loading" | "syncing" | "ready" | "empty" | "error";

const phase = ref<LoadPhase>("loading");
const errorMsg = ref("");
const deviceName = ref("");
const neighbors = ref<DeviceLldp[]>([]);

// SNMP 同步计时反馈：页脚按钮显示「同步中... Ns」，等待页文案同样带已耗时秒数
const { syncing, run, label } = useSyncTimer();

async function loadData(): Promise<void> {
  phase.value = "loading";
  const deviceResult = await apiGet<DeviceWithDetails>(`/api/resources/devices/${props.deviceId}`);
  if (!deviceResult.success) {
    phase.value = "error";
    errorMsg.value = t("device.load_failed");
    return;
  }
  deviceName.value = deviceResult.data?.name || "";

  const result = await apiGet<DeviceLldp[]>(`/api/resources/devices/${props.deviceId}/lldp-neighbors`);
  if (!result.success) {
    phase.value = "error";
    errorMsg.value = t("common.detail_join", { message: t("device.load_lldp_failed"), detail: result.message || "" });
    return;
  }
  neighbors.value = result.data || [];
  phase.value = neighbors.value.length === 0 ? "empty" : "ready";
}

async function syncLldpData(): Promise<void> {
  phase.value = "syncing";
  const result = await apiPost<unknown>(`/api/resources/devices/${props.deviceId}/lldp/sync`, {});
  if (!result.success) {
    phase.value = "error";
    errorMsg.value = t("common.detail_join", { message: t("device.sync_failed"), detail: result.message || "" });
    return;
  }
  await loadData();
}

function isMac(str: string): boolean {
  return /^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$/.test(str);
}

function neighborPortOf(n: DeviceLldp): string {
  if (n.neighbor_port_id && !isMac(n.neighbor_port_id)) {
    return n.neighbor_port_id;
  }
  if (n.neighbor_port_desc) {
    return n.neighbor_port_desc;
  }
  return n.neighbor_port_id || "-";
}

const rows = computed(() =>
  neighbors.value.map((n, i) => ({
    index: i + 1,
    localPort: n.local_port || "-",
    remIndex: String(n.rem_index),
    sysName: n.neighbor_sys_name || "-",
    port: neighborPortOf(n),
    chassisId: n.neighbor_chassis_id || "-",
    // E8：邻居管理地址（lldpRemManAddr，优先 IPv4）
    mgmtAddr: n.neighbor_mgmt_address || "-",
    sysDesc: n.neighbor_sys_desc || "",
    sysDescText: n.neighbor_sys_desc || "-"
  }))
);

loadData();
</script>

<template>
  <ModalShell size="lg" :embedded="embedded" @close="emit('close')">
    <template #title>
      {{ t("device.lldp_neighbors") }} - {{ deviceName }}
      <template v-if="phase === 'ready' || phase === 'empty'">
        ({{ neighbors.length }} {{ t("common.records") }})
      </template>
    </template>
    <div class="modal-body-scroll">
      <div v-if="phase === 'loading' || phase === 'syncing'" class="modal-loading" role="status" aria-live="polite">
        <div class="spinner"></div>
        <p class="loading-text">
          {{ label(t("device.loading_lldp"), t("device.syncing_lldp")) }}
        </p>
      </div>
      <div v-else-if="phase === 'error'" class="modal-loading">
        <p class="mac-lldp-text-error">{{ errorMsg }}</p>
      </div>
      <div v-else-if="phase === 'empty'" class="modal-loading">
        <p class="mac-lldp-text-muted">{{ t("device.no_lldp_data") }}</p>
        <button v-if="!props.readonly" type="button" class="icon-btn btn-primary" :title="t('device.sync_from_snmp')" @click="run(syncLldpData)">
          <NavIcon name="refresh" />
        </button>
      </div>
      <table v-else class="lldp-table">
        <thead>
          <tr>
            <th class="lldp-col-index">{{ t("common.index") }}</th>
            <th>{{ t("device.local_port") }}</th>
            <th>{{ t("device.lldp_rem_index") }}</th>
            <th>{{ t("device.neighbor_device") }}</th>
            <th>{{ t("device.neighbor_port") }}</th>
            <th>Chassis ID</th>
            <th>{{ t("device.neighbor_mgmt_address") }}</th>
            <th>{{ t("device.system_description") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="row in rows" :key="row.index">
            <td class="lldp-index">{{ row.index }}</td>
            <td class="lldp-port">{{ row.localPort }}</td>
            <td>{{ row.remIndex }}</td>
            <td>{{ row.sysName }}</td>
            <td>{{ row.port }}</td>
            <td class="lldp-chassis">{{ row.chassisId }}</td>
            <td class="lldp-chassis">{{ row.mgmtAddr }}</td>
            <td class="lldp-desc" :title="row.sysDesc">{{ row.sysDescText }}</td>
          </tr>
        </tbody>
      </table>
    </div>
    <template v-if="!props.readonly" #footer>
      <button type="button" class="btn-primary" :disabled="syncing" @click="run(syncLldpData)">
        {{ label(t("device.sync_from_snmp"), t("common.syncing")) }}
      </button>
    </template>
  </ModalShell>
</template>
