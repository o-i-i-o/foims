<script setup lang="ts">
/**
 * SMTP 服务器新增/编辑弹窗：名称（可选）+ 服务器地址 + 端口 + 用户名 +
 * 密码（留空保留已存密码）+ 发件人邮箱 + SSL 连接类型。
 * 确认由父组件立即落库，成功后关闭弹窗；落库期间禁用确认按钮。
 */
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import ModalShell from "../ModalShell.vue";

export interface SmtpServerDraft {
  id: string;
  name: string;
  host: string;
  /** 表单态端口，提交时转为 number */
  port: string;
  username: string;
  /** 新输入的密码（空串 = 保留已存密码） */
  password: string;
  /** 是否已有落库密码（决定密码输入框 placeholder 口径） */
  hasPassword: boolean;
  from: string;
  secure: boolean;
}

/** 弹窗确认回传：表单可编辑字段（id 由列表侧维护） */
export interface SmtpServerFormResult {
  name: string;
  host: string;
  /** 表单态端口，落库时统一转为 number */
  port: string;
  username: string;
  password: string;
  from: string;
  secure: boolean;
}

const props = withDefaults(
  defineProps<{ server?: SmtpServerDraft | null; saving?: boolean }>(),
  { server: null, saving: false }
);

const emit = defineEmits<{ close: []; confirm: [result: SmtpServerFormResult] }>();

const { t } = useI18n();

const formRef = ref<HTMLFormElement | null>(null);
const name = ref(props.server?.name ?? "");
const host = ref(props.server?.host ?? "");
const port = ref(props.server?.port ?? "587");
const username = ref(props.server?.username ?? "");
const password = ref("");
// 配置只持久化布尔 secure，无法区分 SSL/STARTTLS；已有配置按 SSL 回显
const secureType = ref(props.server?.secure ? "ssl" : "none");
const from = ref(props.server?.from ?? "");

/** 确认：原生校验通过后回传表单结果，由列表侧写回草稿 */
function handleConfirm(): void {
  const form = formRef.value;
  if (form && !form.checkValidity()) {
    form.reportValidity();
    return;
  }
  const parsedPort = Number.parseInt(port.value, 10);
  if (!Number.isFinite(parsedPort) || parsedPort < 1 || parsedPort > 65535) {
    form?.reportValidity();
    return;
  }
  emit("confirm", {
    name: name.value,
    host: host.value,
    port: port.value,
    username: username.value,
    password: password.value,
    from: from.value,
    secure: secureType.value !== "none"
  });
}
</script>

<template>
  <ModalShell size="md" @close="emit('close')">
    <template #title>
      {{ t(props.server ? "smtp.edit_server" : "smtp.add_server") }}
    </template>

    <form ref="formRef">
      <div class="form-row">
        <div class="form-group">
          <label for="smtp-server-name">{{ t("smtp.server_name") }}</label>
          <input
            id="smtp-server-name"
            v-model="name"
            type="text"
            maxlength="100"
            :placeholder="t('smtp.server_name_placeholder')"
            :aria-label="t('smtp.server_name')"
          >
        </div>
        <div class="form-group">
          <label for="smtp-server-from">{{ t("smtp.from") }}<span class="required">*</span></label>
          <input
            id="smtp-server-from"
            v-model="from"
            type="email"
            required
            autocomplete="off"
            :placeholder="t('smtp.from_placeholder')"
            :aria-label="t('smtp.from')"
          >
        </div>
      </div>
      <div class="form-row">
        <div class="form-group">
          <label for="smtp-server-host">{{ t("smtp.host") }}<span class="required">*</span></label>
          <input
            id="smtp-server-host"
            v-model="host"
            type="text"
            required
            maxlength="255"
            autocomplete="off"
            :placeholder="t('smtp.host_placeholder')"
            :aria-label="t('smtp.host')"
          >
        </div>
        <div class="form-group">
          <label for="smtp-server-port">{{ t("smtp.port") }}<span class="required">*</span></label>
          <input
            id="smtp-server-port"
            v-model="port"
            type="number"
            required
            min="1"
            max="65535"
            placeholder="587"
            :aria-label="t('smtp.port')"
          >
        </div>
      </div>
      <div class="form-row">
        <div class="form-group">
          <label for="smtp-server-username">{{ t("smtp.username") }}<span class="required">*</span></label>
          <input
            id="smtp-server-username"
            v-model="username"
            type="text"
            required
            maxlength="100"
            autocomplete="off"
            :placeholder="t('smtp.username_placeholder')"
            :aria-label="t('smtp.username')"
          >
        </div>
        <div class="form-group">
          <label for="smtp-server-password">{{ t("smtp.password") }}<span v-if="!props.server?.hasPassword" class="required">*</span></label>
          <input
            id="smtp-server-password"
            v-model="password"
            type="password"
            maxlength="200"
            autocomplete="new-password"
            :required="!props.server?.hasPassword"
            :placeholder="t(props.server?.hasPassword ? 'smtp.password_configured' : 'smtp.password_input')"
            :aria-label="t('smtp.password')"
          >
        </div>
      </div>
      <div class="form-row">
        <div class="form-group">
          <label for="smtp-server-secure-type">{{ t("smtp.secure_type") }}</label>
          <select id="smtp-server-secure-type" v-model="secureType" :aria-label="t('smtp.secure_type')">
            <option value="none">{{ t("smtp.ssl_none") }}</option>
            <option value="ssl">{{ t("smtp.ssl_ssl") }}</option>
            <option value="starttls">{{ t("smtp.ssl_starttls") }}</option>
          </select>
        </div>
      </div>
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
