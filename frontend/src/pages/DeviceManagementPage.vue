<script setup lang="ts">
/**
 * 设备管理：设备级运行观测与网络定位主表。
 *
 * 一台台账设备一行，主 IP/MAC 与位置来自资源关系；CPU/内存/磁盘/温度、
 * 启停和删除作用于具体采集来源。操作系统、架构、版本和全部 IP 只在详情
 * 中展示。原主机监控的阈值、SNMP 事件、未知设备、定位与调试工具保留。
 */
import { computed, onBeforeUnmount, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useMutation, useQueryClient } from "@tanstack/vue-query";
import { useRoute, useRouter } from "vue-router";
import { apiDelete, apiPatch } from "../api/client";
import {
  onThSort,
  onThSortKeydown,
  seqIndex,
  sortAria,
  sortClass,
  usePagedList
} from "../composables/usePagedList";
import { formatTime } from "../utils/formatter";
import { DEVICE_TYPE_OPTIONS, getDeviceTypeName } from "../config/deviceOptions";
import { showToast } from "../composables/useToast";
import { queryKeys } from "../utils/queryKeys";
import { useAuthStore } from "../stores/auth";
import { canViewAgentMonitoring, canWriteResource } from "../utils/permissions";
import { getHiddenSections } from "../utils/roleCapabilities";
import { useLiveAgents } from "../composables/useLiveAgents";
import type { DeviceManagementItem } from "../types/api/generated/DeviceManagementItem";
import type { LiveSummaryRow } from "../types/api/generated/LiveSummaryRow";
import ConfirmModal from "../components/ConfirmModal.vue";
import NavIcon from "../components/NavIcon.vue";
import OrgRoomFilter from "../components/OrgRoomFilter.vue";
import Pagination from "../components/Pagination.vue";
import PageActions from "../components/PageActions.vue";
import ThSearch from "../components/ThSearch.vue";
import AgentDetailModal from "../components/agents/AgentDetailModal.vue";
import AgentThresholdModal from "../components/agents/AgentThresholdModal.vue";
import AgentUsageBar from "../components/agents/AgentUsageBar.vue";
import DebugModal from "../components/agents/DebugModal.vue";
import DeviceNetworkPanel from "../components/device/DeviceNetworkPanel.vue";
import DeviceSnmpModal from "../components/device/DeviceSnmpModal.vue";
import LocateModal from "../components/device/LocateModal.vue";
import SnmpEventsModal from "../components/device/SnmpEventsModal.vue";
import UnknownDevicesModal from "../components/device/UnknownDevicesModal.vue";
import PullMacModal from "../components/ip/PullMacModal.vue";
import ModalShell from "../components/ModalShell.vue";

const REFRESH_INTERVAL_MS = 30_000;
const DEFAULT_PAGE_SIZE = 20;

const { t } = useI18n();
const queryClient = useQueryClient();
const auth = useAuthStore();
const router = useRouter();
const route = useRoute();
const canViewMonitoring = computed(() => canViewAgentMonitoring(auth.role));
const canPullMac = computed(() => canWriteResource(auth.role));

const status = ref("");
const deviceType = ref("");
const orgId = ref("");
const roomId = ref("");
const keywordDraft = ref("");
const keyword = ref("");
const deepLinkDeviceId = ref(
  typeof route.query.device_id === "string" ? route.query.device_id : ""
);

const list = usePagedList<DeviceManagementItem>({
  tag: queryKeys.deviceManagement,
  defaultPageSize: DEFAULT_PAGE_SIZE,
  defaultSortBy: "display_name",
  refetchInterval: REFRESH_INTERVAL_MS,
  extraKey: computed(() => ({
    status: status.value,
    device_type: deviceType.value,
    org_id: orgId.value,
    room_id: roomId.value,
    search: keyword.value,
    device_id: deepLinkDeviceId.value,
    role: auth.role
  })),
  buildUrl: (page, pageSize, sortBy, sortOrder) => {
    const params = new URLSearchParams({
      page: String(page),
      page_size: String(pageSize),
      sort_by: sortBy,
      sort_order: sortOrder
    });
    if (status.value) {
      params.set("status", status.value);
    }
    if (deviceType.value) {
      params.set("device_type", deviceType.value);
    }
    if (orgId.value) {
      params.set("org_id", orgId.value);
    }
    if (roomId.value) {
      params.set("room_id", roomId.value);
    }
    if (keyword.value) {
      params.set("search", keyword.value);
    }
    if (deepLinkDeviceId.value) {
      params.set("device_id", deepLinkDeviceId.value);
    }
    return `/api/resources/device-management?${params.toString()}`;
  }
});

function querySignature(): string {
  return `${status.value}\u0000${deviceType.value}\u0000${keyword.value}\u0000${list.page}`;
}
let committedSignature = querySignature();

function applyFilters(): void {
  keyword.value = keywordDraft.value.trim();
  list.page = 1;
  const signature = querySignature();
  if (signature === committedSignature) {
    list.refetch();
  }
  committedSignature = signature;
}

let searchTimer: number | undefined;
watch(keywordDraft, () => {
  window.clearTimeout(searchTimer);
  searchTimer = window.setTimeout(() => {
    if (keywordDraft.value.trim() !== keyword.value) {
      applyFilters();
    }
  }, 400);
});
onBeforeUnmount(() => window.clearTimeout(searchTimer));

watch([orgId, roomId], () => {
  list.page = 1;
});

const STATUS_META: Record<string, { dot: string; labelKey: string }> = {
  active: { dot: "agent-dot-active", labelKey: "agents.status_active" },
  online: { dot: "agent-dot-active", labelKey: "agents.status_active" },
  offline: { dot: "agent-dot-offline", labelKey: "agents.status_offline" },
  inactive: { dot: "agent-dot-offline", labelKey: "ip.status_inactive" },
  disabled: { dot: "agent-dot-disabled", labelKey: "agents.status_disabled" },
  unknown: { dot: "agent-dot-disabled", labelKey: "common.unknown" }
};

const SOURCE_LABEL_KEYS: Record<string, string> = {
  snmp: "agents.source_snmp",
  ipmi: "agents.source_ipmi",
  agent: "agents.source_agent"
};

function sourceBadgeText(source: string | null | undefined): string | null {
  const key = source ? SOURCE_LABEL_KEYS[source] : undefined;
  return key ? t(key) : null;
}

function statusText(row: DeviceManagementItem): string {
  const value = row.status ?? "unknown";
  return t(STATUS_META[value]?.labelKey ?? "common.unknown");
}

function statusDot(row: DeviceManagementItem): string {
  const value = row.status ?? "unknown";
  return STATUS_META[value]?.dot ?? "agent-dot-disabled";
}

function locationText(row: DeviceManagementItem): string {
  if (!row.room_name) {
    return "-";
  }
  if (row.workstation_name) {
    return t("ip.location_with_workstation", {
      room: row.room_name,
      workstation: row.workstation_name
    });
  }
  if (row.cabinet_name || row.start_u != null) {
    const position = row.cabinet_name || "";
    const u = row.start_u == null
      ? ""
      : row.end_u != null && row.end_u !== row.start_u
        ? `${row.start_u}-${row.end_u}U`
        : `${row.start_u}U`;
    return [row.room_name, [position, u].filter(Boolean).join("-")].filter(Boolean).join(" / ");
  }
  return row.room_name;
}

function formatTemp(temp: number | string | null | undefined): string {
  if (temp == null || !Number.isFinite(Number(temp))) {
    return "-";
  }
  return `${Number(temp).toFixed(1)}℃`;
}

function rowKey(row: DeviceManagementItem): string {
  return row.device_id ?? row.independent_host_id ?? row.display_name;
}

const watchedDeviceIds = computed(() => {
  const ids: string[] = [];
  for (const row of list.items) {
    if (!row.monitor) {
      continue;
    }
    if (row.device_id) {
      ids.push(row.device_id);
    }
    ids.push(...row.monitor.host_ids);
  }
  return [...new Set(ids)];
});

const {
  devices: liveDevices,
  connected: liveConnected,
  connecting: liveConnecting
} = useLiveAgents(canViewMonitoring, {
  scope: "agents",
  deviceIds: watchedDeviceIds
});

const liveBySourceDevice = computed(() => {
  const map = new Map<string, LiveSummaryRow>();
  for (const row of liveDevices.value) {
    map.set(`${row.source}|${row.device_id}`, row);
  }
  return map;
});

function liveRows(
  row: DeviceManagementItem,
  sourceOrder: Array<"agent" | "snmp" | "ipmi"> = ["agent", "snmp", "ipmi"]
): LiveSummaryRow[] {
  if (!row.monitor) {
    return [];
  }
  const rows: LiveSummaryRow[] = [];
  for (const source of sourceOrder) {
    if (source === "agent") {
      for (const hostId of row.monitor.host_ids) {
        const live = liveBySourceDevice.value.get(`agent|${hostId}`);
        if (live) {
          rows.push(live);
        }
      }
    } else if (row.device_id) {
      const live = liveBySourceDevice.value.get(`${source}|${row.device_id}`);
      if (live) {
        rows.push(live);
      }
    }
  }
  return rows;
}

function liveMetric(
  row: DeviceManagementItem,
  pick: (live: LiveSummaryRow) => number | null,
  fallback: number | null | undefined
): number | null {
  for (const live of liveRows(row)) {
    const value = pick(live);
    if (value != null && Number.isFinite(value)) {
      return value;
    }
  }
  return fallback ?? null;
}

function liveCpu(row: DeviceManagementItem): number | null {
  for (const live of liveRows(row)) {
    if (live.source === "agent" && live.cpu_usage_pct != null) {
      return live.cpu_usage_pct;
    }
  }
  return liveMetric(row, (live) => live.cpu_usage_pct, row.monitor?.cpu_usage);
}

function liveMem(row: DeviceManagementItem): number | null {
  for (const live of liveRows(row)) {
    if (live.source === "agent" && live.mem_usage_pct != null) {
      return live.mem_usage_pct;
    }
  }
  return liveMetric(row, (live) => live.mem_usage_pct, row.monitor?.mem_usage_pct);
}

function liveDisk(row: DeviceManagementItem): number | null {
  for (const live of liveRows(row)) {
    if (live.source === "agent" && live.disk_usage_pct != null) {
      return live.disk_usage_pct;
    }
  }
  return liveMetric(row, (live) => live.disk_usage_pct, row.monitor?.disk_usage_pct);
}

function liveTemp(row: DeviceManagementItem): number | null {
  for (const live of liveRows(row, ["ipmi", "snmp", "agent"])) {
    const value = live.temperature_c;
    if (value != null && Number.isFinite(value)) {
      return value;
    }
  }
  return row.monitor?.max_temp ?? null;
}

function lastSeen(row: DeviceManagementItem): string | null {
  const latest = liveRows(row)
    .map((live) => live.collected_at)
    .filter(Boolean)
    .toSorted()
    .at(-1);
  return latest ?? row.last_activity_at;
}

interface MonitorSelection {
  hostId: string;
  source: string;
  status: string;
}

interface DeleteTarget extends MonitorSelection {
  deviceName: string;
}

const detailRow = ref<DeviceManagementItem | null>(null);
const activeMonitor = ref<MonitorSelection | null>(null);
const networkOnlyDeviceId = ref<string | null>(null);
const snmpTarget = ref<{ deviceId: string; deviceName: string } | null>(null);
const showThreshold = ref(false);
const deleteTarget = ref<DeleteTarget | null>(null);

const statusMutation = useMutation({
  mutationFn: ({ id, next }: { id: string; next: string }) =>
    apiPatch(`/api/agents/${id}`, { status: next }),
  onSuccess: (result, variables) => {
    if (result.success) {
      showToast(t("agents.status_updated"), "success");
      if (activeMonitor.value?.hostId === variables.id) {
        activeMonitor.value.status = variables.next;
      }
      void queryClient.invalidateQueries({ queryKey: ["agent-detail", variables.id] });
      void queryClient.invalidateQueries({ queryKey: queryKeys.deviceManagement });
      void queryClient.invalidateQueries({ queryKey: queryKeys.agents });
      return;
    }
    showToast(result.message || t("common.operation_failed"), "error");
  }
});

const deleteMutation = useMutation({
  mutationFn: (id: string) => apiDelete(`/api/agents/${id}`),
  onSuccess: (result, deletedId) => {
    if (result.success) {
      showToast(t("common.delete_success"), "success");
      if (activeMonitor.value?.hostId === deletedId) {
        closeDetail();
      }
      void queryClient.invalidateQueries({ queryKey: queryKeys.deviceManagement });
      void queryClient.invalidateQueries({ queryKey: queryKeys.agents });
      return;
    }
    showToast(result.message || t("common.delete_failed"), "error");
  }
});

function openDetail(row: DeviceManagementItem): void {
  networkOnlyDeviceId.value = null;
  if (canViewMonitoring.value && row.monitor) {
    detailRow.value = row;
    activeMonitor.value = {
      hostId: row.monitor.primary_host_id,
      source: row.monitor.primary_source,
      status: row.monitor.status
    };
  } else if (row.device_id) {
    networkOnlyDeviceId.value = row.device_id;
  }
  if (deepLinkDeviceId.value) {
    deepLinkDeviceId.value = "";
    void router.replace({ name: "device_management" });
  }
}

/** 仪表盘最近 IP 深链：精确过滤到该设备后自动打开详情。 */
watch(
  () => [deepLinkDeviceId.value, list.items] as const,
  ([deviceId, items]) => {
    if (!deviceId || detailRow.value || networkOnlyDeviceId.value) {
      return;
    }
    const row = items.find((item) => item.device_id === deviceId);
    if (row) {
      openDetail(row);
    }
  },
  { immediate: true }
);

watch(
  () => route.query.device_id,
  (deviceId) => {
    const next = typeof deviceId === "string" ? deviceId : "";
    if (next === deepLinkDeviceId.value) {
      return;
    }
    closeDetail();
    deepLinkDeviceId.value = next;
    list.page = 1;
  }
);

function closeDetail(): void {
  detailRow.value = null;
  activeMonitor.value = null;
  networkOnlyDeviceId.value = null;
}

function openSnmp(row: DeviceManagementItem): void {
  if (!row.device_id) {
    return;
  }
  snmpTarget.value = { deviceId: row.device_id, deviceName: row.display_name };
}

function confirmDelete(row: DeviceManagementItem): void {
  if (!row.monitor) {
    return;
  }
  deleteTarget.value = {
    hostId: row.monitor.primary_host_id,
    source: row.monitor.primary_source,
    status: row.monitor.status,
    deviceName: row.display_name
  };
}

function confirmDeleteActive(): void {
  if (!detailRow.value || !activeMonitor.value) {
    return;
  }
  deleteTarget.value = {
    ...activeMonitor.value,
    deviceName: detailRow.value.display_name
  };
}

function handleDeleteConfirmed(): void {
  const target = deleteTarget.value;
  deleteTarget.value = null;
  if (target) {
    deleteMutation.mutate(target.hostId);
  }
}

const eventsModal = reactive({ open: false });
const unknownModal = reactive({ open: false });
const locateModal = reactive({ open: false });
const debugModal = reactive({ open: false });
const pullMacOpen = ref(false);
const canOpenSourceDevice = !getHiddenSections().includes("resources");

function openPullMac(): void {
  if (canPullMac.value) {
    pullMacOpen.value = true;
  }
}

watch(canPullMac, allowed => {
  if (!allowed) {
    pullMacOpen.value = false;
  }
});

watch(canViewMonitoring, allowed => {
  if (!allowed) {
    closeDetail();
    deleteTarget.value = null;
    showThreshold.value = false;
    eventsModal.open = false;
    debugModal.open = false;
  }
});

watch(() => auth.role, () => {
  list.page = 1;
  void queryClient.removeQueries({ queryKey: queryKeys.deviceManagement });
});

async function openSourceDevice(deviceId: string): Promise<void> {
  unknownModal.open = false;
  await router.push({ name: "resources", query: { edit_device: deviceId } });
}

function onNetworkChanged(): void {
  void queryClient.invalidateQueries({ queryKey: queryKeys.ip });
  void queryClient.invalidateQueries({ queryKey: queryKeys.deviceManagement });
}
</script>

<template>
  <section id="device-management" class="content-section active" :aria-label="t('nav.device_management')">
    <PageActions>
      <span
        v-if="canViewMonitoring"
        class="agent-live-state"
        :class="liveConnected ? 'is-on' : liveConnecting ? 'is-connecting' : 'is-off'"
      >
        <span class="agent-live-dot" aria-hidden="true"></span>
        {{ liveConnected ? t("agents.live_connected") : liveConnecting ? t("agents.live_connecting") : t("agents.live_disconnected") }}
      </span>
      <button type="button" class="btn btn-secondary btn-sm" @click="list.refetch()">{{ t("common.refresh") }}</button>
      <button v-if="canPullMac" type="button" class="btn btn-secondary btn-sm" @click="openPullMac">
        {{ t("ip.pull_short") }}
      </button>
      <template v-if="canViewMonitoring">
        <button type="button" class="btn btn-secondary btn-sm" @click="showThreshold = true">{{ t("agents.alert_threshold") }}</button>
        <button type="button" class="btn btn-secondary btn-sm" @click="eventsModal.open = true">{{ t("device.snmp_events.title") }}</button>
        <button type="button" class="btn btn-secondary btn-sm" @click="unknownModal.open = true">{{ t("device.unknown_devices.title") }}</button>
        <button type="button" class="btn btn-secondary btn-sm" @click="locateModal.open = true">{{ t("device.locate.title") }}</button>
        <button type="button" class="btn btn-secondary btn-sm" @click="debugModal.open = true">{{ t("debug.title") }}</button>
      </template>
      <OrgRoomFilter
        v-model:org-id="orgId"
        v-model:room-id="roomId"
        :empty-org-label="t('organization.all_orgs')"
        :empty-room-label="t('room.all_rooms')"
      />
    </PageActions>

    <div class="table-container">
      <table id="device-management-table" class="data-table" :aria-label="t('nav.device_management')">
        <thead>
          <tr>
            <th>{{ t("common.index") }}</th>
            <th
              class="sortable th-searchable"
              :class="sortClass(list, 'status')"
              :aria-sort="sortAria(list, 'status')"
              tabindex="0"
              @click="onThSort($event, list, 'status')"
              @keydown="onThSortKeydown($event, list, 'status')"
            >
              <span class="th-filter-label">
                {{ t("common.status") }}
                <select
                  v-model="status"
                  class="th-filter-select"
                  :aria-label="t('agents.filter_status')"
                  @change="applyFilters"
                  @click.stop
                >
                  <option value="">{{ t("common.all") }}</option>
                  <option value="active">{{ t("agents.status_active") }}</option>
                  <option value="offline">{{ t("agents.status_offline") }}</option>
                  <option v-if="canViewMonitoring" value="disabled">{{ t("agents.status_disabled") }}</option>
                  <option value="unknown">{{ t("common.unknown") }}</option>
                </select>
              </span>
            </th>
            <th
              class="sortable th-searchable"
              :class="sortClass(list, 'display_name')"
              :aria-sort="sortAria(list, 'display_name')"
              tabindex="0"
              @click="onThSort($event, list, 'display_name')"
              @keydown="onThSortKeydown($event, list, 'display_name')"
            >
              <span>{{ t("agents.col_hostname") }}</span>
              <ThSearch v-model="keywordDraft" :aria-label="t('agents.search_placeholder')" />
            </th>
            <th
              class="sortable"
              :class="sortClass(list, 'primary_ip')"
              :aria-sort="sortAria(list, 'primary_ip')"
              tabindex="0"
              @click="onThSort($event, list, 'primary_ip')"
              @keydown="onThSortKeydown($event, list, 'primary_ip')"
            >
              {{ t("devices_management.primary_ip_mac") }}
            </th>
            <th
              class="sortable"
              :class="sortClass(list, 'room_name')"
              :aria-sort="sortAria(list, 'room_name')"
              tabindex="0"
              @click="onThSort($event, list, 'room_name')"
              @keydown="onThSortKeydown($event, list, 'room_name')"
            >
              {{ t("ip.location") }}
            </th>
            <th
              class="sortable"
              :class="sortClass(list, 'device_type')"
              :aria-sort="sortAria(list, 'device_type')"
              tabindex="0"
              @click="onThSort($event, list, 'device_type')"
              @keydown="onThSortKeydown($event, list, 'device_type')"
            >
              <span class="th-filter-label">
                {{ t("common.type") }}
                <select
                  v-model="deviceType"
                  class="th-filter-select"
                  :aria-label="t('common.type')"
                  @change="applyFilters"
                  @click.stop
                >
                  <option value="">{{ t("common.all") }}</option>
                  <option v-for="option in DEVICE_TYPE_OPTIONS" :key="option.value" :value="option.value">
                    {{ t(option.labelKey) }}
                  </option>
                </select>
              </span>
            </th>
            <th>{{ t("agents.col_cpu") }}</th>
            <th>{{ t("agents.col_memory") }}</th>
            <th>{{ t("agents.col_disk") }}</th>
            <th>{{ t("agents.col_temp") }}</th>
            <th
              class="sortable"
              :class="sortClass(list, 'last_activity_at')"
              :aria-sort="sortAria(list, 'last_activity_at')"
              tabindex="0"
              @click="onThSort($event, list, 'last_activity_at')"
              @keydown="onThSortKeydown($event, list, 'last_activity_at')"
            >
              {{ t("devices_management.last_activity") }}
            </th>
            <th>{{ t("common.actions") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="list.isError" class="empty-row">
            <td colspan="12" class="text-center">{{ list.errorMessage }}</td>
          </tr>
          <tr v-else-if="list.items.length === 0" class="empty-row">
            <td colspan="12" class="text-center">{{ t("agents.no_data") }}</td>
          </tr>
          <tr v-for="(row, index) in list.items" v-else :key="rowKey(row)">
            <td>{{ seqIndex(list, index) }}</td>
            <td>
              <span class="agent-status-wrap">
                <span class="agent-status-dot" :class="statusDot(row)" aria-hidden="true"></span>
                {{ statusText(row) }}
              </span>
            </td>
            <td>
              <span>{{ row.display_name }}</span>
              <span v-if="row.monitor" class="agent-source-badge">{{ sourceBadgeText(row.monitor.primary_source) }}</span>
              <span v-if="!row.device_id" class="agent-host-label">{{ t("devices_management.unlinked_host") }}</span>
              <span v-else-if="row.ip_count > 1" class="agent-host-label">
                {{ t("devices_management.ip_count", { count: row.ip_count }) }}
              </span>
            </td>
            <td>
              <div>{{ row.primary_ip || "-" }}</div>
              <small class="device-secondary-text">{{ row.primary_mac || "-" }}</small>
            </td>
            <td>{{ locationText(row) }}</td>
            <td>
              {{ row.device_type ? getDeviceTypeName(t, row.device_type) : t("devices_management.unregistered") }}
            </td>
            <td><AgentUsageBar :value="canViewMonitoring ? liveCpu(row) : null" /></td>
            <td><AgentUsageBar :value="canViewMonitoring ? liveMem(row) : null" /></td>
            <td><AgentUsageBar :value="canViewMonitoring ? liveDisk(row) : null" /></td>
            <td>{{ canViewMonitoring ? formatTemp(liveTemp(row)) : "-" }}</td>
            <td>{{ lastSeen(row) ? formatTime(lastSeen(row)) : "-" }}</td>
            <td>
              <button
                type="button"
                class="icon-btn btn-info"
                :data-tooltip="t('agents.btn_detail')"
                :aria-label="t('agents.btn_detail')"
                @click="openDetail(row)"
              >
                <NavIcon name="eye" />
              </button>
              <!-- SNMP 面板属于资源写/敏感操作，与“拉取 MAC”共用资源写权限口径 -->
              <button
                v-if="row.device_id && canPullMac"
                type="button"
                class="icon-btn btn-info"
                data-tooltip="SNMP"
                :aria-label="t('devices_management.open_snmp')"
                @click="openSnmp(row)"
              >
                <NavIcon name="snmp" />
              </button>
              <template v-if="canViewMonitoring && row.monitor?.primary_source === 'agent'">
                <button
                  v-if="row.monitor.status === 'active'"
                  type="button"
                  class="icon-btn btn-warning"
                  :data-tooltip="t('agents.btn_disable')"
                  :aria-label="t('agents.btn_disable')"
                  @click="statusMutation.mutate({ id: row.monitor.primary_host_id, next: 'disabled' })"
                >
                  <NavIcon name="lock" />
                </button>
                <button
                  v-else-if="row.monitor.status === 'disabled'"
                  type="button"
                  class="icon-btn btn-success"
                  :data-tooltip="t('agents.btn_enable')"
                  :aria-label="t('agents.btn_enable')"
                  @click="statusMutation.mutate({ id: row.monitor.primary_host_id, next: 'active' })"
                >
                  <NavIcon name="check" />
                </button>
              </template>
              <button
                v-if="canViewMonitoring && row.monitor"
                type="button"
                class="icon-btn btn-danger"
                :data-tooltip="t('common.delete')"
                :aria-label="t('common.delete')"
                @click="confirmDelete(row)"
              >
                <NavIcon name="trash" />
              </button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <Pagination
      :page="list.page"
      :total-pages="list.totalPages"
      :total="list.total"
      :page-size="list.pageSize"
      :page-size-options="list.pageSizeOptions"
      @page-change="list.page = $event"
      @page-size-change="list.changePageSize"
      @hover-page="list.prefetch"
    />

    <AgentDetailModal
      v-if="detailRow?.monitor"
      :agent-id="detailRow.monitor.primary_host_id"
      :device-id="detailRow.device_id"
      :monitoring-enabled="canViewMonitoring"
      @selected-change="activeMonitor = $event"
      @toggle-enabled="next => activeMonitor && statusMutation.mutate({ id: activeMonitor.hostId, next })"
      @delete-selected="confirmDeleteActive"
      @close="closeDetail"
    >
      <DeviceNetworkPanel
        v-if="detailRow.device_id"
        :device-id="detailRow.device_id"
        @pulled="onNetworkChanged"
      />
    </AgentDetailModal>

    <ModalShell
      v-if="networkOnlyDeviceId"
      size="xl"
      :title="t('devices_management.network_detail_title')"
      @close="closeDetail"
    >
      <DeviceNetworkPanel :device-id="networkOnlyDeviceId" @pulled="onNetworkChanged" />
    </ModalShell>

    <DeviceSnmpModal
      v-if="snmpTarget"
      :device-id="snmpTarget.deviceId"
      :device-name="snmpTarget.deviceName"
      @close="snmpTarget = null"
    />
    <AgentThresholdModal v-if="showThreshold" @close="showThreshold = false" />
    <SnmpEventsModal
      v-if="eventsModal.open"
      @close="eventsModal.open = false"
      @unknown-devices="unknownModal.open = true"
    />
    <UnknownDevicesModal
      v-if="unknownModal.open"
      @close="unknownModal.open = false"
      :can-open-source-device="canOpenSourceDevice"
      @open-device="openSourceDevice"
    />
    <LocateModal v-if="locateModal.open" @close="locateModal.open = false" />
    <DebugModal v-if="debugModal.open" @close="debugModal.open = false" />
    <PullMacModal
      v-if="pullMacOpen"
      @close="pullMacOpen = false"
      @saved="onNetworkChanged"
    />
    <ConfirmModal
      v-if="deleteTarget"
      :message="t('devices_management.confirm_delete_source', {
        name: deleteTarget.deviceName,
        source: sourceBadgeText(deleteTarget.source) ?? deleteTarget.source
      })"
      :title="t('common.delete')"
      :danger="true"
      @confirm="handleDeleteConfirmed"
      @cancel="deleteTarget = null"
    />
  </section>
</template>

<style src="../styles/pages/agents.css"></style>
