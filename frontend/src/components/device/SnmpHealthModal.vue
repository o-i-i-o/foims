<script setup lang="ts">
/**
 * SNMP 轮询健康弹窗（趋势轮询路径 5 分钟一轮自动维护）：
 * - GET /devices/{id}/snmp-status 返回状态行 + 24h/7d 可用率聚合；
 * - 可用率 = 计划轮询次数/成功次数（维护窗口与人工禁用由分母口径排除：
 *   人工禁用主机不参与轮询，poll_enabled=false）；
 * - 无手动同步入口：状态随轮询自动生成。
 */
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import { apiGet } from "../../api/client";
import ModalShell from "../ModalShell.vue";
import { formatDateTime } from "../../utils/formatter";
import type { DeviceSnmpHealth } from "../../types/api/generated/DeviceSnmpHealth";

const props = defineProps<{ deviceId: string; deviceName?: string; embedded?: boolean }>();

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();

type LoadPhase = "loading" | "ready" | "empty" | "error";

const phase = ref<LoadPhase>("loading");
const errorMsg = ref("");
const health = ref<DeviceSnmpHealth | null>(null);

async function loadData(): Promise<void> {
  phase.value = "loading";
  const result = await apiGet<DeviceSnmpHealth>(
    `/api/resources/devices/${props.deviceId}/snmp-status`
  );
  if (!result.success) {
    phase.value = "error";
    errorMsg.value = `${t("device.snmp_health.load_failed")}: ${result.message || ""}`;
    return;
  }
  health.value = result.data || null;
  phase.value = health.value?.status.last_poll_at ? "ready" : "empty";
}

function pctText(v: number | null): string {
  return v === null ? "-" : `${v.toFixed(2)}%`;
}

function timeText(v: string | null): string {
  return v ? formatDateTime(v) : t("device.snmp_health.never");
}

/** 设备时间偏差文案：≤60s 正常，超限显示偏差秒数（含方向） */
function timeSyncText(offsetSecs: number | null): string {
  if (offsetSecs === null) {
    return "-";
  }
  if (Math.abs(offsetSecs) <= 60) {
    return t("device.snmp_health.time_sync_ok");
  }
  return t("device.snmp_health.time_sync_skew", { offset: offsetSecs });
}

loadData();
</script>

<template>
  <ModalShell size="md" :embedded="embedded" @close="emit('close')">
    <template #title>
      {{ t("device.snmp_health.title") }} - {{ deviceName }}
    </template>
    <div class="modal-body-scroll">
      <div v-if="phase === 'loading'" class="modal-loading" role="status" aria-live="polite">
        <div class="spinner"></div>
        <p class="loading-text">{{ t("device.snmp_health.loading") }}</p>
      </div>
      <div v-else-if="phase === 'error'" class="modal-loading">
        <p class="mac-lldp-text-error">{{ errorMsg }}</p>
      </div>
      <div v-else-if="phase === 'empty'" class="modal-loading">
        <p class="mac-lldp-text-muted">{{ t("device.snmp_health.empty") }}</p>
      </div>
      <div v-else-if="health" class="health-info">
        <div class="health-row">
          <span class="health-label">{{ t("device.snmp_health.poll_enabled") }}</span>
          <span class="status-badge" :class="health.status.poll_enabled ? 'status-active' : 'status-inactive'">
            {{ health.status.poll_enabled ? t("device.poe.admin_enabled") : t("device.poe.admin_disabled") }}
          </span>
        </div>
        <div class="health-row"><span class="health-label">{{ t("device.snmp_health.last_poll") }}</span>{{ timeText(health.status.last_poll_at) }}</div>
        <div class="health-row"><span class="health-label">{{ t("device.snmp_health.last_success") }}</span>{{ timeText(health.status.last_success_at) }}</div>
        <div class="health-row"><span class="health-label">{{ t("device.snmp_health.rtt") }}</span>{{ health.status.rtt_ms === null ? "-" : `${health.status.rtt_ms} ${t("device.snmp_health.rtt_unit")}` }}</div>
        <!-- F5 时间同步：偏差 ≤60s 视为正常；不可解析/未采集显示占位 -->
        <div class="health-row">
          <span class="health-label">{{ t("device.snmp_health.time_sync") }}</span>{{ timeSyncText(health.status.time_offset_secs) }}
        </div>
        <div class="health-row"><span class="health-label">{{ t("device.snmp_health.consecutive_failures") }}</span>{{ health.status.consecutive_failures }}</div>
        <div class="health-row"><span class="health-label">{{ t("device.snmp_health.last_error") }}</span>{{ health.status.last_error || "-" }}</div>
        <div class="health-row">
          <span class="health-label">{{ t("device.snmp_health.availability_24h") }}</span>
          {{ pctText(health.availability.availability_24h) }}
          <span class="health-sub">{{ t("device.snmp_health.planned", { planned: health.availability.planned_24h, success: health.availability.success_24h }) }}</span>
        </div>
        <div class="health-row">
          <span class="health-label">{{ t("device.snmp_health.availability_7d") }}</span>
          {{ pctText(health.availability.availability_7d) }}
          <span class="health-sub">{{ t("device.snmp_health.planned", { planned: health.availability.planned_7d, success: health.availability.success_7d }) }}</span>
        </div>
      </div>
    </div>
  </ModalShell>
</template>

<style scoped>
/* 健康信息为行式摘要布局，标签列固定宽度对齐 */
.health-info {
  display: flex;
  flex-direction: column;
  gap: 0.4rem;
  padding: 0.5rem 0.75rem;
}

.health-row {
  display: flex;
  align-items: baseline;
  gap: 0.75rem;
}

.health-label {
  flex: 0 0 10rem;
  color: var(--text-secondary, #666);
}

.health-sub {
  color: var(--text-secondary, #999);
  font-size: 0.85em;
}
</style>
