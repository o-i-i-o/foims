<script setup lang="ts">
/**
 * Webhook 目标新增/编辑弹窗：名称（可选）+ 渠道类型 + 推送地址（必填，
 * 原生表单校验）+ 通用渠道自定义推送模板（仅 generic 渠道展示）+
 * 钉钉加签密钥（仅钉钉渠道展示，留空保留已存密钥）+
 * 通知语言（推送文案按目标设置的语言取值）+ 接收内容订阅范围。
 * 确认由父组件立即落库，成功后关闭弹窗；落库期间禁用确认按钮。
 */
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import ModalShell from "../ModalShell.vue";
import type { WebhookChannel } from "../../types/api/generated/WebhookChannel";
import type { NotifyLang } from "../../types/api/generated/NotifyLang";

export interface WebhookTargetDraft {
  id: string;
  name: string;
  channel: WebhookChannel;
  url: string;
  /** 新输入的加签密钥（空串 = 保留已存密钥） */
  secret: string;
  /** 是否已有落库密钥（决定密钥输入框 placeholder 口径） */
  hasSecret: boolean;
  /** 通知语言（推送文案按目标设置的语言取值） */
  language: NotifyLang;
  /** 通用渠道自定义推送 JSON 模板（{{title}}/{{message}} 占位符；空 = 默认格式） */
  template: string;
  ipChange: boolean;
  agentAlert: boolean;
  snmpEvent: boolean;
}

/** 弹窗确认回传：表单可编辑字段（id 由列表侧维护） */
export interface WebhookTargetFormResult {
  name: string;
  channel: WebhookChannel;
  url: string;
  secret: string;
  language: NotifyLang;
  template: string;
  ipChange: boolean;
  agentAlert: boolean;
  snmpEvent: boolean;
}

const props = withDefaults(
  defineProps<{ target?: WebhookTargetDraft | null; saving?: boolean }>(),
  { target: null, saving: false }
);

const emit = defineEmits<{ close: []; confirm: [result: WebhookTargetFormResult] }>();

const { t } = useI18n();

const formRef = ref<HTMLFormElement | null>(null);
const name = ref(props.target?.name ?? "");
const channel = ref<WebhookChannel>(props.target?.channel ?? "generic");
const url = ref(props.target?.url ?? "");
const secret = ref("");
const language = ref<NotifyLang>(props.target?.language ?? "zh");
const template = ref(props.target?.template ?? "");
// 模板占位示例为 JSON 代码语法，不经 vue-i18n 翻译（花括号会触发消息编译器插值解析）
const TEMPLATE_PLACEHOLDER = '{"title":"{{title}}","message":"{{message}}"}';
const ipChange = ref(props.target?.ipChange ?? true);
const agentAlert = ref(props.target?.agentAlert ?? true);
const snmpEvent = ref(props.target?.snmpEvent ?? true);

/** 确认：原生校验通过后回传表单结果，由列表侧写回草稿 */
function handleConfirm(): void {
  const form = formRef.value;
  if (form && !form.checkValidity()) {
    form.reportValidity();
    return;
  }
  emit("confirm", {
    name: name.value,
    channel: channel.value,
    url: url.value,
    secret: secret.value,
    language: language.value,
    template: template.value,
    ipChange: ipChange.value,
    agentAlert: agentAlert.value,
    snmpEvent: snmpEvent.value
  });
}
</script>

<template>
  <ModalShell size="md" @close="emit('close')">
    <template #title>
      {{ t(target ? "webhook.edit_target" : "webhook.add_target") }}
    </template>

    <form ref="formRef">

      <div class="form-row">
        <div class="form-group">
          <label for="webhook-target-name">{{ t("webhook.target_name") }}</label>
          <input
            id="webhook-target-name"
            v-model="name"
            type="text"
            maxlength="100"
            :placeholder="t('webhook.target_name_placeholder')"
            :aria-label="t('webhook.target_name')"
          >
        </div>
        <div class="form-group">
          <label for="webhook-target-channel">{{ t("webhook.channel") }}<span class="required">*</span></label>
          <select id="webhook-target-channel" v-model="channel" :aria-label="t('webhook.channel')">
            <option value="generic">{{ t("webhook.channel_generic") }}</option>
            <option value="dingtalk">{{ t("webhook.channel_dingtalk") }}</option>
            <option value="wecom">{{ t("webhook.channel_wecom") }}</option>
          </select>
        </div>
      </div>
      <div class="form-row">
        <div class="form-group">
          <label for="webhook-target-url">{{ t("webhook.url") }}<span class="required">*</span></label>
          <input
            id="webhook-target-url"
            v-model="url"
            type="url"
            maxlength="2048"
            required
            autocomplete="off"
            :placeholder="t(channel === 'wecom' ? 'webhook.url_placeholder_wecom' : 'webhook.url_placeholder_generic')"
            :aria-label="t('webhook.url')"
          >
        </div>
      </div>
      <div v-if="channel === 'generic'" class="form-row">
        <div class="form-group">
          <label for="webhook-target-template">{{ t("webhook.template") }}</label>
          <textarea
            id="webhook-target-template"
            v-model="template"
            rows="4"
            maxlength="4096"
            :placeholder="TEMPLATE_PLACEHOLDER"
            :aria-label="t('webhook.template')"
          ></textarea>
          <div class="form-hint">{{ t("webhook.template_hint") }}</div>
        </div>
      </div>
      <div v-if="channel === 'dingtalk'" class="form-row">
        <div class="form-group">
          <label for="webhook-target-secret">{{ t("webhook.dingtalk_secret") }}</label>
          <input
            id="webhook-target-secret"
            v-model="secret"
            type="password"
            maxlength="256"
            autocomplete="new-password"
            :placeholder="t(props.target?.hasSecret ? 'webhook.dingtalk_secret_configured' : 'webhook.dingtalk_secret_input')"
            :aria-label="t('webhook.dingtalk_secret')"
          >
        </div>
      </div>
      <div class="form-row">
        <div class="form-group">
          <label for="webhook-target-language">{{ t("notification.language_label") }}</label>
          <select id="webhook-target-language" v-model="language" :aria-label="t('notification.language_label')">
            <option value="zh">{{ t("notification.lang_zh") }}</option>
            <option value="en">{{ t("notification.lang_en") }}</option>
          </select>
        </div>
      </div>
      <div class="form-row">
        <div class="form-group">
          <label>{{ t("webhook.scope_label") }}</label>
          <div class="webhook-scope">
            <label class="form-switch webhook-scope-item">
              <span>{{ t("notification.type_ip_change") }}</span>
              <input v-model="ipChange" type="checkbox">
            </label>
            <label class="form-switch webhook-scope-item">
              <span>{{ t("notification.type_agent_alert") }}</span>
              <input v-model="agentAlert" type="checkbox">
            </label>
            <label class="form-switch webhook-scope-item">
              <span>{{ t("notification.type_snmp_event") }}</span>
              <input v-model="snmpEvent" type="checkbox">
            </label>
          </div>
        </div>
      </div>
      <div class="form-hint">{{ t("webhook.url_hint") }}</div>
    </form>

    <template #footer>
      <button type="button" class="btn-secondary" @click="emit('close')">
        {{ t("common.cancel") }}
      </button>
      <button type="button" class="btn-primary" :disabled="props.saving" @click="handleConfirm">
        {{ t("common.confirm") }}
      </button>
    </template>
  </ModalShell>
</template>
