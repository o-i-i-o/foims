<script setup lang="ts">
/**
 * STP 运行状态弹窗（BRIDGE-MIB dot1dStp 组）：
 * - GET /devices/{id}/stp 返回桥标量 + 端口表（非网桥设备两字段均为空）；
 * - 端口状态徽标：forwarding(绿)/learning+listening(黄)/blocking(橙)/
 *   disabled+broken(红)，阻塞口与频繁拓扑变更是环路风险信号；
 * - 同步：POST /devices/{id}/stp/sync（系统任务 snmp_inventory_sync 的 stp
 *   段共用同一落库实现）。
 */
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import { apiGet, apiPost } from "../../api/client";
import ModalShell from "../ModalShell.vue";
import { useSyncTimer } from "../../composables/useSyncTimer";
import NavIcon from "../NavIcon.vue";
import { formatDateTime } from "../../utils/formatter";
import type { DeviceStpView } from "../../types/api/generated/DeviceStpView";

const props = defineProps<{ deviceId: string; deviceName?: string; embedded?: boolean; readonly?: boolean }>();

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();

type LoadPhase = "loading" | "syncing" | "ready" | "empty" | "error";

const phase = ref<LoadPhase>("loading");
const errorMsg = ref("");
const stp = ref<DeviceStpView | null>(null);

const { syncing, run, label } = useSyncTimer();

async function loadData(): Promise<void> {
  phase.value = "loading";
  const result = await apiGet<DeviceStpView>(`/api/resources/devices/${props.deviceId}/stp`);
  if (!result.success) {
    phase.value = "error";
    errorMsg.value = `${t("device.stp.load_failed")}: ${result.message || ""}`;
    return;
  }
  stp.value = result.data || null;
  phase.value = stp.value?.bridge || (stp.value?.ports.length ?? 0) > 0 ? "ready" : "empty";
}

async function syncData(): Promise<void> {
  phase.value = "syncing";
  const result = await apiPost<DeviceStpView>(
    `/api/resources/devices/${props.deviceId}/stp/sync`,
    {}
  );
  if (!result.success) {
    phase.value = "error";
    errorMsg.value = `${t("device.stp.sync_failed")}: ${result.message || ""}`;
    return;
  }
  await loadData();
}

// dot1dStpPortState → 徽标配色：转发=正常，阻塞/断开=环路风险
function stateClass(state: string | null): string {
  switch (state) {
    case "forwarding":
      return "status-active";
    case "learning":
    case "listening":
      return "status-reserved";
    case "blocking":
    case "broken":
    case "disabled":
      return "status-inactive";
    default:
      return "status-reserved";
  }
}

function rootPortText(): string {
  const rp = stp.value?.bridge?.root_port ?? 0;
  return rp === 0 ? t("device.stp.root") : `#${rp}`;
}

loadData();
</script>

<template>
  <ModalShell size="lg" :embedded="embedded" @close="emit('close')">
    <template #title>
      {{ t("device.stp.title") }} - {{ deviceName }}
    </template>
    <div class="modal-body-scroll">
      <div v-if="phase === 'loading' || phase === 'syncing'" class="modal-loading" role="status" aria-live="polite">
        <div class="spinner"></div>
        <p class="loading-text">
          {{ label(t("device.stp.loading"), t("device.stp.syncing")) }}
        </p>
      </div>
      <div v-else-if="phase === 'error'" class="modal-loading">
        <p class="mac-lldp-text-error">{{ errorMsg }}</p>
      </div>
      <div v-else-if="phase === 'empty'" class="modal-loading">
        <p class="mac-lldp-text-muted">{{ t("device.stp.empty") }}</p>
        <button v-if="!props.readonly" type="button" class="icon-btn btn-primary" :title="t('device.sync_from_snmp')" @click="run(syncData)">
          <NavIcon name="refresh" />
        </button>
      </div>
      <template v-else-if="stp">
        <div class="stp-bridge-info">
          <div class="stp-info-row"><span class="stp-info-label">{{ t("device.stp.priority") }}</span>{{ stp.bridge?.bridge_priority ?? "-" }}</div>
          <div class="stp-info-row"><span class="stp-info-label">{{ t("device.stp.root") }}</span>{{ stp.bridge?.designated_root || "-" }}</div>
          <div class="stp-info-row"><span class="stp-info-label">{{ t("device.stp.root_cost") }}</span>{{ stp.bridge?.root_cost ?? "-" }}</div>
          <div class="stp-info-row"><span class="stp-info-label">{{ t("device.stp.root_port") }}</span>{{ rootPortText() }}</div>
          <div class="stp-info-row"><span class="stp-info-label">{{ t("device.stp.top_changes") }}</span>{{ stp.bridge?.top_changes ?? "-" }}</div>
          <div class="stp-info-row"><span class="stp-info-label">{{ t("device.stp.since_top_change") }}</span>{{ stp.bridge?.time_since_top_change_secs ?? "-" }} s</div>
          <div class="stp-info-row"><span class="stp-info-label">{{ t("device.stp.collected_at") }}</span>{{ formatDateTime(stp.bridge?.collected_at ?? null) }}</div>
        </div>
        <table class="lldp-table">
          <thead>
            <tr>
              <th>{{ t("device.stp.col_port") }}</th>
              <th>{{ t("device.stp.col_state") }}</th>
              <th>{{ t("device.stp.col_enable") }}</th>
              <th class="lldp-col-index">{{ t("device.stp.col_cost") }}</th>
              <th>{{ t("device.stp.col_designated") }}</th>
              <th class="lldp-col-index">{{ t("device.stp.col_transitions") }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="p in stp.ports" :key="p.id">
              <td class="lldp-port">{{ p.if_name || `#${p.if_index}` }}</td>
              <td><span class="status-badge" :class="stateClass(p.state)">{{ p.state || "-" }}</span></td>
              <td>{{ p.enable || "-" }}</td>
              <td class="lldp-index">{{ p.path_cost ?? "-" }}</td>
              <td class="lldp-port">{{ p.designated_bridge || "-" }}</td>
              <td class="lldp-index">{{ p.forward_transitions ?? "-" }}</td>
            </tr>
          </tbody>
        </table>
      </template>
    </div>
    <template v-if="!props.readonly" #footer>
      <button type="button" class="btn-primary" :disabled="syncing" @click="run(syncData)">
        {{ label(t("device.sync_from_snmp"), t("common.syncing")) }}
      </button>
    </template>
  </ModalShell>
</template>

<style scoped>
/* 桥级标量摘要区：标签列固定宽度对齐，数据行随内容自适应 */
.stp-bridge-info {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
  margin-bottom: 0.75rem;
  padding: 0.5rem 0.75rem;
  border: 1px solid var(--border-color, #ddd);
  border-radius: 6px;
}

.stp-info-row {
  display: flex;
  gap: 0.75rem;
}

.stp-info-label {
  flex: 0 0 10rem;
  color: var(--text-secondary, #666);
}
</style>
