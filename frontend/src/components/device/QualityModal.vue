<script setup lang="ts">
/**
 * 以太网链路质量弹窗（EtherLike-MIB dot3StatsTable）：
 * - GET /devices/{id}/interface-quality 读库返回最近一轮快照（随趋势轮询
 *   自动更新，无手动同步入口；设备不支持 EtherLike-MIB 时为空）；
 * - 错误/冲突列为累计值，errors_delta/collisions_delta 为最近两轮快照间的
 *   可信增量（NULL 表示回绕/清零/超预算，不可信）。
 */
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import { apiGet } from "../../api/client";
import ModalShell from "../ModalShell.vue";
import { formatDateTime } from "../../utils/formatter";
import type { DeviceInterfaceQuality } from "../../types/api/generated/DeviceInterfaceQuality";

const props = defineProps<{ deviceId: string; deviceName?: string; embedded?: boolean }>();

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();

type LoadPhase = "loading" | "ready" | "empty" | "error";

const phase = ref<LoadPhase>("loading");
const errorMsg = ref("");
const rows = ref<DeviceInterfaceQuality[]>([]);

async function loadData(): Promise<void> {
  phase.value = "loading";
  const result = await apiGet<DeviceInterfaceQuality[]>(
    `/api/resources/devices/${props.deviceId}/interface-quality`
  );
  if (!result.success) {
    phase.value = "error";
    errorMsg.value = `${t("device.quality.load_failed")}: ${result.message || ""}`;
    return;
  }
  rows.value = result.data || [];
  phase.value = rows.value.length === 0 ? "empty" : "ready";
}

function duplexText(d: string | null): string {
  switch (d) {
    case "full":
      return t("device.quality.duplex_full");
    case "half":
      return t("device.quality.duplex_half");
    default:
      return t("device.quality.duplex_unknown");
  }
}

function deltaText(d: number | null): string {
  return d === null ? t("device.quality.no_delta") : String(d);
}

// 冲突合计：单次+多次+迟到+过度四列求和
function collisionTotal(r: DeviceInterfaceQuality): number {
  return (
    r.single_collisions + r.multiple_collisions + r.late_collisions + r.excessive_collisions
  );
}

loadData();
</script>

<template>
  <ModalShell size="xl" :embedded="embedded" @close="emit('close')">
    <template #title>
      {{ t("device.quality.title") }} - {{ deviceName }}
      <template v-if="phase === 'ready'">
        ({{ rows.length }} {{ t("common.records") }})
      </template>
    </template>
    <div class="modal-body-scroll">
      <div v-if="phase === 'loading'" class="modal-loading" role="status" aria-live="polite">
        <div class="spinner"></div>
        <p class="loading-text">{{ t("device.quality.loading") }}</p>
      </div>
      <div v-else-if="phase === 'error'" class="modal-loading">
        <p class="mac-lldp-text-error">{{ errorMsg }}</p>
      </div>
      <div v-else-if="phase === 'empty'" class="modal-loading">
        <p class="mac-lldp-text-muted">{{ t("device.quality.empty") }}</p>
      </div>
      <table v-else class="lldp-table">
        <thead>
          <tr>
            <th>{{ t("device.quality.col_port") }}</th>
            <th>{{ t("device.quality.col_duplex") }}</th>
            <th class="lldp-col-index">{{ t("device.quality.col_fcs") }}</th>
            <th class="lldp-col-index">{{ t("device.quality.col_align") }}</th>
            <th class="lldp-col-index">{{ t("device.quality.col_symbol") }}</th>
            <th class="lldp-col-index">{{ t("device.quality.col_carrier") }}</th>
            <th class="lldp-col-index">{{ t("device.quality.col_toolong") }}</th>
            <th class="lldp-col-index">{{ t("device.quality.col_collisions") }}</th>
            <th class="lldp-col-index">{{ t("device.quality.col_err_delta") }}</th>
            <th class="lldp-col-index">{{ t("device.quality.col_col_delta") }}</th>
            <th>{{ t("device.quality.collected_at") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="r in rows" :key="r.id">
            <td class="lldp-port">{{ r.if_name || `#${r.if_index}` }}</td>
            <td>{{ duplexText(r.duplex_status) }}</td>
            <td class="lldp-index">{{ r.fcs_errors }}</td>
            <td class="lldp-index">{{ r.alignment_errors }}</td>
            <td class="lldp-index">{{ r.symbol_errors }}</td>
            <td class="lldp-index">{{ r.carrier_sense_errors }}</td>
            <td class="lldp-index">{{ r.frame_too_longs }}</td>
            <td class="lldp-index">{{ collisionTotal(r) }}</td>
            <td class="lldp-index">{{ deltaText(r.errors_delta) }}</td>
            <td class="lldp-index">{{ deltaText(r.collisions_delta) }}</td>
            <td class="col-center">{{ formatDateTime(r.collected_at) }}</td>
          </tr>
        </tbody>
      </table>
    </div>
  </ModalShell>
</template>
