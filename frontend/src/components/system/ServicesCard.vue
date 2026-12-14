<script setup lang="ts">
/**
 * 服务管理卡片：foims / nginx 双行
 * 状态表（systemd 注册态/运行态/自启/运行时长）。仅提供重启、重载与启用自启：
 * 启动/停止/禁用自启会导致服务停止后 Web 界面不可达且无法经程序自身恢复，
 * 故全链路不提供，启停与自启开关由运维在服务器上执行 systemctl 完成。
 * 后端对 restart 先响应后延迟执行：重启由前端轮询确认恢复（foims 恢复后
 * 整页刷新，nginx 仅刷新状态表）。
 */
import { computed, onUnmounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery } from "@tanstack/vue-query";
import { getSystemServices, runServiceOp, type ServiceStatusItem } from "../../api/system";
import { formatUptime } from "../../utils/formatter";
import { isSectionReadonly } from "../../utils/roleCapabilities";
import { showToast } from "../../composables/useToast";
import { useNowTick } from "../../composables/useNowTick";
import ConfirmModal from "../ConfirmModal.vue";
import SystemSectionCard from "./SystemSectionCard.vue";

const props = withDefaults(defineProps<{ active?: boolean }>(), { active: false });

/** 服务操作类型（与后端路由段一致；后端不提供 start/stop/disable） */
type ServiceOp = "restart" | "reload" | "enable";

const { t } = useI18n();

const readonly = isSectionReadonly("system");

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

const services = computed(() => (Array.isArray(servicesQuery.data.value) ? servicesQuery.data.value : []));

// 运行时长前端推进：以最近一次成功取数时刻（dataUpdatedAt）为基准，
// 共享秒级时钟补足两次取数之间的流逝秒数，取数成功即自动重置基准
const nowTick = useNowTick();
const uptimeElapsedSecs = computed(() =>
  Math.max(0, Math.floor((nowTick.value - servicesQuery.dataUpdatedAt.value) / 1000))
);

// 状态徽章分级：未注册 / 运行中 / 失败 / 已停止，title 展示原始 state 与补充说明
function badgeMeta(item: ServiceStatusItem): { cls: string; text: string; title: string } {
  const baseTitle = `${item.active_state || "-"} / ${item.sub_state || "-"}`;
  const title = item.status_text ? `${baseTitle}\n${item.status_text}` : baseTitle;
  if (!item.registered) {
    return { cls: "svc-unregistered", text: t("services.status_unregistered"), title: t("services.unregistered_hint") };
  }
  if (item.active) {
    return { cls: "svc-active", text: t("services.status_active"), title };
  }
  if (item.active_state === "failed") {
    return { cls: "svc-failed", text: t("services.status_failed"), title };
  }
  return { cls: "svc-inactive", text: t("services.status_inactive"), title };
}

/** systemd 单元名（受管服务固定 foims / nginx 两个） */
function unitName(service: string): string {
  return service === "foims" ? "foims.service" : "nginx.service";
}

const opInFlight = ref(false);
const confirmOp = ref<null | { service: string; op: ServiceOp }>(null);

/** 每个服务最多一个恢复轮询；checking 防止慢请求期间叠加下一轮 GET。 */
interface RecoveryPoll {
  timer: ReturnType<typeof setInterval>;
  checking: boolean;
}
const recoveryPolls = new Map<string, RecoveryPoll>();
let reloadTimer: ReturnType<typeof setTimeout> | null = null;
let disposed = false;

function stopRecoveryPoll(service: string): void {
  const poll = recoveryPolls.get(service);
  if (!poll) {
    return;
  }
  clearInterval(poll.timer);
  recoveryPolls.delete(service);
}

function requestOp(service: string, op: ServiceOp): void {
  if (opInFlight.value) {
    return;
  }
  if (op === "restart") {
    confirmOp.value = { service, op };
    return;
  }
  void runOp(service, op);
}

function confirmMessage(): string {
  const target = confirmOp.value;
  if (!target) {
    return "";
  }
  const name = t(`services.name_${target.service}`);
  const unit = unitName(target.service);
  return t("services.confirm_restart", { name, unit });
}

function onOpConfirmed(): void {
  const target = confirmOp.value;
  confirmOp.value = null;
  if (target) {
    void runOp(target.service, target.op);
  }
}

async function runOp(service: string, op: ServiceOp): Promise<void> {
  if (opInFlight.value) {
    return;
  }
  opInFlight.value = true;
  try {
    const result = await runServiceOp(service, op);
    if (!result.success) {
      showToast(result.message, "error");
      return;
    }
    if (op === "restart") {
      // 命令已送达、后台延迟执行：轮询等待服务恢复；卸载后不再启动轮询。
      if (!disposed) {
        showToast(t("services.restart_sent"), "info");
        waitForServiceRecovery(service);
      }
      return;
    }
    showToast(t("services.op_done", { name: t(`services.name_${service}`), op: t(`services.op_${op}`) }), "success");
    servicesQuery.refetch();
  } finally {
    opInFlight.value = false;
  }
}

// 重启恢复轮询：重启窗口期连接失败属预期继续轮询；超时提示手动刷新。
// 先清该服务旧轮询，再按服务单飞；卸载后迟到响应不再提示或刷新页面。
function waitForServiceRecovery(service: string): void {
  if (disposed) return;
  stopRecoveryPoll(service);
  const deadline = Date.now() + 40000;
  const poll: RecoveryPoll = {
    timer: setInterval(() => {
      const current = recoveryPolls.get(service);
      if (current !== poll) {
        return;
      }
      if (Date.now() > deadline) {
        stopRecoveryPoll(service);
        showToast(t("services.restart_timeout"), "warning");
        return;
      }
      if (current.checking) {
        return;
      }
      current.checking = true;
      void getSystemServices()
        .then((result) => {
          if (recoveryPolls.get(service) !== poll) {
            return;
          }
          const target =
            result.success && Array.isArray(result.data)
              ? result.data.find((item) => item.name === service)
              : null;
          if (target?.active) {
            stopRecoveryPoll(service);
            showToast(t("services.restart_recovered"), "success");
            if (service === "foims") {
              // foims 恢复后整页刷新（重建会话状态）；卸载时取消延迟任务
              reloadTimer = setTimeout(() => location.reload(), 800);
            } else {
              void servicesQuery.refetch();
            }
          }
        })
        .catch(() => {
          // 重启窗口期后端不可达：保持轮询
        })
        .finally(() => {
          if (recoveryPolls.get(service) === poll) {
            poll.checking = false;
          }
        });
    }, 2000),
    checking: false
  };
  recoveryPolls.set(service, poll);
}

onUnmounted(() => {
  disposed = true;
  for (const service of recoveryPolls.keys()) {
    stopRecoveryPoll(service);
  }
  if (reloadTimer !== null) {
    clearTimeout(reloadTimer);
    reloadTimer = null;
  }
});
</script>

<template>
  <SystemSectionCard icon="refresh" :title="t('services.title')">
    <template #actions>
      <button type="button" class="btn btn-secondary btn-sm" @click="servicesQuery.refetch()">
        {{ t("common.refresh") }}
      </button>
    </template>
    <div class="table-container cert-table-container">
    <table class="data-table" :aria-label="t('services.title')">
      <thead>
        <tr>
          <th>{{ t("services.col_service") }}</th>
          <th>{{ t("services.col_unit") }}</th>
          <th class="col-center">{{ t("services.col_status") }}</th>
          <th class="col-center">{{ t("services.col_enabled") }}</th>
          <th class="col-center">{{ t("services.col_uptime") }}</th>
          <th class="col-center">{{ t("common.actions") }}</th>
        </tr>
      </thead>
      <tbody>
        <tr v-if="servicesQuery.isError.value" class="empty-row">
          <td colspan="6" class="text-center">{{ servicesQuery.error.value?.message || t("services.load_failed") }}</td>
        </tr>
        <tr v-else-if="services.length === 0" class="empty-row">
          <td colspan="6" class="text-center">{{ t("common.no_data") }}</td>
        </tr>
        <tr v-for="item in services" v-else :key="item.name">
          <td>{{ t(`services.name_${item.name}`) }}</td>
          <td>{{ item.unit }}</td>
          <td class="col-center">
            <span class="svc-badge" :class="badgeMeta(item).cls" :title="badgeMeta(item).title">{{ badgeMeta(item).text }}</span>
          </td>
          <td class="col-center">
            <span v-if="item.registered" class="svc-badge" :class="item.enabled ? 'svc-active' : 'svc-inactive'">
              {{ item.enabled ? t("services.enabled_on") : t("services.enabled_off") }}
            </span>
            <span v-else class="svc-unregistered-hint">{{ t("services.uptime_unavailable") }}</span>
          </td>
          <td class="col-center">{{ item.uptime_seconds != null ? formatUptime(item.uptime_seconds + uptimeElapsedSecs) : t("services.uptime_unavailable") }}</td>
          <td class="col-center svc-actions-cell">
            <span v-if="!item.registered" class="svc-unregistered-hint">{{ t("services.unregistered_hint") }}</span>
            <template v-else-if="!readonly">
              <button type="button" class="btn btn-secondary btn-sm" @click="requestOp(item.name, 'restart')">
                {{ t("services.op_restart") }}
              </button>
              <button v-if="item.reload_supported" type="button" class="btn btn-secondary btn-sm" :disabled="!item.active" @click="requestOp(item.name, 'reload')">
                {{ t("services.op_reload") }}
              </button>
              <!-- 启用自启：已启用时不可点击（无禁用自启入口，避免服务脱离自启保障后停机无法经程序恢复） -->
              <button
                type="button"
                class="btn btn-secondary btn-sm"
                :disabled="item.enabled"
                @click="requestOp(item.name, 'enable')"
              >
                {{ t("services.op_enable") }}
              </button>
            </template>
          </td>
        </tr>
      </tbody>
    </table>
    </div>
  </SystemSectionCard>

  <ConfirmModal
    v-if="confirmOp"
    :message="confirmMessage()"
    @confirm="onOpConfirmed"
    @cancel="confirmOp = null"
  />
</template>
