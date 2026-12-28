<script setup lang="ts">
/**
 * 拉取 MAC 弹窗：
 * 左列 SNMP 设备复选列表（勾选一个或多个作为本次拉取设备），右列目标子网
 * 下拉（空值 = 全部子网）。设备/子网/默认拉取配置三查询并行，就绪后按
 * 服务端保存的上次拉取配置预选（设备与现存可选项求交，已删除的剔除）。
 * 提交按勾选顺序依次同步（后端语义），成功后刷新 IP 列表。
 */
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useMutation, useQuery } from "@tanstack/vue-query";
import { apiGet, apiPost } from "../../api/client";
import { showErrorWithDetail, showToast } from "../../composables/useToast";
import { fetchAllPagedItems } from "../../composables/usePagedList";
import ModalShell from "../ModalShell.vue";
import type { DeviceWithDetails } from "../../types/api/generated/DeviceWithDetails";
import type { MacPullDefaults } from "../../types/api/generated/MacPullDefaults";
import type { Network } from "../../types/api/generated/Network";
import type { PullIpDetailsRequest } from "../../types/api/generated/PullIpDetailsRequest";

/** 设备列表行：后端在 DeviceWithDetails 基础上注入 snmp_configured 标记 */
type PullDeviceItem = DeviceWithDetails & {
  snmp_configured: boolean;
};

const emit = defineEmits<{ close: []; saved: [] }>();

const { t } = useI18n();

// 远程搜索：输入防抖后作为服务端查询参数，避免大台账只能在前 N 条中选择。
const deviceSearchInput = ref("");
const deviceSearch = ref("");
const networkSearchInput = ref("");
const networkSearch = ref("");
let deviceSearchTimer: number | undefined;
let networkSearchTimer: number | undefined;

watch(deviceSearchInput, (value) => {
  clearTimeout(deviceSearchTimer);
  deviceSearchTimer = window.setTimeout(() => {
    deviceSearch.value = value.trim();
  }, 300);
});
watch(networkSearchInput, (value) => {
  clearTimeout(networkSearchTimer);
  networkSearchTimer = window.setTimeout(() => {
    networkSearch.value = value.trim();
  }, 300);
});
onBeforeUnmount(() => {
  clearTimeout(deviceSearchTimer);
  clearTimeout(networkSearchTimer);
});

// 设备/网段按 total_pages 逐页加载；硬上限之外必须显示截断警告，不能伪装完整选项。
const devicesQuery = useQuery({
  queryKey: computed(() => ["ip-pull-devices", deviceSearch.value]),
  queryFn: ({ signal }) => {
    const params = new URLSearchParams();
    if (deviceSearch.value) params.set("search", deviceSearch.value);
    const suffix = params.size > 0 ? `?${params.toString()}` : "";
    return fetchAllPagedItems<PullDeviceItem>(`/api/resources/devices${suffix}`, { signal });
  }
});

const networksQuery = useQuery({
  queryKey: computed(() => ["ip-pull-networks", networkSearch.value]),
  queryFn: ({ signal }) => {
    const params = new URLSearchParams();
    if (networkSearch.value) params.set("search", networkSearch.value);
    const suffix = params.size > 0 ? `?${params.toString()}` : "";
    return fetchAllPagedItems<Network>(`/api/resources/networks${suffix}`, { signal });
  }
});

// 默认拉取配置：服务端保存的上次拉取设备集合与子网；读取失败不阻塞弹窗，
// 仅不预选
const defaultsQuery = useQuery({
  queryKey: ["ip-pull-defaults"],
  queryFn: async (): Promise<MacPullDefaults> => {
    const result = await apiGet<MacPullDefaults | null>("/api/resources/ip/pull-defaults");
    return result.success && result.data
      ? {
          device_ids: result.data.device_ids || [],
          subnet_id: result.data.subnet_id || null
        }
      : { device_ids: [], subnet_id: null };
  }
});

// SNMP 设备：snmp_community 列表响应已脱敏为 null，判定用 snmp_configured 标记
const snmpDevices = computed(() =>
  (devicesQuery.data.value?.items ?? []).filter((dev) => dev.snmp_configured)
);
const devicesTruncated = computed(() => devicesQuery.data.value?.truncated ?? false);
const networksTruncated = computed(() => networksQuery.data.value?.truncated ?? false);

// 设备列表占位文案（按优先级判定）：网络异常 → 加载失败；空列表 →
// 暂无设备；无 SNMP 设备 → 暂无配置 SNMP 的设备
const devicePlaceholder = computed(() => {
  if (devicesQuery.isError.value) {
    return t("ip.load_failed_short");
  }
  const items = devicesQuery.data.value?.items ?? [];
  if (items.length === 0) {
    return deviceSearch.value ? t("common.select_search_no_match") : t("ip.no_device_data");
  }
  if (snmpDevices.value.length === 0) {
    return t("ip.no_snmp_device");
  }
  return "";
});

// 子网选择值：空串 = 全部子网；默认子网已被删除时 select 赋值自然回落空值
const subnetId = ref("");
/** 远程搜索不含当前已选网段时，仍保留其 option，避免 v-model 显示为空。 */
const selectedNetworkOption = ref<{ id: string; label: string } | null>(null);

// 勾选集合（设备数据与默认配置就绪后预选一次）
const checkedIds = ref(new Set<string>());
let defaultsApplied = false;

watch(
  defaultsQuery.data,
  (defaults) => {
    if (defaultsApplied || !defaults) {
      return;
    }
    // 默认集合可能包含未在当前分页/远程搜索结果中的设备，不能按可见行求交剔除；
    // 跨页与搜索保留这些 ID，最终有效性仍由后端拉取接口校验。
    checkedIds.value = new Set(defaults.device_ids);
    if (defaults.subnet_id) {
      subnetId.value = defaults.subnet_id;
    }
    defaultsApplied = true;
  },
  { immediate: true }
);

function toggleDevice(id: string, checked: boolean): void {
  const next = new Set(checkedIds.value);
  if (checked) {
    next.add(id);
  } else {
    next.delete(id);
  }
  checkedIds.value = next;
}

/** input change 事件目标断言为复选框元素（模板 @change 内联调用） */
function isChecked(event: Event): boolean {
  return event.target instanceof HTMLInputElement && event.target.checked;
}

watch([networksQuery.data, subnetId], ([data, id]) => {
  const selected = data?.items.find((network) => network.id === id);
  if (selected) {
    selectedNetworkOption.value = {
      id: selected.id,
      label: `${selected.name} (${selected.ipv4_cidr || selected.ipv6_cidr || "-"})`
    };
  } else if (!id) {
    selectedNetworkOption.value = null;
  }
});

// 子网下拉数据：正常时占位选项（全部子网）+ 当前搜索结果；
// 已选网段即使不在结果中也追加保留；异常/空数据时仅保留占位选项。
const networkOptions = computed(() => {
  if (networksQuery.isError.value) {
    return null;
  }
  const options = (networksQuery.data.value?.items ?? []).map((network) => ({
    id: network.id,
    label: `${network.name} (${network.ipv4_cidr || network.ipv6_cidr || "-"})`
  }));
  const selected = selectedNetworkOption.value;
  if (selected && selected.id === subnetId.value && !options.some((item) => item.id === selected.id)) {
    options.push(selected);
  }
  return options.length > 0 ? options : null;
});

const pullMutation = useMutation({
  mutationFn: (payload: PullIpDetailsRequest) => apiPost("/api/resources/ip/pull", payload),
  onSuccess: (result) => {
    if (result.success) {
      showToast(result.message || t("ip.pull_mac_success"), "success");
      emit("saved");
      emit("close");
    } else {
      showErrorWithDetail(t("ip.pull_mac_failed"), result.message);
    }
  },
  onError: (error: Error) => {
    showToast(error.message || t("ip.pull_mac_failed"), "error");
  }
});

function submitPull(): void {
  if (checkedIds.value.size === 0) {
    showToast(t("ip.select_device_first"), "warning");
    return;
  }
  // 子网可缺省：空值表示全部子网，后端不做 ips.subnet_id 过滤；
  // 显式 null 与原条件缺省键在后端 serde Option 下等价
  const payload: PullIpDetailsRequest = {
    device_ids: [...checkedIds.value],
    subnet_id: subnetId.value || null
  };
  pullMutation.mutate(payload);
}

// 设备显示名：名称优先，其次主机名，最后回退 id
const deviceLabel = (dev: PullDeviceItem): string => dev.name || dev.hostname || dev.id;
</script>

<template>
  <ModalShell :title="t('ip.pull_mac')" @close="emit('close')">
    <form id="pull-mac-form" @submit.prevent="submitPull">
      <!-- 两列布局：左侧设备复选列表，右侧子网下拉（窄屏 form-row auto-fit 自动回落单列） -->
      <div class="form-row">
        <div class="form-group form-group-block">
          <span class="group-label">{{ t("ip.select_devices") }} ({{ checkedIds.size }})</span>
          <input
            v-model="deviceSearchInput"
            type="search"
            class="form-control form-control-sm pull-options-search"
            :placeholder="t('common.select_search_placeholder')"
            :aria-label="t('ip.select_devices')"
          >
          <p v-if="devicesTruncated" class="pull-options-warning" role="alert">
            {{ t("common.options_truncated", {
              loaded: devicesQuery.data.value?.items.length ?? 0,
              total: devicesQuery.data.value?.total ?? 0
            }) }}
          </p>
          <div v-if="devicePlaceholder" class="users-checkbox-list">
            <div class="user-checkbox-item">{{ devicePlaceholder }}</div>
          </div>
          <div v-else class="users-checkbox-list">
            <div v-for="dev in snmpDevices" :key="dev.id" class="user-checkbox-item">
              <input
                type="checkbox"
                :id="`pull-mac-device-${dev.id}`"
                :value="dev.id"
                :checked="checkedIds.has(dev.id)"
                @change="toggleDevice(dev.id, isChecked($event))"
              >
              <label :for="`pull-mac-device-${dev.id}`" class="user-info">
                <span class="user-name">{{ deviceLabel(dev) }}</span>
              </label>
            </div>
          </div>
        </div>
        <div class="form-group form-group-block">
          <label for="pull-mac-network-select">{{ t("ip.select_network") }}</label>
          <input
            v-model="networkSearchInput"
            type="search"
            class="form-control form-control-sm pull-options-search"
            :placeholder="t('common.select_search_placeholder')"
            :aria-label="t('ip.select_network')"
          >
          <p v-if="networksTruncated" class="pull-options-warning" role="alert">
            {{ t("common.options_truncated", {
              loaded: networksQuery.data.value?.items.length ?? 0,
              total: networksQuery.data.value?.total ?? 0
            }) }}
          </p>
          <select id="pull-mac-network-select" v-model="subnetId" name="subnet_id" :aria-label="t('ip.select_network')">
            <option value="">
              {{ networksQuery.isError.value ? t("ip.load_failed_short") : t("ip.all_networks") }}
            </option>
            <template v-if="networkOptions">
              <option v-for="network in networkOptions" :key="network.id" :value="network.id">
                {{ network.label }}
              </option>
            </template>
          </select>
        </div>
      </div>
    </form>
    <template #footer>
      <button type="submit" class="btn-primary" form="pull-mac-form" :disabled="pullMutation.isPending.value">
        <span v-if="pullMutation.isPending.value" class="loading" aria-hidden="true"></span>
        {{ pullMutation.isPending.value ? t("ip.pulling") : t("common.confirm") }}
      </button>
    </template>
  </ModalShell>
</template>

<style scoped>
/* 复选列表样式（本弹窗专用） */
.pull-options-search {
  margin-bottom: 0.5rem;
}

.pull-options-warning {
  margin: 0 0 0.5rem;
  color: var(--color-warning-text);
  font-size: 0.8rem;
}

.users-checkbox-list {
  max-height: 200px;
  overflow-y: auto;
  border: 1px solid var(--color-border-light);
  border-radius: var(--radius-md);
  padding: 0.5rem;
  background: var(--color-bg);
}

.users-checkbox-list .user-checkbox-item {
  display: flex;
  align-items: center;
  padding: 0.5rem;
  border-radius: var(--radius-sm);
  transition: background-color 0.2s;
}

.users-checkbox-list .user-checkbox-item:hover {
  background-color: var(--color-bg-white);
}

.users-checkbox-list input[type="checkbox"] {
  margin-right: 0.75rem;
  width: 18px;
  height: 18px;
}

.users-checkbox-list .user-info {
  display: flex;
  flex-direction: column;
}

.users-checkbox-list .user-name {
  font-weight: 500;
  color: var(--color-text);
}

.users-checkbox-list .user-email {
  font-size: 0.85rem;
  color: var(--color-text-muted);
}
</style>
