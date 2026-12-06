<script setup lang="ts">
/**
 * 通知配置页签：SMTP 服务器卡片（未配置属正常业务态）+ 邮件通知卡片
 * （每收件人独立订阅通知类型）+ Webhook 通知卡片（多目标表格仅展示，
 * 新增/编辑走 WebhookTargetModal 弹窗，确认即落库；删除二次确认后即时落库）。
 * 两渠道彼此独立、互不依赖。
 */
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery, useQueryClient } from "@tanstack/vue-query";
import {
  getNotificationRecipients,
  getSmtpConfig,
  getWebhookConfig,
  testSmtpConnection as requestSmtpTest,
  testWebhookTarget as requestWebhookTest,
  updateNotificationRecipients,
  updateSmtpConfig,
  updateWebhookConfig
} from "../../api/system";
import { listUsersForPicker } from "../../api/users";
import { isSectionReadonly } from "../../utils/roleCapabilities";
import { showToast } from "../../composables/useToast";
import ConfirmModal from "../ConfirmModal.vue";
import SystemSectionCard from "./SystemSectionCard.vue";
import WebhookTargetModal from "./WebhookTargetModal.vue";
import type { WebhookTargetDraft, WebhookTargetFormResult } from "./WebhookTargetModal.vue";
import type { UpdateSmtpConfigRequest } from "../../types/api/generated/UpdateSmtpConfigRequest";
import type { UpdateWebhookConfigRequest } from "../../types/api/generated/UpdateWebhookConfigRequest";
import type { NotificationRecipients } from "../../types/api/generated/NotificationRecipients";
import type { MailRecipient } from "../../types/api/generated/MailRecipient";
import type { NotifyLang } from "../../types/api/generated/NotifyLang";
import type { User } from "../../types/api/generated/User";

const props = withDefaults(defineProps<{ active?: boolean }>(), { active: false });

const { t } = useI18n();
const queryClient = useQueryClient();

const readonly = isSectionReadonly("system");

const smtpHost = ref("");
const smtpPort = ref("587");
const smtpUsername = ref("");
const smtpPassword = ref("");
const smtpFrom = ref("");
// 下拉三态（none/ssl/starttls），提交时折叠为 secure 布尔
const secureType = ref("none");
const smtpHasPassword = ref(false);

const smtpQuery = useQuery({
  queryKey: ["smtp-config"],
  queryFn: async () => {
    const result = await getSmtpConfig();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

watch(
  () => smtpQuery.data.value,
  (config) => {
    if (!config) {
      return;
    }
    if (config.configured) {
      smtpHost.value = config.host || "";
      smtpPort.value = String(config.port || 587);
      smtpUsername.value = config.username || "";
      smtpFrom.value = config.from || "";
      secureType.value = config.secure ? "ssl" : "none";
      smtpHasPassword.value = Boolean(config.has_password);
    } else {
      // 未配置：清空表单（未配置是正常业务状态）
      smtpHost.value = "";
      smtpPort.value = "587";
      smtpUsername.value = "";
      smtpFrom.value = "";
      secureType.value = "none";
      smtpHasPassword.value = false;
    }
    smtpPassword.value = "";
  }
);

const savingSmtp = ref(false);

async function saveSmtpConfig(): Promise<void> {
  if (savingSmtp.value) {
    return;
  }
  savingSmtp.value = true;
  try {
    const payload: UpdateSmtpConfigRequest = {
      host: smtpHost.value,
      port: Number.parseInt(smtpPort.value, 10),
      username: smtpUsername.value,
      password: smtpPassword.value,
      from: smtpFrom.value,
      secure: secureType.value !== "none"
    };
    const result = await updateSmtpConfig(payload);
    if (result.success) {
      showToast(t("smtp.save_success"), "success");
      queryClient.invalidateQueries({ queryKey: ["smtp-config"] });
    } else {
      showToast(`${t("smtp.save_failed")}: ${result.message}`, "error");
    }
  } finally {
    savingSmtp.value = false;
  }
}

const testingSmtp = ref(false);

async function testSmtpConnection(): Promise<void> {
  if (testingSmtp.value) {
    return;
  }
  testingSmtp.value = true;
  try {
    const result = await requestSmtpTest();
    if (result.success) {
      showToast(t("smtp.test_success"), "success");
    } else {
      showToast(`${t("smtp.test_failed")}: ${result.message}`, "error");
    }
  } finally {
    testingSmtp.value = false;
  }
}

// ---- Webhook 通知（多目标：每条独立渠道 / 地址 / 加签密钥 / 订阅范围） ----

const webhookTargets = ref<WebhookTargetDraft[]>([]);

const webhookQuery = useQuery({
  queryKey: ["webhook-config"],
  queryFn: async () => {
    const result = await getWebhookConfig();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

watch(
  () => webhookQuery.data.value,
  (config) => {
    if (!config) {
      return;
    }
    webhookTargets.value = (config.targets ?? []).map((target) => ({
      id: target.id,
      name: target.name,
      channel: target.channel,
      url: target.url,
      secret: "",
      hasSecret: Boolean(target.has_secret),
      language: target.language,
      template: target.template ?? "",
      ipChange: target.ip_change !== false,
      agentAlert: target.agent_alert !== false,
      snmpEvent: target.snmp_event !== false
    }));
  }
);

// 新增/编辑弹窗：editingIndex = -1 表示新增，>=0 表示编辑对应行草稿
const showTargetModal = ref(false);
const editingTargetIndex = ref(-1);

function openAddTarget(): void {
  editingTargetIndex.value = -1;
  showTargetModal.value = true;
}

function openEditTarget(index: number): void {
  editingTargetIndex.value = index;
  showTargetModal.value = true;
}

// 落库进行中标记：确认/删除即时提交期间禁用相关操作，避免并发覆盖
const persisting = ref(false);

/** 弹窗确认：立即落库（新增/编辑即时生效），成功后关闭弹窗 */
async function handleTargetConfirm(result: WebhookTargetFormResult): Promise<void> {
  const index = editingTargetIndex.value;
  let next: WebhookTargetDraft[];
  if (index < 0) {
    next = [
      ...webhookTargets.value,
      { id: crypto.randomUUID(), ...result, hasSecret: result.secret !== "" }
    ];
  } else {
    const draft = webhookTargets.value[index];
    if (!draft) {
      return;
    }
    next = webhookTargets.value.slice();
    next[index] = {
      ...draft,
      ...result,
      // 密钥留空表示保留已存密钥（与 SMTP 密码同口径）
      secret: result.secret !== "" ? result.secret : draft.secret,
      hasSecret: draft.hasSecret || result.secret !== ""
    };
  }
  if (await persistWebhookTargets(next, "save")) {
    webhookTargets.value = next;
    showTargetModal.value = false;
  }
}

// 删除前二次确认：确认后立即落库，不再等待独立保存
const deleteTargetIndex = ref<number | null>(null);

function requestRemoveTarget(index: number): void {
  if (persisting.value) {
    return;
  }
  deleteTargetIndex.value = index;
}

async function confirmRemoveTarget(): Promise<void> {
  const index = deleteTargetIndex.value;
  deleteTargetIndex.value = null;
  if (index === null) {
    return;
  }
  const next = webhookTargets.value.slice();
  next.splice(index, 1);
  if (await persistWebhookTargets(next, "delete")) {
    webhookTargets.value = next;
  }
}

/** 接收内容列展示文本（未勾选任何类型显示占位符） */
function scopeText(target: WebhookTargetDraft): string {
  const parts: string[] = [];
  if (target.ipChange) {
    parts.push(t("notification.type_ip_change"));
  }
  if (target.agentAlert) {
    parts.push(t("notification.type_agent_alert"));
  }
  if (target.snmpEvent) {
    parts.push(t("notification.type_snmp_event"));
  }
  return parts.join(", ");
}

/** 全量落库目标列表；失败保留原状并提示，返回是否成功 */
async function persistWebhookTargets(
  targets: WebhookTargetDraft[],
  action: "save" | "delete"
): Promise<boolean> {
  if (persisting.value) {
    return false;
  }
  persisting.value = true;
  try {
    const payload: UpdateWebhookConfigRequest = {
      targets: targets.map((target) => ({
        id: target.id,
        name: target.name,
        channel: target.channel,
        url: target.url,
        // 加签密钥留空表示保留已存密钥（与 SMTP 密码同口径）
        secret: target.secret,
        language: target.language,
        template: target.template,
        ip_change: target.ipChange,
        agent_alert: target.agentAlert,
        snmp_event: target.snmpEvent
      }))
    };
    const result = await updateWebhookConfig(payload);
    if (result.success) {
      showToast(t(action === "save" ? "webhook.save_success" : "webhook.delete_success"), "success");
      queryClient.invalidateQueries({ queryKey: ["webhook-config"] });
      return true;
    }
    showToast(
      `${t(action === "save" ? "webhook.save_failed" : "webhook.delete_failed")}: ${result.message}`,
      "error"
    );
    return false;
  } finally {
    persisting.value = false;
  }
}

const testingTargetId = ref("");

async function testWebhookTarget(target: WebhookTargetDraft): Promise<void> {
  if (testingTargetId.value !== "" || persisting.value) {
    return;
  }
  testingTargetId.value = target.id;
  try {
    const result = await requestWebhookTest(target.id);
    if (result.success) {
      showToast(t("webhook.test_success"), "success");
    } else {
      showToast(`${t("webhook.test_failed")}: ${result.message}`, "error");
    }
  } finally {
    testingTargetId.value = "";
  }
}

// ---- 邮件收件人（每个收件人独立订阅通知类型） ----

type ScopeField = "ip_change" | "agent_alert" | "snmp_event";

const recipients = ref<MailRecipient[]>([]);

const recipientsQuery = useQuery({
  queryKey: ["notification-recipients"],
  queryFn: async () => {
    const result = await getNotificationRecipients();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

watch(
  () => recipientsQuery.data.value,
  (data) => {
    recipients.value = data?.recipients ?? [];
  }
);

const usersQuery = useQuery({
  queryKey: ["notification-users"],
  queryFn: async () => {
    const result = await listUsersForPicker();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

const notifyUsers = computed<User[]>(() => usersQuery.data.value?.items ?? []);

/** 用户的订阅范围：未出现在收件人列表中视为全不订阅（不接收），语言按中文起底 */
function scopeOf(userId: string): MailRecipient {
  return (
    recipients.value.find((r) => r.user_id === userId) ?? {
      user_id: userId,
      language: "zh",
      ip_change: false,
      agent_alert: false,
      snmp_event: false
    }
  );
}

/** 更新用户收件人行（不存在时以「全不订阅」行起底后套用补丁） */
function updateRecipient(userId: string, patch: Partial<MailRecipient>): void {
  const list = recipients.value.slice();
  const existing = list.find((r) => r.user_id === userId);
  const next: MailRecipient = existing
    ? { ...existing, ...patch }
    : { ...scopeOf(userId), ...patch };
  if (existing) {
    list[list.indexOf(existing)] = next;
  } else {
    list.push(next);
  }
  recipients.value = list;
}

function setScope(userId: string, field: ScopeField, value: boolean): void {
  updateRecipient(userId, { [field]: value });
}

function setLanguage(userId: string, value: NotifyLang): void {
  updateRecipient(userId, { language: value });
}

const savingRecipients = ref(false);

async function saveRecipients(): Promise<void> {
  if (savingRecipients.value) {
    return;
  }
  savingRecipients.value = true;
  try {
    // 三类全不勾 = 不接收，不作为收件人保存
    const payload: NotificationRecipients = {
      recipients: recipients.value.filter(
        (r) => r.ip_change || r.agent_alert || r.snmp_event
      )
    };
    const result = await updateNotificationRecipients(payload);
    if (result.success) {
      showToast(t("notification.save_success"), "success");
      queryClient.invalidateQueries({ queryKey: ["notification-recipients"] });
    } else {
      showToast(`${t("notification.save_failed")}: ${result.message}`, "error");
    }
  } finally {
    savingRecipients.value = false;
  }
}
</script>

<template>
  <div class="tab-content" :class="{ active: props.active }">
    <div class="system-config-section">
      <!-- SMTP 服务器设置 -->
      <SystemSectionCard icon="mail" :title="t('smtp.server_settings')">
        <template #actions>
          <div v-if="!readonly" class="card-header-actions">
            <button type="button" class="btn btn-secondary btn-sm" :disabled="testingSmtp" @click="testSmtpConnection">
              {{ t("smtp.test_connection") }}
            </button>
            <button type="button" class="btn btn-primary btn-sm" :disabled="savingSmtp" @click="saveSmtpConfig">
              {{ t("common.save") }}
            </button>
          </div>
        </template>
      <div class="form-row">
        <div class="form-group">
          <label for="smtp-host">{{ t("smtp.host") }}</label>
          <input id="smtp-host" v-model="smtpHost" type="text" :placeholder="t('smtp.host_placeholder')" :aria-label="t('smtp.host')">
        </div>
        <div class="form-group">
          <label for="smtp-port">{{ t("smtp.port") }}</label>
          <input id="smtp-port" v-model="smtpPort" type="number" placeholder="587" :aria-label="t('smtp.port')">
        </div>
        <div class="form-group">
          <label for="smtp-username">{{ t("smtp.username") }}</label>
          <input id="smtp-username" v-model="smtpUsername" type="text" :placeholder="t('smtp.username_placeholder')" :aria-label="t('smtp.username')" autocomplete="off">
        </div>
        <div class="form-group">
          <label for="smtp-password">{{ t("smtp.password") }}</label>
          <input
            id="smtp-password"
            v-model="smtpPassword"
            type="password"
            autocomplete="new-password"
            :placeholder="t(smtpHasPassword ? 'smtp.password_configured' : 'smtp.password_input')"
            :aria-label="t('smtp.password')"
          >
        </div>
        <div class="form-group">
          <label for="smtp-from">{{ t("smtp.from") }}</label>
          <input id="smtp-from" v-model="smtpFrom" type="email" :placeholder="t('smtp.from_placeholder')" :aria-label="t('smtp.from')" autocomplete="off">
        </div>
        <div class="form-group">
          <label for="smtp-secure-type">{{ t("smtp.secure_type") }}</label>
          <select id="smtp-secure-type" v-model="secureType" :aria-label="t('smtp.secure_type')">
            <option value="none">{{ t("smtp.ssl_none") }}</option>
            <option value="ssl">{{ t("smtp.ssl_ssl") }}</option>
            <option value="starttls">{{ t("smtp.ssl_starttls") }}</option>
          </select>
        </div>
      </div>
      </SystemSectionCard>

      <!-- 邮件通知（每收件人独立订阅通知类型） -->
      <SystemSectionCard icon="bell" :title="t('notification.settings')">
        <template #actions>
          <button v-if="!readonly" type="button" class="btn btn-primary btn-sm" :disabled="savingRecipients" @click="saveRecipients">
            {{ t("common.save") }}
          </button>
        </template>
      <div class="table-container recipients-table-container">
      <table class="recipients-table">
        <thead>
          <tr>
            <th>{{ t("notification.col_user") }}</th>
            <th>{{ t("notification.language_label") }}</th>
            <th>{{ t("notification.type_ip_change") }}</th>
            <th>{{ t("notification.type_agent_alert") }}</th>
            <th>{{ t("notification.type_snmp_event") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="notifyUsers.length === 0" class="empty-row">
            <td colspan="5" class="text-center">{{ t("common.no_data") }}</td>
          </tr>
          <tr v-for="user in notifyUsers" v-else :key="user.id">
            <td>
              <span class="user-name">{{ user.username }}</span>
              <span class="user-email">{{ user.email }}</span>
            </td>
            <td>
              <select
                :value="scopeOf(user.id).language"
                class="form-control recipient-lang-select"
                :disabled="readonly"
                :aria-label="`${user.username} ${t('notification.language_label')}`"
                @change="setLanguage(user.id, ($event.target as HTMLSelectElement).value as NotifyLang)"
              >
                <option value="zh">{{ t("notification.lang_zh") }}</option>
                <option value="en">{{ t("notification.lang_en") }}</option>
              </select>
            </td>
            <td>
              <label class="form-switch">
                <input
                  type="checkbox"
                  :checked="scopeOf(user.id).ip_change"
                  :disabled="readonly"
                  :aria-label="`${user.username} ${t('notification.type_ip_change')}`"
                  @change="setScope(user.id, 'ip_change', ($event.target as HTMLInputElement).checked)"
                >
              </label>
            </td>
            <td>
              <label class="form-switch">
                <input
                  type="checkbox"
                  :checked="scopeOf(user.id).agent_alert"
                  :disabled="readonly"
                  :aria-label="`${user.username} ${t('notification.type_agent_alert')}`"
                  @change="setScope(user.id, 'agent_alert', ($event.target as HTMLInputElement).checked)"
                >
              </label>
            </td>
            <td>
              <label class="form-switch">
                <input
                  type="checkbox"
                  :checked="scopeOf(user.id).snmp_event"
                  :disabled="readonly"
                  :aria-label="`${user.username} ${t('notification.type_snmp_event')}`"
                  @change="setScope(user.id, 'snmp_event', ($event.target as HTMLInputElement).checked)"
                >
              </label>
            </td>
          </tr>
        </tbody>
      </table>
      </div>
      <div class="form-hint">{{ t("notification.recipients_hint") }}</div>
      </SystemSectionCard>

      <!-- Webhook 通知设置（多目标：新增/编辑走弹窗，确认与删除即时落库） -->
      <SystemSectionCard icon="link" :title="t('webhook.settings')">
        <template #actions>
          <div v-if="!readonly" class="card-header-actions">
            <button
              type="button"
              class="btn btn-secondary btn-sm"
              :disabled="persisting"
              @click="openAddTarget"
            >
              {{ t("webhook.add_target") }}
            </button>
          </div>
        </template>
      <div class="table-container webhook-table-container">
      <table class="data-table webhook-table">
        <thead>
          <tr>
            <th>{{ t("webhook.target_name") }}</th>
            <th class="col-center">{{ t("webhook.channel") }}</th>
            <th class="col-center">{{ t("notification.language_label") }}</th>
            <th>{{ t("webhook.scope_label") }}</th>
            <th class="col-center">{{ t("common.actions") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="webhookTargets.length === 0" class="empty-row">
            <td colspan="5" class="text-center">{{ t("webhook.empty") }}</td>
          </tr>
          <tr v-for="(target, index) in webhookTargets" v-else :key="target.id">
            <td>
              <span v-if="target.name" class="webhook-target-name">{{ target.name }}</span>
              <span v-else class="cell-muted">—</span>
            </td>
            <td class="col-center">{{ t(`webhook.channel_${target.channel}`) }}</td>
            <td class="col-center">{{ t(`notification.lang_${target.language}`) }}</td>
            <td>
              <span v-if="target.ipChange || target.agentAlert || target.snmpEvent" class="webhook-scope-text">
                {{ scopeText(target) }}
              </span>
              <span v-else class="cell-muted">—</span>
            </td>
            <td class="col-center webhook-actions-cell">
              <button
                type="button"
                class="btn btn-secondary btn-sm"
                :disabled="readonly || persisting"
                @click="openEditTarget(index)"
              >
                {{ t("common.edit") }}
              </button>
              <button
                type="button"
                class="btn btn-secondary btn-sm"
                :disabled="readonly || persisting || testingTargetId !== ''"
                @click="testWebhookTarget(target)"
              >
                {{ t("webhook.test") }}
              </button>
              <button
                type="button"
                class="btn btn-danger btn-sm"
                :disabled="readonly || persisting"
                @click="requestRemoveTarget(index)"
              >
                {{ t("common.delete") }}
              </button>
            </td>
          </tr>
        </tbody>
      </table>
      </div>
      </SystemSectionCard>
    </div>

    <!-- Webhook 目标新增/编辑弹窗（确认即落库，成功后由父组件关闭） -->
    <WebhookTargetModal
      v-if="showTargetModal"
      :target="editingTargetIndex >= 0 ? webhookTargets[editingTargetIndex] ?? null : null"
      :saving="persisting"
      @confirm="handleTargetConfirm"
      @close="showTargetModal = false"
    />

    <!-- 删除目标二次确认 -->
    <ConfirmModal
      v-if="deleteTargetIndex !== null"
      :message="t('webhook.confirm_delete')"
      :title="t('common.confirm')"
      danger
      @confirm="confirmRemoveTarget"
      @cancel="deleteTargetIndex = null"
    />
  </div>
</template>
