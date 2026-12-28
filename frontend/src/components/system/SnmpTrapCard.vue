<script setup lang="ts">
/**
 * SNMP Trap 接收配置卡片：启用开关 / 监听地址与端口 / 冷却窗口 / 接收通道表。
 * 新增按钮统一放表头末列，版本在弹窗内下拉选择，统一落库由"保存"承担。
 * PUT /api/system/config 会整体替换 snmp 段，基础参数原样带回避免丢配置。
 */
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery } from "@tanstack/vue-query";
import { getSystemConfig, updateSystemConfig } from "../../api/system";
import { isSectionReadonly } from "../../utils/roleCapabilities";
import { showErrorWithDetail, showToast } from "../../composables/useToast";
import { useDirtyDraft } from "../../composables/useDirtyDraft";
import SystemSectionCard from "./SystemSectionCard.vue";
import SnmpTrapChannelModal from "./SnmpTrapChannelModal.vue";
import {
  AUTH_PROTOCOLS,
  PRIV_PROTOCOLS,
  SNMP_TRAP_PASSWORD_MASK,
  type TrapChannelDraft,
  type TrapChannelKind,
  type TrapChannelResult,
  type TrapUserConfig,
  type TrapUserPayload,
  type TrapUserRow
} from "./snmpTrap";

/** trap 段配置（GET /api/system/config 的 snmp.trap 段，后端未生成 ts-rs 类型） */
interface TrapSection {
  enabled?: boolean;
  /** 监听地址主机部分（IPv4/主机名/方括号 IPv6），端口见 port */
  bind_addr?: string | null;
  port?: number | null;
  communities?: TrapCommunityConfig[] | null;
  users?: TrapUserConfig[] | null;
  cooldown_secs?: number | null;
  /** GET 注入的只读生效状态，不参与保存 */
  effective_bind?: string | null;
  reload_status?: string | null;
}

/** snmp 段配置（本卡片消费基础参数 + trap 段） */
interface SnmpConfigSection {
  timeout_secs?: number;
  retries?: number;
  lldp_timeout_secs?: number;
  mac_scan_timeout_secs?: number;
  trap?: TrapSection | null;
}

/** GET/PUT /api/system/config 局部载荷（本卡片仅带 snmp 段） */
interface SnmpConfigPayload {
  snmp?: SnmpConfigSection | null;
}

/** 接收通道表行：community 行用户名列承载仅前端显示的用户名，认证密码列承载团体名 */
interface ChannelRow {
  kind: TrapChannelKind;
  index: number;
  version: string;
  name: string;
  authProtocol: string;
  authPassword: string;
  privProtocol: string;
  privPassword: string;
}

/** v1/v2c 团体行：username 为备注名，随团体字一并保存 */
interface CommunityRow {
  /** 后端稳定行 ID；掩码团体字按它还原，新增行保存前为空 */
  id: string;
  community: string;
  username: string;
}

/** GET 配置中的 trap 段 community 条目（后端未生成 ts-rs 类型） */
interface TrapCommunityConfig {
  id?: string | null;
  community: string;
  username?: string | null;
}

const props = withDefaults(defineProps<{ active?: boolean }>(), { active: false });

const { t } = useI18n();

const readonly = isSectionReadonly("system");

const configQuery = useQuery({
  queryKey: ["system-config"],
  queryFn: async () => {
    const result = await getSystemConfig<SnmpConfigPayload>();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

// 最近一次加载的 SNMP 基础参数（超时/重试等与 trap 无关的字段），保存时原样带回
let snmpBase: Pick<SnmpConfigSection, "timeout_secs" | "retries" | "lldp_timeout_secs" | "mac_scan_timeout_secs"> = {};

const trapEnabled = ref(false);
const bindHost = ref("0.0.0.0");
const bindPort = ref("162");
const cooldown = ref("30");
const communityRows = ref<CommunityRow[]>([]);
const trapUsers = ref<TrapUserRow[]>([]);
const trapEffectiveBind = ref("");
const trapReloadStatus = ref("");

// 只读生效状态：后端监督任务写入，保存后经查询刷新展示
const trapReloadText = computed(() => {
  switch (trapReloadStatus.value) {
    case "ok":
      return t("snmp_trap.reload_ok");
    case "pending_retry":
      return t("snmp_trap.reload_pending_retry");
    default:
      return t("snmp_trap.reload_disabled");
  }
});

// 存量协议值大小写归一（后端解析大小写不敏感）；无法识别的取值回落为不启用
function normalizeProtocol(value: string | null | undefined, protocols: string[]): string {
  const v = (value || "").toLowerCase();
  return protocols.includes(v) ? v : "";
}

function buildRow(user: TrapUserConfig | null): TrapUserRow {
  return {
    username: user?.username || "",
    auth_protocol: normalizeProtocol(user?.auth_protocol, AUTH_PROTOCOLS),
    auth_password: "",
    authHasValue: user?.auth_password === SNMP_TRAP_PASSWORD_MASK,
    priv_protocol: normalizeProtocol(user?.priv_protocol, PRIV_PROTOCOLS),
    priv_password: "",
    privHasValue: user?.priv_password === SNMP_TRAP_PASSWORD_MASK
  };
}

const trapDraft = useDirtyDraft<SnmpConfigPayload>({
  data: configQuery.data,
  isSuccess: configQuery.isSuccess,
  // 通道新增、编辑、删除直接修改本地行，同样属于必须防止刷新覆盖的用户编辑
  inputs: [trapEnabled, bindHost, bindPort, cooldown, communityRows, trapUsers],
  hydrate: (data) => {
    const snmp = data.snmp;
    if (!snmp) return false;
    snmpBase = {
      timeout_secs: snmp.timeout_secs ?? 5,
      retries: snmp.retries ?? 3,
      lldp_timeout_secs: snmp.lldp_timeout_secs ?? 30,
      mac_scan_timeout_secs: snmp.mac_scan_timeout_secs ?? 10
    };
    const trap = snmp.trap || {};
    trapEnabled.value = Boolean(trap.enabled);
    bindHost.value = trap.bind_addr || "0.0.0.0";
    bindPort.value = String(trap.port ?? 162);
    cooldown.value = String(trap.cooldown_secs ?? 30);
    trapEffectiveBind.value = trap.effective_bind || "";
    trapReloadStatus.value = trap.reload_status || "";
    communityRows.value = (trap.communities || []).map((row) => ({
      id: row.id ?? "",
      community: row.community,
      username: row.username ?? ""
    }));
    trapUsers.value = (trap.users || []).map((user) => buildRow(user));
    return true;
  }
});

// 合并展示：先列 v1/v2c 团体名（团体名显示在认证密码列，用户名列仅前端值），
// 再列 v3 用户
const channelRows = computed<ChannelRow[]>(() => [
  ...communityRows.value.map((row, index) => ({
    kind: "community" as const,
    index,
    version: t("snmp_trap.version_v1v2c"),
    name: row.username,
    authProtocol: "",
    authPassword: row.community,
    privProtocol: "",
    privPassword: ""
  })),
  ...trapUsers.value.map((user, index) => ({
    kind: "user" as const,
    index,
    version: t("snmp_trap.version_v3"),
    name: user.username,
    authProtocol: user.auth_protocol ? user.auth_protocol.toUpperCase() : "",
    authPassword: user.authHasValue ? SNMP_TRAP_PASSWORD_MASK : "",
    privProtocol: user.priv_protocol ? user.priv_protocol.toUpperCase() : "",
    privPassword: user.privHasValue ? SNMP_TRAP_PASSWORD_MASK : ""
  }))
]);

// 新增/编辑弹窗：index = -1 表示新增（版本在弹窗内下拉选择，kind 先置空），
// >=0 表示编辑对应通道（kind 锁定为行类型）
const channelModal = ref<{ kind: TrapChannelKind | null; index: number } | null>(null);

function openAddChannel(): void {
  channelModal.value = { kind: null, index: -1 };
}

function openEditChannel(row: ChannelRow): void {
  channelModal.value = { kind: row.kind, index: row.index };
}

const channelDraft = computed<TrapChannelDraft | null>(() => {
  const state = channelModal.value;
  if (!state || state.index < 0) {
    return null;
  }
  if (state.kind === "community") {
    const row = communityRows.value[state.index];
    return {
      name: row?.community ?? "",
      username: row?.username ?? "",
      auth_protocol: "",
      auth_password: "",
      authHasValue: false,
      priv_protocol: "",
      priv_password: "",
      privHasValue: false
    };
  }
  const user = trapUsers.value[state.index];
  if (!user) {
    return null;
  }
  return {
    name: user.username,
    auth_protocol: user.auth_protocol,
    auth_password: "",
    authHasValue: user.authHasValue,
    priv_protocol: user.priv_protocol,
    priv_password: "",
    privHasValue: user.privHasValue
  };
});

/** 弹窗查重名单：编辑时排除当前行自身 */
const existingUsernames = computed<string[]>(() => {
  const state = channelModal.value;
  return trapUsers.value
    .filter((_, index) => !(state?.kind === "user" && index === state.index))
    .map((user) => user.username.trim())
    .filter(Boolean);
});

const existingCommunities = computed<string[]>(() => {
  const state = channelModal.value;
  return communityRows.value
    .filter((_, index) => !(state?.kind === "community" && index === state.index))
    .map((row) => row.community.trim())
    .filter((community) => community !== "" && community !== SNMP_TRAP_PASSWORD_MASK);
});

function handleChannelConfirm(result: TrapChannelResult): void {
  const state = channelModal.value;
  if (!state) {
    return;
  }
  channelModal.value = null;
  if (result.kind === "community") {
    const row: CommunityRow = {
      id: state.index >= 0 ? (communityRows.value[state.index]?.id ?? "") : "",
      community: result.name,
      username: result.username ?? ""
    };
    if (state.index < 0) {
      communityRows.value.push(row);
    } else {
      communityRows.value[state.index] = row;
    }
    return;
  }
  const existing = state.index >= 0 ? trapUsers.value[state.index] : null;
  const row: TrapUserRow = {
    username: result.name,
    auth_protocol: result.auth_protocol,
    auth_password: result.auth_password,
    authHasValue: (existing?.authHasValue ?? false) || result.auth_password !== "",
    priv_protocol: result.priv_protocol,
    priv_password: result.priv_password,
    privHasValue: (existing?.privHasValue ?? false) || result.priv_password !== ""
  };
  if (state.index < 0) {
    trapUsers.value.push(row);
  } else {
    trapUsers.value[state.index] = row;
  }
}

function removeChannel(row: ChannelRow): void {
  if (row.kind === "community") {
    communityRows.value.splice(row.index, 1);
  } else {
    trapUsers.value.splice(row.index, 1);
  }
}

// 读取单个密码框的提交值：留空且有已配置标记时回传掩码由后端沿用磁盘值；
// 配置了协议时密码必填，且新输入须满足 RFC 3414 的 8 字符下限。校验失败返回 null
function readPassword(
  row: TrapUserRow,
  field: "auth_password" | "priv_password",
  hasField: "authHasValue" | "privHasValue",
  protocol: string
): string | null {
  const value = row[field];
  if (value !== "") {
    if (protocol && value.length < 8) {
      showToast(t("snmp_trap.password_too_short", { username: row.username }), "warning");
      return null;
    }
    return value;
  }
  if (row[hasField]) {
    return SNMP_TRAP_PASSWORD_MASK;
  }
  if (protocol) {
    showToast(t("snmp_trap.password_required", { username: row.username }), "warning");
    return null;
  }
  return "";
}

// 收集并校验用户表；校验失败提示后返回 null
function collectUsers(): TrapUserPayload[] | null {
  const users: TrapUserPayload[] = [];
  const seenUsernames = new Set<string>();
  for (const row of trapUsers.value) {
    const username = row.username.trim();
    // USM 无 noAuth + priv 组合：加密必须与认证配套（与后端校验一致）
    if (!username) {
      showToast(t("snmp_trap.username_required"), "warning");
      return null;
    }
    if (seenUsernames.has(username)) {
      showToast(t("snmp_trap.duplicate_username", { username }), "warning");
      return null;
    }
    seenUsernames.add(username);
    if (row.priv_protocol && !row.auth_protocol) {
      showToast(t("snmp_trap.priv_requires_auth", { username }), "warning");
      return null;
    }
    const authPassword = readPassword(row, "auth_password", "authHasValue", row.auth_protocol);
    if (authPassword === null) {
      return null;
    }
    const privPassword = readPassword(row, "priv_password", "privHasValue", row.priv_protocol);
    if (privPassword === null) {
      return null;
    }
    users.push({
      username,
      auth_protocol: row.auth_protocol,
      auth_password: authPassword,
      priv_protocol: row.priv_protocol,
      priv_password: privPassword
    });
  }
  return users;
}

const saving = ref(false);

async function saveSnmpTrapConfig(): Promise<void> {
  if (saving.value || !trapDraft.canSave.value) {
    return;
  }
  const savedRevision = trapDraft.revision.value;
  const host = bindHost.value.trim();
  const port = Number.parseInt(bindPort.value, 10);
  // 地址与端口分开校验、分别提示（先地址后端口，命中即提示并终止）
  if (!/^(?:\[[0-9a-fA-F:]+\]|[0-9A-Za-z.-]+)$/.test(host)) {
    showToast(t("snmp_trap.invalid_bind_addr", { host }), "warning");
    return;
  }
  // 端口仅标准 162（cap_net_bind_service 授权绑定）或非特权 1025-65534
  // （与后端 Config::load / 保存校验同口径）
  if (!Number.isInteger(port) || (port !== 162 && (port < 1025 || port > 65534))) {
    // v-model 对 type=number 输入自动 looseToNumber：合法输入为 number、
    // 非法残留可能是 string，统一 String() 后再 trim 防止对 number 调字符串方法
    showToast(t("snmp_trap.invalid_port", { port: String(bindPort.value).trim() }), "warning");
    return;
  }

  const cooldownSecs = Math.min(Math.max(Number.parseInt(cooldown.value, 10) || 0, 0), 86400);
  const users = collectUsers();
  if (users === null) {
    return;
  }

  saving.value = true;
  try {
    const payload: { snmp: SnmpConfigSection } = {
      snmp: {
        ...snmpBase,
        trap: {
          enabled: trapEnabled.value,
          bind_addr: host,
          port,
          communities: communityRows.value
            .map((row) => ({
              id: row.id,
              community: row.community.trim(),
              username: row.username.trim()
            }))
            .filter((row) => row.community !== ""),
          users,
          cooldown_secs: cooldownSecs
        }
      }
    };
    const result = await updateSystemConfig(payload);
    if (result.success) {
      // 重新加载以刷新密码占位符（后端对新密码返回 ***）；仅当期间没有新编辑时水合
      const refreshed = await configQuery.refetch();
      if (refreshed.isSuccess) trapDraft.markSaved(savedRevision);
      showToast(t("snmp_trap.save_success"), "success");
    } else {
      showErrorWithDetail(t("snmp_trap.save_failed"), result.message);
    }
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <SystemSectionCard icon="snmp" :title="t('snmp_trap.title')">
    <template #actions>
      <div v-if="!readonly" class="card-header-actions">
        <label class="form-switch" for="snmp-trap-enabled">
          <span>{{ t("snmp_trap.enabled") }}</span>
          <input id="snmp-trap-enabled" v-model="trapEnabled" type="checkbox" :disabled="!trapDraft.canSave.value" :aria-label="t('snmp_trap.enabled')">
        </label>
        <button type="button" class="btn btn-primary btn-sm" :disabled="saving || !trapDraft.canSave.value" @click="saveSnmpTrapConfig">
          {{ t("common.save") }}
        </button>
      </div>
    </template>

    <div class="section-title-row">
      <h3>{{ t("snmp_trap.section_service") }}</h3>
      <div class="form-hint">
        {{ t("snmp_trap.effective_bind") }}: {{ trapEffectiveBind || "-" }} · {{ trapReloadText }}
      </div>
    </div>
    <div class="form-row">
      <div class="form-group">
        <label for="snmp-trap-bind-addr">{{ t("snmp_trap.bind_addr") }}</label>
        <input id="snmp-trap-bind-addr" v-model="bindHost" type="text" :disabled="readonly || !trapDraft.canSave.value" placeholder="0.0.0.0" autocomplete="off">
      </div>
      <div class="form-group">
        <label for="snmp-trap-bind-port">{{ t("snmp_trap.bind_port") }}</label>
        <input id="snmp-trap-bind-port" v-model="bindPort" type="number" min="162" max="65534" :disabled="readonly || !trapDraft.canSave.value" placeholder="162">
      </div>
      <div class="form-group">
        <label for="snmp-trap-cooldown">{{ t("snmp_trap.cooldown_secs") }}</label>
        <input id="snmp-trap-cooldown" v-model="cooldown" type="number" min="0" max="86400" :disabled="readonly || !trapDraft.canSave.value" placeholder="30">
      </div>
    </div>

    <!-- 接收通道表：v1/v2c 团体名与 v3 USM 用户合并展示，新增入口放表头末列，编辑走弹窗 -->
    <div class="section-title-row">
      <h3>{{ t("snmp_trap.channels") }}</h3>
    </div>
    <div class="table-container snmp-trap-channels-container">
      <table class="data-table">
        <thead>
          <tr>
            <th>{{ t("snmp_trap.version") }}</th>
            <th>{{ t("snmp_trap.username") }}</th>
            <th>{{ t("snmp_trap.auth_protocol") }}</th>
            <th>{{ t("snmp_trap.auth_password") }}</th>
            <th>{{ t("snmp_trap.priv_protocol") }}</th>
            <th>{{ t("snmp_trap.priv_password") }}</th>
            <th v-if="!readonly" class="th-inline-action">
              <button type="button" class="btn btn-secondary btn-sm" :disabled="!trapDraft.canSave.value" @click="openAddChannel">
                {{ t("snmp_trap.add_channel") }}
              </button>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="channelRows.length === 0" class="empty-row">
            <td class="text-center" :colspan="readonly ? 6 : 7">{{ t("snmp_trap.no_channels") }}</td>
          </tr>
          <tr v-for="row in channelRows" v-else :key="`${row.kind}-${row.index}`">
            <td>{{ row.version }}</td>
            <td>{{ row.name }}</td>
            <td>{{ row.authProtocol }}</td>
            <td>{{ row.authPassword }}</td>
            <td>{{ row.privProtocol }}</td>
            <td>{{ row.privPassword }}</td>
            <td v-if="!readonly" class="channel-actions-cell">
              <button type="button" class="btn btn-secondary btn-sm" :disabled="!trapDraft.canSave.value" @click="openEditChannel(row)">
                {{ t("common.edit") }}
              </button>
              <button type="button" class="btn btn-danger btn-sm" :disabled="!trapDraft.canSave.value" @click="removeChannel(row)">
                {{ t("common.delete") }}
              </button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

  </SystemSectionCard>

  <!-- 弹窗置于卡片外：避免继承 .config-card 内 form-row 的四列网格 -->
  <SnmpTrapChannelModal
    v-if="channelModal"
    :kind="channelModal.kind"
    :draft="channelDraft"
    :existing-usernames="existingUsernames"
    :existing-communities="existingCommunities"
    @confirm="handleChannelConfirm"
    @close="channelModal = null"
  />
</template>
