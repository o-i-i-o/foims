import { i18n } from "../i18n/index";

// 日期格式化跟随界面语言（否则浏览器默认区域可能与界面语言不一致）
function locale(): string {
  return i18n.global.locale.value === "zh" ? "zh-CN" : "en-US";
}

export function formatDateTime(dateStr: string | null | undefined): string {
  if (!dateStr) {
    return "-";
  }
  return new Date(dateStr).toLocaleString(locale());
}

/** 仅日期（跟随界面语言），供"最早记录时间"、证书有效期等日期级展示使用 */
export function formatDate(dateStr: string | null | undefined): string {
  if (!dateStr) {
    return "-";
  }
  return new Date(dateStr).toLocaleDateString(locale());
}

/** 系统运行时长（秒 → X天X小时X分钟X秒，各时间单位文案走 i18n 动态键） */
export function formatUptime(totalSeconds: number): string {
  let seconds = totalSeconds;
  const days = Math.floor(seconds / (24 * 60 * 60));
  seconds %= 24 * 60 * 60;
  const hours = Math.floor(seconds / (60 * 60));
  seconds %= 60 * 60;
  const minutes = Math.floor(seconds / 60);
  seconds %= 60;

  let result = "";
  if (days > 0) {
    result += i18n.global.t("system.uptime_days", { count: days });
  }
  if (hours > 0) {
    result += i18n.global.t("system.uptime_hours", { count: hours });
  }
  if (minutes > 0) {
    result += i18n.global.t("system.uptime_minutes", { count: minutes });
  }
  result += i18n.global.t("system.uptime_seconds", { count: seconds });
  return result;
}

/** MAC/IP 认领冲突原因 → 本地化文案；未知原因保留原始技术值便于排查。 */
const MAC_CLAIM_REASON_KEYS: Record<string, string> = {
  duplicate_mac: "device.mac_conflict_duplicate",
  registered_elsewhere: "device.mac_conflict_registered",
  multiple_macs: "device.mac_conflict_multiple",
  unregistered_mac: "device.mac_conflict_unregistered"
};

export function macClaimReasonLabel(reason: unknown): string {
  if (typeof reason !== "string" || reason === "") {
    return "";
  }
  const key = MAC_CLAIM_REASON_KEYS[reason];
  return key ? i18n.global.t(key) : reason;
}

/** 下划线命名转空格首字母大写（翻译键缺失时的展示回退） */
function titleCase(value: string): string {
  return value
    .split("_")
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join(" ");
}

function translateEnumText(type: unknown, prefix: string): string {
  if (typeof type !== "string") {
    // 非字符串输入原样回显（模板插值按原文渲染）
    return type as string;
  }
  const key = `${prefix}.${type.toLowerCase()}`;
  return i18n.global.te(key) ? i18n.global.t(key) : titleCase(type);
}

/** 操作类型文本：语言包有对应键则翻译，否则 Title Case 回退 */
export function getOperationTypeText(type: unknown): string {
  return translateEnumText(type, "logs.operation_types");
}

/** 资源类型文本：同上 */
export function getResourceTypeText(type: unknown): string {
  return translateEnumText(type, "logs.resource_types");
}

/**
 * 登录日志 error_message 与通知 title：后端存 i18n key（server.* 前缀）。
 */
export function translateServerKey(value: unknown): string {
  if (typeof value !== "string" || !value.startsWith("server.")) {
    return "";
  }
  return i18n.global.t(value);
}

/**
 * 通知 content：JSON 字符串 {"key":"...","params":{...}}，按参数翻译。
 */
export function translateNotificationContent(content: unknown): string {
  if (typeof content !== "string" || !content) {
    return "";
  }
  try {
    const parsed: unknown = JSON.parse(content);
    if (parsed === null || typeof parsed !== "object") {
      return "";
    }
    const record = parsed as { key?: unknown; params?: Record<string, string> | null };
    if (typeof record.key !== "string" || !record.key) {
      return "";
    }
    return i18n.global.t(record.key, record.params || {});
  } catch {
    return "";
  }
}

/** IP 状态文本：语言包映射，未知值原样回显 */
export function getStatusText(status: string | null | undefined): string {
  const statusMap: Record<string, string> = {
    active: i18n.global.t("status.active"),
    inactive: i18n.global.t("status.inactive")
  };
  const mapped = typeof status === "string" ? statusMap[status] : undefined;
  return mapped || status || i18n.global.t("status.unknown");
}

/** 机房类型文本：语言包映射，未知值原样回显 */
export function getRoomTypeName(type: string | null | undefined): string {
  const typeNames: Record<string, string> = {
    OFFICE: i18n.global.t("room.type_office"),
    LOBBY: i18n.global.t("room.type_lobby"),
    RECEPTION: i18n.global.t("room.type_reception"),
    DATA_CENTER: i18n.global.t("room.type_datacenter"),
    TELECOM_CLOSET: i18n.global.t("room.type_telecom_closet"),
    OTHER: i18n.global.t("room.type_other")
  };
  const mapped = typeof type === "string" ? typeNames[type] : undefined;
  return mapped || type || "-";
}

/** 功率展示：指定单位输出（kW 保留至多 3 位小数）；空值显示 "-"（房间/机柜列表用） */
export function formatPowerValue(watts: number | null | undefined, unit: string): string {
  if (watts == null) {
    return "-";
  }
  if (unit === "kW") {
    return `${parseFloat((watts / 1000).toFixed(3))} kW`;
  }
  return `${watts} W`;
}

/** 相对时间：一分钟内刚刚，一小时内 N 分钟前，一天内 N 小时前，其余按日期展示 */
export function formatTime(timestamp: string | number | null | undefined): string {
  if (!timestamp) {
    return "-";
  }
  const date = new Date(timestamp);
  const diff = new Date().getTime() - date.getTime();

  if (diff < 60000) {
    return i18n.global.t("time.just_now");
  }
  if (diff < 3600000) {
    return i18n.global.t("time.minutes_ago", { count: Math.floor(diff / 60000) });
  }
  if (diff < 86400000) {
    return i18n.global.t("time.hours_ago", { count: Math.floor(diff / 3600000) });
  }
  return date.toLocaleDateString(locale());
}

/** 网络速率：bps → bps/Kbps/Mbps/Gbps（缺测显示 "-"） */
export function formatBps(bps: number | string | null | undefined): string {
  const value = Number(bps);
  if (bps == null || !Number.isFinite(value)) {
    return "-";
  }
  if (value >= 1e9) {
    return `${(value / 1e9).toFixed(2)} Gbps`;
  }
  if (value >= 1e6) {
    return `${(value / 1e6).toFixed(2)} Mbps`;
  }
  if (value >= 1e3) {
    return `${(value / 1e3).toFixed(1)} Kbps`;
  }
  return `${Math.round(value)} bps`;
}
