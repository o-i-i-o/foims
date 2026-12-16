<script setup lang="ts">
/**
 * 统一设备端口管理弹窗：
 * - 数据源 GET /devices/{id}/nics（网卡 → 网口），每张网卡一组端口方块，
 *   组内按 sort_order 与名称排序；托管与非托管网口统一展示，点击编辑；
 * - 端口方块显示名称末尾数字段，tooltip 汇总名称/MAC/IP/网段/VLAN/类型/
 *   状态（非 up）/速率；
 * - 底部：添加端口（默认不托管）/ 从 SNMP 同步端口；
 * - SNMP 同步：POST /interfaces/sync-snmp 由服务端按 ifIndex 幂等写入，
 *   自动回填 MAC/ifName/ifAlias/ifType、同步自身接口 IP，并以探测 IP
 *   纠正人工默认管理口名；完成后失效设备查询并刷新分组视图。
 */
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery, useQueryClient } from "@tanstack/vue-query";
import { apiGet, apiPost } from "../../api/client";
import { showToast } from "../../composables/useToast";
import { useLiveDevicePorts } from "../../composables/useLiveAgents";
import { formatBps, formatDateTime } from "../../utils/formatter";
import { invalidateDeviceWrite, queryKeys } from "../../utils/queryKeys";
import { useAuthStore } from "../../stores/auth";
import { canViewAgentMonitoring } from "../../utils/permissions";
import { useSyncTimer } from "../../composables/useSyncTimer";
import ModalShell from "../ModalShell.vue";
import PortDetailModal from "./PortDetailModal.vue";
import type { DeviceInterface } from "../../types/api/generated/DeviceInterface";
import type { IpDetail } from "../../types/api/generated/IpDetail";
import type { LivePort } from "../../types/api/generated/LivePort";
import type { NetworkCard } from "../../types/api/generated/NetworkCard";
import type { PortSyncResult } from "../../types/api/generated/PortSyncResult";

/** GET /devices/{id}/nics 的网口行（含 IP 明细） */
type NicPort = DeviceInterface & { ips?: IpDetail[] };
/** GET /devices/{id}/nics 的网卡行 */
type NicCard = NetworkCard & { ports?: NicPort[] };

const props = withDefaults(
  defineProps<{
    deviceId: string;
    deviceName?: string;
    embedded?: boolean;
    readonly?: boolean;
  }>(),
  { deviceName: "", embedded: false, readonly: false }
);

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();
const queryClient = useQueryClient();
const auth = useAuthStore();

const nicsQuery = useQuery({
  queryKey: computed(() => queryKeys.deviceNics(props.deviceId)),
  queryFn: async (): Promise<NicCard[]> => {
    const result = await apiGet<{ cards?: NicCard[] }>(
      `/api/resources/devices/${props.deviceId}/nics`
    );
    if (!result.success) {
      throw new Error(result.message || t("device.load_failed"));
    }
    return result.data?.cards || [];
  }
});

const cards = computed(() => nicsQuery.data.value ?? []);

// 按端口名（忽略大小写）匹配实时快照（与 SNMP 同步同口径）：
// 仅覆盖运行状态与收/发速率，缺失实时数据时回退库内值
const { detail: liveDetail } = useLiveDevicePorts(
  props.deviceId,
  canViewAgentMonitoring(auth.role)
);
const livePortsByName = computed(() => {
  const map = new Map<string, LivePort>();
  for (const port of liveDetail.value?.ports ?? []) {
    map.set(port.name.toLowerCase(), port);
  }
  return map;
});

function livePort(iface: NicPort): LivePort | undefined {
  return livePortsByName.value.get(String(iface.name).toLowerCase());
}

/** 端口展示状态：实时 oper 优先，缺测回退库内 status */
function portStatus(iface: NicPort): string {
  const port = livePort(iface);
  if (port?.oper_up === true) {
    return "up";
  }
  if (port?.oper_up === false) {
    return "down";
  }
  return iface.status || "up";
}

/** 展示端口名中的末尾数字段；不含数字显示全名，空名显示 ? */
function extractPortLastNumber(portName: string): string {
  if (typeof portName !== "string" || !portName) {
    return portName || "";
  }
  const match = portName.match(/\d+/g);
  if (match) {
    // /\d+/g 的匹配组非空，at(-1) 必有值；?? 仅用于类型收窄
    return match.at(-1) ?? portName;
  }
  return portName;
}

/** 组内端口排序：sort_order 优先，其次名称 */
function sortedPorts(card: NicCard): NicPort[] {
  const ports = Array.isArray(card.ports) ? [...card.ports] : [];
  ports.sort(
    (a, b) =>
      (a.sort_order ?? 0) - (b.sort_order ?? 0) || String(a.name).localeCompare(String(b.name))
  );
  return ports;
}

/** 端口方块 tooltip：名称 | MAC | IP(网段/区域) | VLAN | 类型 | 状态 | 速率 */
function portTooltip(iface: NicPort): string {
  const ipList = Array.isArray(iface.ips)
    ? iface.ips
        .map((i) => {
          const netInfo = [i.network_region, i.network_name].filter(Boolean).join(" / ");
          return netInfo ? `${i.ip_address} (${netInfo})` : i.ip_address;
        })
        .filter(Boolean)
    : [];
  const parts = [iface.name || ""];
  if (iface.mac_address) {
    parts.push(`MAC: ${iface.mac_address}`);
  }
  if (ipList.length > 0) {
    parts.push(`IP: ${ipList.join(", ")}`);
  }
  if (iface.vlan_id) {
    parts.push(`VLAN ID: ${iface.vlan_id}`);
  }
  if (iface.port_type) {
    const typeKey = `device.port_type_${iface.port_type}`;
    const typeText = t(typeKey);
    parts.push(`${t("device.port_type")}: ${typeText === typeKey ? iface.port_type : typeText}`);
  }
  if (iface.status && iface.status !== "up") {
    parts.push(`${t("ip.status")}: ${iface.status}`);
  }
  if (iface.speed) {
    parts.push(`${t("device.speed")}: ${iface.speed}`);
  }
  // F6 链路稳定性：最近变化时刻 + 24h 翻动次数（SNMP 同步/事件采集维护）
  if (iface.last_change_at) {
    parts.push(`${t("device.last_change_at")}: ${formatDateTime(iface.last_change_at)}`);
  }
  if (iface.flap_count_24h != null && iface.flap_count_24h > 0) {
    parts.push(`${t("device.flap_count_24h")}: ${iface.flap_count_24h}`);
  }
  const live = livePort(iface);
  if (live) {
    const state = live.oper_up === false ? t("device.port_status_down") : t("device.port_status_up");
    parts.push(`${t("device.live_status")}: ${state}`);
    if (live.rx_bps != null || live.tx_bps != null) {
      parts.push(`↓ ${formatBps(live.rx_bps)} ↑ ${formatBps(live.tx_bps)}`);
    }
  }
  return parts.join(" | ");
}

/** 端口详情弹窗的行数据（portId 为空 = 新增） */
interface PortFormSource {
  portId: string;
  deviceId: string;
  name: string;
  physicalType: string;
  interfaceRole: string;
  portType: string;
  status: string;
  /** 数字输入回显：空为空串 */
  nativeVlanId: number | "";
  vlanId: number | "";
  speed: string;
  macAddress: string;
  deviceManaged: boolean;
  description: string;
}

const portDetail = ref<PortFormSource | null>(null);

function openPortDetail(iface: NicPort | null): void {
  if (props.readonly) {
    return;
  }
  portDetail.value = {
    portId: iface?.id || "",
    deviceId: props.deviceId,
    name: iface?.name || "",
    physicalType: iface?.physical_type || "other",
    interfaceRole: iface?.interface_role || "business",
    vlanId: iface?.vlan_id || "",
    macAddress: iface?.mac_address || "",
    description: iface?.description || "",
    deviceManaged: iface?.device_managed === true,
    portType: iface?.port_type || "access",
    status: iface?.status || "up",
    speed: iface?.speed || "",
    nativeVlanId: iface?.native_vlan_id || ""
  };
}

/** 详情弹窗保存/删除成功：关闭详情并刷新分组视图 */
function onPortSaved(): void {
  portDetail.value = null;
  // 网口增删改会连带改写 IP 归属与连线，按设备写操作统一失效
  invalidateDeviceWrite(queryClient, props.deviceId);
}

// SNMP 同步计时反馈：页脚按钮显示「获取中... Ns」
const { syncing, run, label } = useSyncTimer();

/**
 * 服务端同步端口：按 ifIndex 幂等写入，自动回填 MAC/ifName 等字段、
 * 同步自身接口 IP，并用探测 IP 纠正人工默认管理口名。
 */
async function startSnmpSync(): Promise<void> {
  try {
    const result = await apiPost<PortSyncResult>(
      `/api/resources/devices/${props.deviceId}/interfaces/sync-snmp`,
      {}
    );
    if (!result.success) {
      throw new Error(result.message || t("device.port_sync_failed"));
    }
    showToast(result.message || t("device.sync_snmp_ports"), "success");
    invalidateDeviceWrite(queryClient, props.deviceId);
  } catch (error) {
    const message = error instanceof Error ? error.message : "";
    showToast(message || t("device.port_sync_failed"), "error");
  }
}


</script>

<template>
  <ModalShell size="xl" :embedded="embedded" @close="emit('close')">
    <template #title>{{ props.deviceName }} - {{ t("device.unified_ports") }}</template>
    <div class="port-groups-container">
      <p v-if="nicsQuery.isLoading.value" class="empty-message">{{ t("common.loading") }}</p>
      <template v-else>
        <div
          v-for="card in cards.filter((c) => (c.ports || []).length > 0)"
          :key="card.id"
          class="port-group is-switch-group"
        >
          <h4>{{ card.name || t("device.network_card") }} ({{ (card.ports || []).length }})</h4>
          <div class="port-grid">
            <div
              v-for="iface in sortedPorts(card)"
              :key="iface.id"
              class="port-item"
              :class="[
                iface.device_managed ? 'nic-interface' : '',
                `status-${portStatus(iface)}`,
                { 'is-readonly': props.readonly }
              ]"
              @click="openPortDetail(iface)"
            >
              {{ extractPortLastNumber(iface.name) || (iface.name || "?").slice(0, 3) }}
              <div class="port-tooltip">{{ portTooltip(iface) }}</div>
            </div>
          </div>
        </div>
        <p v-if="cards.every((c) => (c.ports || []).length === 0)" class="empty-message">
          {{ t("device.no_device_ports") }}
        </p>
      </template>
    </div>
    <template v-if="!props.readonly" #footer>
      <button type="button" class="btn-primary" @click="openPortDetail(null)">
        {{ t("device.add_device_port") }}
      </button>
      <button type="button" class="btn-secondary" :disabled="syncing" @click="run(startSnmpSync)">
        {{ label(t("device.sync_snmp_ports"), t("device.fetching_snmp")) }}
      </button>
    </template>

    <PortDetailModal
      v-if="portDetail && !props.readonly"
      :port="portDetail"
      @close="portDetail = null"
      @saved="onPortSaved"
    />
  </ModalShell>
</template>

<style scoped>
/* 只读时保留端口悬停详情，但不呈现可点击的编辑入口 */
.port-item.is-readonly {
  cursor: default;
}

.port-item.is-readonly:hover {
  transform: none;
}
</style>
