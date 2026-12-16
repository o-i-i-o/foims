<script setup lang="ts">
/**
 * 通知配置页签：SMTP 服务器列表卡片（多服务器，新增/编辑走
 * SmtpServerModal 弹窗，确认与删除即时落库）+ 邮件通知卡片
 * （每收件人独立订阅通知类型，并选择发信服务器）+ Webhook 通知卡片
 * （多目标表格仅展示，新增/编辑走 WebhookTargetModal 弹窗，确认即落库；
 * 删除二次确认后即时落库）。两渠道彼此独立、互不依赖。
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
import { showErrorWithDetail, showToast } from "../../composables/useToast";
import { useDirtyDraft } from "../../composables/useDirtyDraft";
import ConfirmModal from "../ConfirmModal.vue";
import SystemSectionCard from "./SystemSectionCard.vue";
import SmtpServerModal from "./SmtpServerModal.vue";
import WebhookTargetModal from "./WebhookTargetModal.vue";
import type { SmtpServerDraft, SmtpServerFormResult } from "./SmtpServerModal.vue";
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

const smtpServers = ref<SmtpServerDraft[]>([]);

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
// isSuccess 不代表当前 data 已执行过本地水合；缓存命中时 watch immediate 也必须完成回填。
const smtpHydrated = ref(false);

watch(
  () => smtpQuery.data.value,
  (config) => {
    if (!config || !Array.isArray(config.servers)) {
      return;
    }
    smtpServers.value = config.servers.map((server) => ({
      id: server.id,
      name: server.name,
      host: server.host,
      port: String(server.port || 587),
      username: server.username,
      password: "",
      hasPassword: Boolean(server.has_password),
      from: server.from,
      tlsMode: server.tls_mode
    }));
    smtpHydrated.value = true;
  },
  { immediate: true }
);

// 配置未成功加载且完成水合前禁止写操作，避免用空列表覆盖服务端已有配置。
const smtpReady = computed(() => smtpQuery.isSuccess.value && smtpHydrated.value);

// 新增/编辑弹窗：editingServerIndex = -1 表示新增，>=0 表示编辑对应行草稿
const showServerModal = ref(false);
const editingServerIndex = ref(-1);

function openAddServer(): void {
  if (!smtpReady.value) return;
  editingServerIndex.value = -1;
  showServerModal.value = true;
}

function openEditServer(index: number): void {
  if (!smtpReady.value) return;
  editingServerIndex.value = index;
  showServerModal.value = true;
}

// 落库进行中标记：确认/删除即时提交期间禁用相关操作，避免并发覆盖
const persistingSmtp = ref(false);

/** 弹窗确认：立即落库（新增/编辑即时生效），成功后关闭弹窗 */
async function handleServerConfirm(result: SmtpServerFormResult): Promise<void> {
  const index = editingServerIndex.value;
  let next: SmtpServerDraft[];
  if (index < 0) {
    next = [
      ...smtpServers.value,
      { id: crypto.randomUUID(), ...result, hasPassword: result.password !== "" }
    ];
  } else {
    const draft = smtpServers.value[index];
    if (!draft) {
      return;
    }
    next = smtpServers.value.slice();
    next[index] = {
      ...draft,
      ...result,
      // 密码留空表示保留已存密码（与 Webhook 加签密钥同口径）
      password: result.password !== "" ? result.password : draft.password,
      hasPassword: draft.hasPassword || result.password !== ""
    };
  }
  if (await persistSmtpServers(next, "save")) {
    smtpServers.value = next;
    showServerModal.value = false;
  }
}

// 删除前二次确认：确认后立即落库，不再等待独立保存
const deleteServerIndex = ref<number | null>(null);

function requestRemoveServer(index: number): void {
  if (persistingSmtp.value || !smtpReady.value) {
    return;
  }
  deleteServerIndex.value = index;
}

async function confirmRemoveServer(): Promise<void> {
  const index = deleteServerIndex.value;
  deleteServerIndex.value = null;
  if (index === null) {
    return;
  }
  const next = smtpServers.value.slice();
  next.splice(index, 1);
  if (await persistSmtpServers(next, "delete")) {
    smtpServers.value = next;
  }
}

/** 全量落库服务器列表；失败保留原状并提示，返回是否成功 */
async function persistSmtpServers(
  servers: SmtpServerDraft[],
  action: "save" | "delete"
): Promise<boolean> {
  if (persistingSmtp.value || !smtpReady.value) {
    return false;
  }
  persistingSmtp.value = true;
  try {
    const payload: UpdateSmtpConfigRequest = {
      servers: servers.map((server) => ({
        id: server.id,
        name: server.name,
        host: server.host,
        port: Number.parseInt(server.port, 10),
        username: server.username,
        // 留空表示保留已存密码（后端按 id 合并）
        password: server.password,
        from: server.from,
        tls_mode: server.tlsMode
      }))
    };
    const result = await updateSmtpConfig(payload);
    if (result.success) {
      showToast(t(action === "save" ? "smtp.save_success" : "smtp.delete_success"), "success");
      queryClient.invalidateQueries({ queryKey: ["smtp-config"] });
      return true;
    }
    showToast(
      `${t(action === "save" ? "smtp.save_failed" : "smtp.delete_failed")}: ${result.message}`,
      "error"
    );
    return false;
  } finally {
    persistingSmtp.value = false;
  }
}

const testingServerId = ref("");

async function testSmtpServer(server: SmtpServerDraft): Promise<void> {
  if (testingServerId.value !== "" || persistingSmtp.value) {
    return;
  }
  testingServerId.value = server.id;
  try {
    const result = await requestSmtpTest(server.id);
    if (result.success) {
      showToast(t("smtp.test_success"), "success");
    } else {
      showErrorWithDetail(t("smtp.test_failed"), result.message);
    }
  } finally {
    testingServerId.value = "";
  }
}

/** 连接类型展示 */
function secureLabel(tlsMode: SmtpServerDraft["tlsMode"]): string {
  if (tlsMode === "ssl") {
    return t("smtp.ssl_ssl");
  }
  if (tlsMode === "starttls") {
    return t("smtp.ssl_starttls");
  }
  return t("smtp.ssl_none");
}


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
const webhookHydrated = ref(false);

watch(
  () => webhookQuery.data.value,
  (config) => {
    if (!config || !Array.isArray(config.targets)) {
      return;
    }
    webhookTargets.value = config.targets.map((target) => ({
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
    webhookHydrated.value = true;
  },
  { immediate: true }
);

const webhookReady = computed(() => webhookQuery.isSuccess.value && webhookHydrated.value);

// 新增/编辑弹窗：editingIndex = -1 表示新增，>=0 表示编辑对应行草稿
const showTargetModal = ref(false);
const editingTargetIndex = ref(-1);

function openAddTarget(): void {
  if (!webhookReady.value) return;
  editingTargetIndex.value = -1;
  showTargetModal.value = true;
}

function openEditTarget(index: number): void {
  if (!webhookReady.value) return;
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
  if (persisting.value || !webhookReady.value) {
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
  if (persisting.value || !webhookReady.value) {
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
      showErrorWithDetail(t("webhook.test_failed"), result.message);
    }
  } finally {
    testingTargetId.value = "";
  }
}


type ScopeField = "ip_change" | "agent_alert" | "snmp_event";

const recipients = ref<MailRecipient[]>([]);

const recipientsQuery = useQuery<NotificationRecipients>({
  queryKey: ["notification-recipients"],
  queryFn: async () => {
    const result = await getNotificationRecipients();
    if (!result.success || !result.data) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});
const recipientDraft = useDirtyDraft<NotificationRecipients>({
  data: recipientsQuery.data,
  isSuccess: recipientsQuery.isSuccess,
  inputs: [recipients],
  hydrate: (data) => {
    if (!Array.isArray(data.recipients)) return false;
    recipients.value = data.recipients;
    return true;
  }
});

const usersQuery = useQuery({
  queryKey: ["notification-users"],
  queryFn: ({ signal }) => listUsersForPicker(signal),
  enabled: computed(() => props.active)
});

const notifyUsers = computed<User[]>(() => usersQuery.data.value?.items ?? []);
const usersTruncated = computed(() => usersQuery.data.value?.truncated ?? false);
// 保存载荷以已水合的收件人行为准；用户候选只决定展示哪些可编辑行。
const recipientsReady = computed(() => recipientDraft.canSave.value);

/** 用户的订阅范围：未出现在收件人列表中视为全不订阅（不接收），语言按中文、
 * 服务器按默认（空）起底 */
function scopeOf(userId: string): MailRecipient {
  return (
    recipients.value.find((r) => r.user_id === userId) ?? {
      user_id: userId,
      language: "zh",
      smtp_server_id: "",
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

function setSmtpServer(userId: string, value: string): void {
  updateRecipient(userId, { smtp_server_id: value });
}

const savingRecipients = ref(false);

async function saveRecipients(): Promise<void> {
  if (savingRecipients.value || !recipientsReady.value) {
    return;
  }
  const savedRevision = recipientDraft.revision.value;
  // 三类全不勾 = 不接收，不作为收件人保存
  const selected = recipients.value.filter((r) => r.ip_change || r.agent_alert || r.snmp_event);
  // 邮件服务器不做默认占位，保存前必须为每个收件人手动选择
  if (selected.some((r) => !r.smtp_server_id)) {
    showToast(t("notification.smtp_server_required"), "error");
    return;
  }
  savingRecipients.value = true;
  try {
    const payload: NotificationRecipients = { recipients: selected };
    const result = await updateNotificationRecipients(payload);
    if (result.success) {
      const refreshed = await recipientsQuery.refetch();
      if (refreshed.isSuccess) recipientDraft.markSaved(savedRevision);
      showToast(t("notification.save_success"), "success");
    } else {
      showErrorWithDetail(t("notification.save_failed"), result.message);
    }
  } finally {
    savingRecipients.value = false;
  }
}
</script>

<template>
  <div class="tab-content" :class="{ active: props.active }">
    <div class="system-config-section">
      <!-- SMTP 服务器列表（多服务器：新增/编辑走弹窗，确认与删除即时落库） -->
      <SystemSectionCard icon="mail" :title="t('smtp.server_settings')">
        <template #actions>
          <div v-if="!readonly" class="card-header-actions">
            <button
              type="button"
              class="btn btn-primary btn-sm"
              :disabled="persistingSmtp || !smtpReady"
              @click="openAddServer"
            >
              {{ t("smtp.add_server") }}
            </button>
          </div>
        </template>
      <div class="table-container">
        <table class="data-table smtp-table">
          <thead>
            <tr>
              <th>{{ t("smtp.server_name") }}</th>
              <th>{{ t("smtp.host") }}</th>
              <th>{{ t("smtp.from") }}</th>
              <th class="col-center">{{ t("smtp.secure_type") }}</th>
              <th class="col-center">{{ t("common.actions") }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-if="smtpServers.length === 0" class="empty-row">
              <td colspan="5" class="text-center">{{ t("smtp.empty") }}</td>
            </tr>
            <tr v-for="(server, index) in smtpServers" v-else :key="server.id">
              <td>
                <span v-if="server.name" class="smtp-server-name">{{ server.name }}</span>
                <span v-else class="cell-muted">—</span>
                <span v-if="index === 0" class="smtp-default-tag">{{ t("smtp.default_tag") }}</span>
              </td>
              <td>{{ server.host }}:{{ server.port }}</td>
              <td>{{ server.from }}</td>
              <td class="col-center">{{ secureLabel(server.tlsMode) }}</td>
              <td class="col-center smtp-actions-cell">
                <button
                  type="button"
                  class="btn btn-secondary btn-sm"
                  :disabled="readonly || persistingSmtp || !smtpReady"
                  @click="openEditServer(index)"
                >
                  {{ t("common.edit") }}
                </button>
                <button
                  type="button"
                  class="btn btn-secondary btn-sm"
                  :disabled="readonly || persistingSmtp || testingServerId !== ''"
                  @click="testSmtpServer(server)"
                >
                  {{ t("smtp.test") }}
                </button>
                <button
                  type="button"
                  class="btn btn-danger btn-sm"
                  :disabled="readonly || persistingSmtp || !smtpReady"
                  @click="requestRemoveServer(index)"
                >
                  {{ t("common.delete") }}
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      </SystemSectionCard>

      <!-- 邮件通知（每收件人独立订阅通知类型） -->
      <SystemSectionCard icon="bell" :title="t('notification.settings')">
        <template #actions>
          <button v-if="!readonly" type="button" class="btn btn-primary btn-sm" :disabled="savingRecipients || !recipientsReady" @click="saveRecipients">
            {{ t("common.save") }}
          </button>
        </template>
      <div class="table-container recipients-table-container">
      <table class="recipients-table">
        <thead>
          <tr>
            <th>{{ t("notification.col_user") }}</th>
            <th>{{ t("notification.smtp_server") }}</th>
            <th>{{ t("notification.language_label") }}</th>
            <th>{{ t("notification.type_ip_change") }}</th>
            <th>{{ t("notification.type_agent_alert") }}</th>
            <th>{{ t("notification.type_snmp_event") }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="notifyUsers.length === 0" class="empty-row">
            <td colspan="6" class="text-center">{{ t("common.no_data") }}</td>
          </tr>
          <tr v-for="user in notifyUsers" v-else :key="user.id">
            <td>
              <span class="user-name">{{ user.username }}</span>
              <span class="user-email">{{ user.email }}</span>
            </td>
            <td>
              <select
                :value="scopeOf(user.id).smtp_server_id"
                class="form-control recipient-server-select"
                :disabled="readonly || !recipientsReady"
                :aria-label="`${user.username} ${t('notification.smtp_server')}`"
                @change="setSmtpServer(user.id, ($event.target as HTMLSelectElement).value)"
              >
                <option v-for="server in smtpServers" :key="server.id" :value="server.id">
                  {{ server.name || `${server.host}:${server.port}` }}
                </option>
              </select>
            </td>
            <td>
              <select
                :value="scopeOf(user.id).language"
                class="form-control recipient-lang-select"
                :disabled="readonly || !recipientsReady"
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
                  :disabled="readonly || !recipientsReady"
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
                  :disabled="readonly || !recipientsReady"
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
                  :disabled="readonly || !recipientsReady"
                  :aria-label="`${user.username} ${t('notification.type_snmp_event')}`"
                  @change="setScope(user.id, 'snmp_event', ($event.target as HTMLInputElement).checked)"
                >
              </label>
            </td>
          </tr>
        </tbody>
      </table>
      </div>
      <p v-if="usersTruncated" class="form-hint" role="alert">
        {{ t("common.options_truncated_no_search", {
          loaded: usersQuery.data.value?.items.length ?? 0,
          total: usersQuery.data.value?.total ?? 0
        }) }}
      </p>
      <div class="form-hint">{{ t("notification.recipients_hint") }}</div>
      </SystemSectionCard>

      <!-- Webhook 通知设置（多目标：新增/编辑走弹窗，确认与删除即时落库） -->
      <SystemSectionCard icon="link" :title="t('webhook.settings')">
        <template #actions>
          <div v-if="!readonly" class="card-header-actions">
            <button
              type="button"
              class="btn btn-secondary btn-sm"
              :disabled="persisting || !webhookReady"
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
                :disabled="readonly || persisting || !webhookReady"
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
                :disabled="readonly || persisting || !webhookReady"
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

    <!-- SMTP 服务器新增/编辑弹窗（确认即落库，成功后由父组件关闭） -->
    <SmtpServerModal
      v-if="showServerModal"
      :server="editingServerIndex >= 0 ? smtpServers[editingServerIndex] ?? null : null"
      :saving="persistingSmtp"
      @confirm="handleServerConfirm"
      @close="showServerModal = false"
    />

    <!-- 删除 SMTP 服务器二次确认 -->
    <ConfirmModal
      v-if="deleteServerIndex !== null"
      :message="t('smtp.confirm_delete')"
      :title="t('common.confirm')"
      danger
      @confirm="confirmRemoveServer"
      @cancel="deleteServerIndex = null"
    />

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
