<script setup lang="ts">
/**
 * 未识别 SNMP 设备证据：供运维补厂商 profile。
 * 支持状态筛选、忽略/恢复、删除与跳转到最近来源设备。
 */
import { computed, reactive, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useMutation, useQueryClient } from "@tanstack/vue-query";
import { apiDelete, apiPatch } from "../../api/client";
import { usePagedList } from "../../composables/usePagedList";
import { showToast } from "../../composables/useToast";
import { formatTime } from "../../utils/formatter";
import ModalShell from "../ModalShell.vue";
import Pagination from "../Pagination.vue";
import ConfirmModal from "../ConfirmModal.vue";
import type { SnmpUnknownDevice } from "../../types/api/generated/SnmpUnknownDevice";

const props = defineProps<{ canOpenSourceDevice: boolean }>();
const emit = defineEmits<{ close: []; openDevice: [id: string] }>();
const { t } = useI18n();
const queryClient = useQueryClient();
const filters = reactive({ status: "active", keyword: "" });
const deleting = ref<SnmpUnknownDevice | null>(null);
const extraKey = computed(() => ({ status: filters.status, keyword: filters.keyword.trim() }));

const list = usePagedList<SnmpUnknownDevice>({
  tag: ["snmp-unknown-devices"],
  defaultPageSize: 20,
  extraKey,
  buildUrl: (page, pageSize) => {
    const params = new URLSearchParams({ page: String(page), page_size: String(pageSize) });
    if (filters.status !== "all") params.set("status", filters.status);
    if (filters.keyword.trim()) params.set("keyword", filters.keyword.trim());
    return `/api/snmp/unknown-devices?${params}`;
  }
});

const updateMutation = useMutation({
  mutationFn: async (row: SnmpUnknownDevice) => {
    const result = await apiPatch<unknown>(`/api/snmp/unknown-devices/${row.id}`, {
      ignored: !row.ignored
    });
    if (!result.success) throw new Error(result.message);
  },
  onSuccess: async () => {
    showToast(t("device.unknown_devices.saved"), "success");
    await queryClient.invalidateQueries({ queryKey: ["snmp-unknown-devices"] });
  },
  onError: (error: Error) => showToast(error.message, "error")
});

const deleteMutation = useMutation({
  mutationFn: async (row: SnmpUnknownDevice) => {
    const result = await apiDelete<unknown>(`/api/snmp/unknown-devices/${row.id}`);
    if (!result.success) throw new Error(result.message);
  },
  onSuccess: async () => {
    deleting.value = null;
    showToast(t("device.unknown_devices.deleted"), "success");
    await queryClient.invalidateQueries({ queryKey: ["snmp-unknown-devices"] });
  },
  onError: (error: Error) => showToast(error.message, "error")
});

function confirmDelete(): void {
  if (deleting.value && !deleteMutation.isPending.value) {
    deleteMutation.mutate(deleting.value);
  }
}

function copyOid(oid: string): void {
  void navigator.clipboard.writeText(oid).then(
    () => showToast(t("device.unknown_devices.copied"), "success"),
    () => showToast(t("common.failed"), "error")
  );
}
</script>

<template>
  <ModalShell size="lg" :title="t('device.unknown_devices.title')" @close="emit('close')">
    <div class="snmp-events-filters">
      <label class="snmp-events-filter">
        <span>{{ t("common.status") }}</span>
        <select v-model="filters.status" @change="list.page = 1">
          <option value="active">{{ t("device.unknown_devices.active") }}</option>
          <option value="ignored">{{ t("device.unknown_devices.ignored") }}</option>
          <option value="all">{{ t("common.all") }}</option>
        </select>
      </label>
      <label class="snmp-events-filter">
        <span>{{ t("common.search") }}</span>
        <input v-model="filters.keyword" type="search" @change="list.page = 1">
      </label>
      <button type="button" class="btn btn-secondary btn-sm" @click="list.refetch()">
        {{ t("common.refresh") }}
      </button>
    </div>

    <div class="table-container">
      <table class="data-table">
        <thead>
          <tr>
            <th>{{ t("device.unknown_devices.object_id") }}</th>
            <th class="col-left">{{ t("device.unknown_devices.descr") }}</th>
            <th>{{ t("device.unknown_devices.source_device") }}</th>
            <th>{{ t("device.unknown_devices.hits") }}</th>
            <th>{{ t("device.unknown_devices.last_seen") }}</th>
            <th>{{ t("common.actions") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="list.items.length === 0">
            <td colspan="6" class="empty-row">{{ t("common.no_data") }}</td>
          </tr>
          <tr v-for="row in list.items" :key="row.id">
            <td class="mono">{{ row.sys_object_id || "-" }}</td>
            <td class="unknown-descr col-left">{{ row.sys_descr || "-" }}</td>
            <td>
              <button
                v-if="props.canOpenSourceDevice && row.last_device_id"
                type="button"
                class="link-btn"
                @click="emit('openDevice', row.last_device_id)"
              >
                {{ row.last_device_name || row.last_device_id }}
              </button>
              <span v-else>-</span>
            </td>
            <td>{{ row.hit_count }}</td>
            <td>{{ formatTime(row.last_seen) }}</td>
            <td class="actions-cell">
              <button
                v-if="row.sys_object_id"
                type="button"
                class="btn btn-secondary btn-sm"
                @click="copyOid(row.sys_object_id)"
              >
                {{ t("device.unknown_devices.copy_oid") }}
              </button>
              <button
                type="button"
                class="btn btn-secondary btn-sm"
                :disabled="updateMutation.isPending.value"
                @click="updateMutation.mutate(row)"
              >
                {{ row.ignored ? t("device.unknown_devices.restore") : t("device.unknown_devices.ignore") }}
              </button>
              <button
                type="button"
                class="btn btn-danger btn-sm"
                :disabled="deleteMutation.isPending.value"
                @click="deleting = row"
              >
                {{ t("common.delete") }}
              </button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <Pagination
      :page="list.page"
      :page-size="list.pageSize"
      :page-size-options="list.pageSizeOptions"
      :total="list.total"
      :total-pages="list.totalPages"
      @page-change="(page) => (list.page = page)"
      @page-size-change="list.changePageSize"
      @hover-page="list.prefetch"
    />
    <ConfirmModal
      v-if="deleting"
      :message="t('device.unknown_devices.confirm_delete')"
      danger
      @confirm="confirmDelete"
      @cancel="deleting = null"
    />
  </ModalShell>
</template>

<style scoped>
.unknown-descr {
  max-width: 320px;
  white-space: normal;
  word-break: break-word;
}
.actions-cell {
  white-space: nowrap;
}
.link-btn {
  border: 0;
  background: none;
  color: var(--color-primary);
  cursor: pointer;
  padding: 0;
}
</style>
