<script setup lang="ts">
/**
 * 系统信息：按原型四项面板展示——版本与运行 / 采集与接入服务 /
 * 存储与资源 / 许可与支持。数据均来自现有接口；服务端未采集的主机
 * 资源指标（CPU/内存/磁盘）如实显示「未采集」，不伪造数值。
 */
import { computed, onUnmounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery } from "@tanstack/vue-query";
import OpenSourceModal from "./OpenSourceModal.vue";
import SystemSectionCard from "./SystemSectionCard.vue";
import { apiGet } from "../../api/client";
import { getCertificateInventory, getSystemConfig, getSystemInfo, getSystemServices } from "../../api/system";
import { listScheduledTasks } from "../../api/scheduledTasks";
import { formatDate, formatDateTime, formatUptime } from "../../utils/formatter";
import { showToast } from "../../composables/useToast";
import { useAuthStore } from "../../stores/auth";
import { canViewAgentMonitoring } from "../../utils/permissions";
import type { DashboardStats } from "../../types/api/generated/DashboardStats";
import type { SystemInfo } from "../../types/api/generated/SystemInfo";

/** agent 段配置（GET /api/system/config） */
interface AgentSection {
  enabled?: boolean;
  port?: number;
}

/** snmp.trap 段配置（GET /api/system/config） */
interface TrapSection {
  enabled?: boolean;
  port?: number;
}

interface SystemInfoConfigPayload {
  agent?: AgentSection | null;
  snmp?: { trap?: TrapSection | null } | null;
}

interface PagedTotal {
  total?: number;
}

const props = withDefaults(
  defineProps<{
    /** 页签是否激活（激活时才发起查询） */
    active?: boolean;
  }>(),
  { active: false }
);

const { t } = useI18n();
const auth = useAuthStore();

const infoQuery = useQuery({
  queryKey: ["system-info"],
  queryFn: async () => {
    const result = await getSystemInfo();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

const certsQuery = useQuery({
  queryKey: ["certificates"],
  queryFn: async () => {
    const result = await getCertificateInventory();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

const configQuery = useQuery({
  queryKey: ["system-config"],
  queryFn: async () => {
    const result = await getSystemConfig<SystemInfoConfigPayload>();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

const servicesQuery = useQuery({
  queryKey: ["system-services"],
  queryFn: async () => {
    const result = await getSystemServices();
    if (!result.success) {
      throw new Error(result.message || t("services.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

const statsQuery = useQuery({
  queryKey: ["dashboard-stats"],
  queryFn: async (): Promise<DashboardStats | null> => {
    const result = await apiGet<DashboardStats>("/api/system/dashboard-stats");
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

const tasksQuery = useQuery({
  queryKey: ["system-info-tasks"],
  queryFn: async () => {
    const result = await listScheduledTasks("created_at", "desc");
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

// 在线 Agent 统计：无主机监控权限的角色不请求该端点
const agentsQuery = useQuery({
  queryKey: ["system-info-agents"],
  queryFn: async () => {
    const [onlineRes, allRes] = await Promise.all([
      apiGet<PagedTotal>("/api/agents?page=1&page_size=1&status=online"),
      apiGet<PagedTotal>("/api/agents?page=1&page_size=1")
    ]);
    return {
      online: onlineRes.success ? (onlineRes.data?.total ?? null) : null,
      total: allRes.success ? (allRes.data?.total ?? null) : null
    };
  },
  enabled: computed(() => props.active && canViewAgentMonitoring(auth.role))
});

const info = computed<Partial<SystemInfo>>(() => infoQuery.data.value ?? {});
const databaseStatusText = computed<string>(() => {
  if (infoQuery.isPending.value) {
    return t("common.loading");
  }
  if (infoQuery.isError.value && !info.value.database_status) {
    return t("common.unknown");
  }
  const status = info.value.database_status || "-";
  if (status === "connected") {
    return t("system.connected");
  }
  if (String(status).startsWith("disconnected")) {
    return t("system.disconnected");
  }
  return status;
});

const foimsService = computed(() => (servicesQuery.data.value ?? []).find((service) => service.name === "foims"));

// 运行时长：以服务端上报的秒数锚定启动时刻，页签激活时每秒递增，
// 避免仅展示查询瞬间的静态值
const clock = ref(Date.now());
const uptimeBase = ref<number | null>(null);
let uptimeTimer: number | null = null;

watch(
  () => foimsService.value?.uptime_seconds,
  (seconds) => {
    uptimeBase.value = seconds == null ? null : Date.now() - seconds * 1000;
  },
  { immediate: true }
);

watch(
  () => props.active,
  (active) => {
    if (uptimeTimer !== null) {
      window.clearInterval(uptimeTimer);
      uptimeTimer = null;
    }
    if (active) {
      clock.value = Date.now();
      uptimeTimer = window.setInterval(() => {
        clock.value = Date.now();
      }, 1000);
    }
  },
  { immediate: true }
);

onUnmounted(() => {
  if (uptimeTimer !== null) {
    window.clearInterval(uptimeTimer);
    uptimeTimer = null;
  }
});

const uptimeText = computed(() => {
  const base = uptimeBase.value;
  if (base == null) {
    return "-";
  }
  return formatUptime(Math.max(0, Math.floor((clock.value - base) / 1000)));
});

const agentSection = computed(() => configQuery.data.value?.agent);
const trapSection = computed(() => configQuery.data.value?.snmp?.trap);

function listenText(section: AgentSection | TrapSection | null | undefined, defaultPort: number): string {
  if (!section) {
    return "-";
  }
  if (!section.enabled) {
    return t("system.status_disabled");
  }
  return `${t("system.status_listening")} UDP ${section.port ?? defaultPort}`;
}

const ca = computed(() => certsQuery.data.value?.ca);
const caText = computed(() => {
  if (certsQuery.isPending.value) {
    return t("common.loading");
  }
  if (!ca.value) {
    return t("common.unknown");
  }
  if (!ca.value.available) {
    return t("system.agent_ca_missing");
  }
  if (ca.value.not_after) {
    return `${t("system.agent_ca_ok")} · ${t("system.valid_until", { date: formatDate(ca.value.not_after) })}`;
  }
  return t("system.agent_ca_ok");
});

const onlineAgentsText = computed(() => {
  if (!canViewAgentMonitoring(auth.role)) {
    return "-";
  }
  if (agentsQuery.isPending.value) {
    return t("common.loading");
  }
  const data = agentsQuery.data.value;
  if (!data || data.online == null || data.total == null) {
    return "-";
  }
  return `${data.online} / ${data.total}`;
});

const backupTask = computed(() => {
  const tasks = Array.isArray(tasksQuery.data.value) ? tasksQuery.data.value : [];
  return tasks.find((task) => task.task_type === "backup") ?? null;
});

function resultText(value: string | null): string {
  if (value === "success") {
    return t("common.success");
  }
  if (value === "failed") {
    return t("common.failed");
  }
  return "-";
}

const lastBackupText = computed(() => {
  if (tasksQuery.isPending.value) {
    return t("common.loading");
  }
  const task = backupTask.value;
  if (!task?.last_run_at) {
    return "-";
  }
  return `${formatDateTime(task.last_run_at)} · ${resultText(task.last_result)}`;
});

const deviceCountText = computed(() => {
  if (statsQuery.isPending.value) {
    return t("common.loading");
  }
  const total = statsQuery.data.value?.devices?.total;
  if (total == null) {
    return "-";
  }
  return `${total} / ${t("system.device_unlimited")}`;
});

const serviceAddress = computed(() => window.location.origin);

function refreshAll(): void {
  void infoQuery.refetch();
  void certsQuery.refetch();
  void configQuery.refetch();
  void servicesQuery.refetch();
  void statsQuery.refetch();
  void tasksQuery.refetch();
  if (canViewAgentMonitoring(auth.role)) {
    void agentsQuery.refetch();
  }
}

// 检查更新为占位入口：服务端暂无版本源，仅提示暂未开放
function checkForUpdates(): void {
  showToast(t("system.check_update_unavailable"), "info");
}

const showOpenSource = ref(false);
</script>

<template>
  <div class="tab-content system-info-tab" :class="{ active: props.active }">
    <div v-if="infoQuery.isError.value" class="info-error-banner" role="alert">
      {{ infoQuery.error.value?.message || t("common.load_failed") }}
      <button type="button" class="btn btn-secondary btn-sm" @click="refreshAll">{{ t("common.refresh") }}</button>
    </div>

    <!-- 原型四项：版本与运行 / 采集与接入服务 / 存储与资源 / 许可与支持 -->
    <div class="system-info-grid">
      <SystemSectionCard icon="system" :title="t('system.info_version_runtime')" class="info-panel">
        <template #actions>
          <button type="button" class="btn btn-secondary btn-sm" @click="refreshAll">
            {{ t("common.refresh") }}
          </button>
        </template>
        <dl class="info-detail-list">
          <div>
            <dt>{{ t("system.current_version") }}</dt>
            <dd>FOIMS v{{ info.version || "-" }}</dd>
          </div>
          <div>
            <dt>{{ t("system.build_commit") }}</dt>
            <dd>-</dd>
          </div>
          <div>
            <dt>{{ t("system.runtime_duration") }}</dt>
            <dd>{{ uptimeText }}</dd>
          </div>
          <div>
            <dt>{{ t("system.service_address") }}</dt>
            <dd>{{ serviceAddress }}</dd>
          </div>
          <div>
            <dt>{{ t("system.database") }}</dt>
            <dd>PostgreSQL · {{ databaseStatusText }}</dd>
          </div>
          <div>
            <dt>{{ t("system.redis") }}</dt>
            <dd>{{ t("system.redis_unused") }}</dd>
          </div>
        </dl>
      </SystemSectionCard>

      <SystemSectionCard icon="refresh" :title="t('system.info_access_services')" class="info-panel">
        <dl class="info-detail-list">
          <div>
            <dt>{{ t("system.agent_service") }}</dt>
            <dd>{{ listenText(agentSection, 9100) }}</dd>
          </div>
          <div>
            <dt>{{ t("system.snmp_trap") }}</dt>
            <dd>{{ listenText(trapSection, 162) }}</dd>
          </div>
          <div>
            <dt>{{ t("system.agent_ca_status") }}</dt>
            <dd>{{ caText }}</dd>
          </div>
          <div>
            <dt>{{ t("system.mtls") }}</dt>
            <dd>{{ t("system.mtls_enforced") }}</dd>
          </div>
          <div>
            <dt>{{ t("system.online_agents") }}</dt>
            <dd>{{ onlineAgentsText }}</dd>
          </div>
          <div>
            <dt>{{ t("system.realtime_connections") }}</dt>
            <dd>-</dd>
          </div>
        </dl>
      </SystemSectionCard>

      <SystemSectionCard icon="database" :title="t('system.info_storage_resources')" class="info-panel">
        <dl class="info-detail-list">
          <div>
            <dt>{{ t("system.storage_cpu") }}</dt>
            <dd>{{ t("system.not_collected") }}</dd>
          </div>
          <div>
            <dt>{{ t("system.storage_memory") }}</dt>
            <dd>{{ t("system.not_collected") }}</dd>
          </div>
          <div>
            <dt>{{ t("system.storage_disk") }}</dt>
            <dd>{{ t("system.not_collected") }}</dd>
          </div>
          <div>
            <dt>{{ t("system.backup_dir") }}</dt>
            <dd><code>/usr/share/foims/backups</code></dd>
          </div>
          <div>
            <dt>{{ t("system.last_backup") }}</dt>
            <dd>{{ lastBackupText }}</dd>
          </div>
        </dl>
        <p class="info-panel-hint">{{ t("system.storage_hint") }}</p>
      </SystemSectionCard>

      <SystemSectionCard icon="info" :title="t('system.info_license_support')" class="info-panel">
        <template #actions>
          <div class="card-header-actions">
            <button type="button" class="btn btn-secondary btn-sm" @click="showOpenSource = true">
              {{ t("system.open_source_components") }}
            </button>
            <button type="button" class="btn btn-primary btn-sm" @click="checkForUpdates">
              {{ t("system.check_update") }}
            </button>
          </div>
        </template>
        <dl class="info-detail-list">
          <div>
            <dt>{{ t("system.license_method") }}</dt>
            <dd>{{ t("system.license_community") }}</dd>
          </div>
          <div>
            <dt>{{ t("system.device_count") }}</dt>
            <dd>{{ deviceCountText }}</dd>
          </div>
          <div>
            <dt>{{ t("system.tech_support") }}</dt>
            <dd>{{ t("system.tech_support_value") }}</dd>
          </div>
        </dl>
      </SystemSectionCard>
    </div>

    <OpenSourceModal v-if="showOpenSource" @close="showOpenSource = false" />
  </div>
</template>
