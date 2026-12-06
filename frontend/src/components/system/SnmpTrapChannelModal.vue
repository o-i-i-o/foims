<script setup lang="ts">
/**
 * SNMP Trap 接收通道新增/编辑弹窗：版本（v1/v2c / v3）在弹窗内下拉选择，
 * 编辑时锁定为行类型。v1/v2c 填团体名 + 用户名（备注名，随团体字一并
 * 保存，不参与接收鉴权）；v3 填用户名 + 认证/加密协议与密码。确认仅回写
 * 页面草稿，统一落库由卡片"保存"承担；密码留空且有已配置标记时由列表侧
 * 沿用已存值。
 */
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import ModalShell from "../ModalShell.vue";
import { showToast } from "../../composables/useToast";
import {
  AUTH_PROTOCOLS,
  PRIV_PROTOCOLS,
  type TrapChannelDraft,
  type TrapChannelKind,
  type TrapChannelResult
} from "./snmpTrap";

const props = withDefaults(
  defineProps<{
    /** 编辑时锁定为行类型；新增时为 null，由弹窗内版本下拉选择 */
    kind?: TrapChannelKind | null;
    draft?: TrapChannelDraft | null;
    /** 其他已存在的 v3 用户名（查重，不含当前编辑行） */
    existingUsernames?: string[];
    /** 其他已存在的 v1/v2c 团体名（查重，不含当前编辑行） */
    existingCommunities?: string[];
  }>(),
  { kind: null, draft: null, existingUsernames: () => [], existingCommunities: () => [] }
);

const emit = defineEmits<{ close: []; confirm: [result: TrapChannelResult] }>();

const { t } = useI18n();

const isEdit = computed(() => props.draft !== null);
const version = ref<TrapChannelKind>(props.kind ?? "community");

const name = ref(props.draft?.name ?? "");
// v1/v2c 行的用户名：备注名，随团体字一并保存
const displayName = ref(props.draft?.username ?? "");
const authProtocol = ref(props.draft?.auth_protocol ?? "");
const authPassword = ref("");
const authHasValue = props.draft?.authHasValue ?? false;
const privProtocol = ref(props.draft?.priv_protocol ?? "");
const privPassword = ref("");
const privHasValue = props.draft?.privHasValue ?? false;

// 密码留空且有已配置标记时回传空串（列表侧按 hasValue 沿用已存值）；
// 配置了协议时新密码必填且须满足 RFC 3414 的 8 字符下限。校验失败返回 null
function readPassword(value: string, hasValue: boolean, protocol: string, username: string): string | null {
  if (value !== "") {
    if (protocol && value.length < 8) {
      showToast(t("snmp_trap.password_too_short", { username }), "warning");
      return null;
    }
    return value;
  }
  if (!hasValue && protocol) {
    showToast(t("snmp_trap.password_required", { username }), "warning");
    return null;
  }
  return "";
}

function handleConfirm(): void {
  const trimmed = name.value.trim();
  if (version.value === "community") {
    if (!trimmed) {
      showToast(t("snmp_trap.community_required"), "warning");
      return;
    }
    if (props.existingCommunities.includes(trimmed)) {
      showToast(t("snmp_trap.duplicate_community", { community: trimmed }), "warning");
      return;
    }
    emit("confirm", {
      kind: "community",
      name: trimmed,
      username: displayName.value.trim(),
      auth_protocol: "",
      auth_password: "",
      priv_protocol: "",
      priv_password: ""
    });
    return;
  }
  if (!trimmed) {
    showToast(t("snmp_trap.username_required"), "warning");
    return;
  }
  if (props.existingUsernames.includes(trimmed)) {
    showToast(t("snmp_trap.duplicate_username", { username: trimmed }), "warning");
    return;
  }
  // USM 无 noAuth + priv 组合：加密必须与认证配套（与后端校验一致）
  if (privProtocol.value && !authProtocol.value) {
    showToast(t("snmp_trap.priv_requires_auth", { username: trimmed }), "warning");
    return;
  }
  const authPasswordValue = readPassword(authPassword.value, authHasValue, authProtocol.value, trimmed);
  if (authPasswordValue === null) {
    return;
  }
  const privPasswordValue = readPassword(privPassword.value, privHasValue, privProtocol.value, trimmed);
  if (privPasswordValue === null) {
    return;
  }
  emit("confirm", {
    kind: "user",
    name: trimmed,
    auth_protocol: authProtocol.value,
    auth_password: authPasswordValue,
    priv_protocol: privProtocol.value,
    priv_password: privPasswordValue
  });
}
</script>

<template>
  <ModalShell size="md" @close="emit('close')">
    <template #title>
      {{ t(isEdit ? "snmp_trap.edit_channel_title" : "snmp_trap.add_channel_title") }}
    </template>

    <form @submit.prevent="handleConfirm">
      <div class="form-row">
        <div class="form-group">
          <label for="snmp-trap-channel-version">{{ t("snmp_trap.version") }}</label>
          <select id="snmp-trap-channel-version" v-model="version" :disabled="isEdit">
            <option value="community">{{ t("snmp_trap.version_v1v2c") }}</option>
            <option value="user">{{ t("snmp_trap.version_v3") }}</option>
          </select>
        </div>
        <div class="form-group">
          <label for="snmp-trap-channel-name">
            {{ t(version === "community" ? "snmp_trap.communities" : "snmp_trap.username") }}<span class="required">*</span>
          </label>
          <input
            id="snmp-trap-channel-name"
            v-model="name"
            type="text"
            autocomplete="off"
            :disabled="isEdit && version === 'user'"
            :placeholder="t(version === 'community' ? 'snmp_trap.communities_placeholder' : 'snmp_trap.username')"
          >
        </div>
      </div>

      <!-- v1/v2c：用户名为备注名，随团体字一并保存，不参与接收鉴权 -->
      <div v-if="version === 'community'" class="form-row">
        <div class="form-group">
          <label for="snmp-trap-channel-display-name">{{ t("snmp_trap.username") }}</label>
          <input
            id="snmp-trap-channel-display-name"
            v-model="displayName"
            type="text"
            autocomplete="off"
            :placeholder="t('snmp_trap.username_remark')"
          >
        </div>
      </div>

      <template v-else>
        <div class="form-row">
          <div class="form-group">
            <label for="snmp-trap-channel-auth-protocol">{{ t("snmp_trap.auth_protocol") }}</label>
            <select id="snmp-trap-channel-auth-protocol" v-model="authProtocol">
              <option value="">{{ t("snmp_trap.no_auth") }}</option>
              <option v-for="protocol in AUTH_PROTOCOLS" :key="protocol" :value="protocol">{{ protocol.toUpperCase() }}</option>
            </select>
          </div>
          <div class="form-group">
            <label for="snmp-trap-channel-auth-password">{{ t("snmp_trap.auth_password") }}</label>
            <input
              id="snmp-trap-channel-auth-password"
              v-model="authPassword"
              type="password"
              autocomplete="new-password"
              :placeholder="t(authHasValue ? 'snmp_trap.password_configured' : 'snmp_trap.password_placeholder')"
            >
          </div>
        </div>
        <div class="form-row">
          <div class="form-group">
            <label for="snmp-trap-channel-priv-protocol">{{ t("snmp_trap.priv_protocol") }}</label>
            <select id="snmp-trap-channel-priv-protocol" v-model="privProtocol">
              <option value="">{{ t("snmp_trap.no_priv") }}</option>
              <option v-for="protocol in PRIV_PROTOCOLS" :key="protocol" :value="protocol">{{ protocol.toUpperCase() }}</option>
            </select>
          </div>
          <div class="form-group">
            <label for="snmp-trap-channel-priv-password">{{ t("snmp_trap.priv_password") }}</label>
            <input
              id="snmp-trap-channel-priv-password"
              v-model="privPassword"
              type="password"
              autocomplete="new-password"
              :placeholder="t(privHasValue ? 'snmp_trap.password_configured' : 'snmp_trap.password_placeholder')"
            >
          </div>
        </div>
      </template>
    </form>

    <template #footer>
      <button type="button" class="btn-secondary" @click="emit('close')">
        {{ t("common.cancel") }}
      </button>
      <button type="button" class="btn-primary" @click="handleConfirm">
        {{ t("common.confirm") }}
      </button>
    </template>
  </ModalShell>
</template>
