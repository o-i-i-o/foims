<script setup lang="ts">
/**
 * 单设备网络与 IP 明细：从原一级“设备详情（IP）”表抽出。
 *
 * 固定 device_id，不提供跨设备搜索；保留子网/IP/MAC 筛选、排序、分页和
 * 判活状态。设备管理主表按设备分页，这里的 IP 分页只作用于详情内部。
 */
import { computed, onBeforeUnmount, reactive, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useMutation, useQueryClient } from "@tanstack/vue-query";
import { apiPost } from "../../api/client";
import { showToast } from "../../composables/useToast";
import { formatDateTime, getStatusText } from "../../utils/formatter";
import { getDeviceTypeName } from "../../config/deviceOptions";
import {
  onThSort,
  onThSortKeydown,
  seqIndex,
  sortAria,
  sortClass,
  usePagedList
} from "../../composables/usePagedList";
import { queryKeys } from "../../utils/queryKeys";
import { canWriteResource } from "../../utils/permissions";
import { useAuthStore } from "../../stores/auth";
import type { IpDetailWithNames } from "../../types/api/generated/IpDetailWithNames";
import Pagination from "../Pagination.vue";
import ThSearch from "../ThSearch.vue";

const props = defineProps<{ deviceId: string }>();

const { t } = useI18n();
const auth = useAuthStore();
const queryClient = useQueryClient();
const columnCount = 8;
/** 单设备拉取 MAC 与批量拉取同属资源写操作，非 admin/user 不显示入口 */
const canPullMac = computed(() => canWriteResource(auth.role));

const filters = reactive({ network: "", ip_address: "", mac_address: "" });
const committed = reactive({ network: "", ip_address: "", mac_address: "" });

const list = usePagedList<IpRow>({
  tag: queryKeys.ip,
  defaultPageSize: 10,
  defaultSortBy: "ip_address",
  defaultSortOrder: "asc",
  extraKey: computed(() => ({
    device_id: props.deviceId,
    network: committed.network,
    ip_address: committed.ip_address,
    mac_address: committed.mac_address
  })),
  buildUrl: (page, pageSize, sortBy, sortOrder) => {
    const params = new URLSearchParams({
      page: String(page),
      page_size: String(pageSize),
      sort_by: sortBy,
      sort_order: sortOrder,
      device_id: props.deviceId
    });
    if (committed.network) {
      params.set("network", committed.network);
    }
    if (committed.ip_address) {
      params.set("ip_address", committed.ip_address);
    }
    if (committed.mac_address) {
      params.set("mac_address", committed.mac_address);
    }
    return `/api/resources/ip?${params.toString()}`;
  }
});

type IpRow = IpDetailWithNames;

let timer: number | undefined;
watch(filters, () => {
  window.clearTimeout(timer);
  timer = window.setTimeout(() => {
    Object.assign(committed, filters);
    list.page = 1;
  }, 300);
});
onBeforeUnmount(() => window.clearTimeout(timer));

// 只对当前设备发起 SNMP MAC 拉取：subnet_id 为空表示不按子网过滤，
// 与批量拉取弹窗的缺省口径一致。
const pullMacMutation = useMutation({
  mutationFn: () =>
    apiPost("/api/resources/ip/pull", { device_ids: [props.deviceId], subnet_id: null }),
  onSuccess: (result) => {
    if (result.success) {
      showToast(result.message || t("ip.pull_mac_success"), "success");
      void queryClient.invalidateQueries({ queryKey: queryKeys.ip });
      return;
    }
    showToast(result.message || t("ip.pull_mac_failed"), "error");
  },
  onError: (error: Error) => {
    showToast(error.message || t("ip.pull_mac_failed"), "error");
  }
});

function statusClass(status: string): string {
  return status === "active" ? "status-active" : "status-inactive";
}

function networkText(row: IpRow): string {
  return `${row.network_name || t("common.unknown")} (${row.network_region || t("common.unknown")})`;
}
</script>

<template>
  <section class="device-network-panel" :aria-label="t('devices_management.network_tab')">
    <div class="device-network-toolbar">
      <button
        v-if="canPullMac"
        type="button"
        class="btn btn-secondary btn-sm"
        :disabled="pullMacMutation.isPending.value"
        @click="pullMacMutation.mutate()"
      >
        {{ t("ip.pull_mac") }}
      </button>
    </div>
    <div class="table-container">
      <table class="data-table" :aria-label="t('devices_management.network_tab')">
        <thead>
          <tr>
            <th class="index-column">{{ t("common.index") }}</th>
            <th
              class="sortable th-searchable"
              :class="sortClass(list, 'network_name')"
              :aria-sort="sortAria(list, 'network_name')"
              tabindex="0"
              @click="onThSort($event, list, 'network_name')"
              @keydown="onThSortKeydown($event, list, 'network_name')"
            >
              <span>{{ t("ip.network") }}</span>
              <ThSearch v-model="filters.network" :aria-label="t('ip.network')" />
            </th>
            <th
              class="sortable th-searchable"
              :class="sortClass(list, 'ip_address')"
              :aria-sort="sortAria(list, 'ip_address')"
              tabindex="0"
              @click="onThSort($event, list, 'ip_address')"
              @keydown="onThSortKeydown($event, list, 'ip_address')"
            >
              <span>{{ t("ip.ip_address") }}</span>
              <ThSearch v-model="filters.ip_address" :aria-label="t('ip.ip_address')" />
            </th>
            <th
              class="sortable th-searchable"
              :class="sortClass(list, 'mac_address')"
              :aria-sort="sortAria(list, 'mac_address')"
              tabindex="0"
              @click="onThSort($event, list, 'mac_address')"
              @keydown="onThSortKeydown($event, list, 'mac_address')"
            >
              <span>{{ t("ip.mac_address") }}</span>
              <ThSearch v-model="filters.mac_address" :aria-label="t('ip.mac_address')" />
            </th>
            <th
              class="sortable"
              :class="sortClass(list, 'interface_name')"
              :aria-sort="sortAria(list, 'interface_name')"
              tabindex="0"
              @click="onThSort($event, list, 'interface_name')"
              @keydown="onThSortKeydown($event, list, 'interface_name')"
            >
              {{ t("ip.device_port") }}
            </th>
            <th>{{ t("common.type") }}</th>
            <th
              class="sortable col-center"
              :class="sortClass(list, 'status')"
              :aria-sort="sortAria(list, 'status')"
              tabindex="0"
              @click="onThSort($event, list, 'status')"
              @keydown="onThSortKeydown($event, list, 'status')"
            >
              {{ t("ip.status") }}
            </th>
            <th
              class="sortable col-center"
              :class="sortClass(list, 'last_seen')"
              :aria-sort="sortAria(list, 'last_seen')"
              tabindex="0"
              @click="onThSort($event, list, 'last_seen')"
              @keydown="onThSortKeydown($event, list, 'last_seen')"
            >
              {{ t("ip.last_seen") }}
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="list.isError">
            <td :colspan="columnCount" class="text-center">{{ list.errorMessage }}</td>
          </tr>
          <tr v-else-if="list.items.length === 0">
            <td :colspan="columnCount" class="text-center">{{ t("ip.no_ip_data") }}</td>
          </tr>
          <tr v-for="(row, index) in list.items" v-else :key="row.id">
            <td class="index-column">{{ seqIndex(list, index) }}</td>
            <td>{{ networkText(row) }}</td>
            <td>{{ row.ip_address }}</td>
            <td>{{ row.mac_address || "-" }}</td>
            <td>{{ row.interface_name || "-" }}</td>
            <td class="col-center">{{ getDeviceTypeName(t, row.device_type ?? "") }}</td>
            <td class="col-center">
              <span class="status-badge" :class="statusClass(row.status)">
                {{ getStatusText(row.status) }}
              </span>
            </td>
            <td class="col-center">{{ formatDateTime(row.last_seen) }}</td>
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
  </section>
</template>

<style scoped>
/* 单设备网络详情工具栏：入口少，右对齐贴近表格，避免占用独立页头高度 */
.device-network-toolbar {
  display: flex;
  justify-content: flex-end;
  gap: var(--space-sm);
  margin-bottom: var(--space-sm);
}
</style>
