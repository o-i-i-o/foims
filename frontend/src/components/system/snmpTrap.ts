/**
 * SNMP Trap 接收通道共用契约：v1/v2c 团体名与 v3 USM 用户的行结构、
 * 协议取值集与密码掩码。卡片（列表/保存）与新增编辑弹窗共用同一份常量，
 * 避免两处各自维护协议清单导致载荷漂移。
 */

/** GET 配置中的 trap 段 USM 用户行（历史数据字段可能缺省） */
export interface TrapUserConfig {
  username?: string | null;
  auth_protocol?: string | null;
  auth_password?: string | null;
  priv_protocol?: string | null;
  priv_password?: string | null;
}

/** 页面草稿的 USM 用户行：hasValue 标记后端已配置密码（保存时回传 ***），输入框保持留空 */
export interface TrapUserRow {
  username: string;
  auth_protocol: string;
  auth_password: string;
  authHasValue: boolean;
  priv_protocol: string;
  priv_password: string;
  privHasValue: boolean;
}

/** PUT 提交的 trap USM 用户行 */
export interface TrapUserPayload {
  username: string;
  auth_protocol: string;
  auth_password: string;
  priv_protocol: string;
  priv_password: string;
}

/** 接收通道类型：v1/v2c 团体名 / v3 USM 用户 */
export type TrapChannelKind = "community" | "user";

/** 弹窗编辑草稿（community 仅 name/username 有值，username 为备注名） */
export interface TrapChannelDraft {
  name: string;
  /** v1/v2c 行的备注名（随团体字一并保存，不参与接收鉴权） */
  username?: string;
  auth_protocol: string;
  auth_password: string;
  authHasValue: boolean;
  priv_protocol: string;
  priv_password: string;
  privHasValue: boolean;
}

/** 弹窗确认回传（kind 由弹窗内版本下拉决定；community 仅 name/username 有值，密码留空表示沿用已存值） */
export interface TrapChannelResult {
  kind: TrapChannelKind;
  name: string;
  /** v1/v2c 行的备注名（随团体字一并保存，不参与接收鉴权） */
  username?: string;
  auth_protocol: string;
  auth_password: string;
  priv_protocol: string;
  priv_password: string;
}

/** 与后端一致的密码掩码：*** 表示沿用磁盘上已保存的密码 */
export const SNMP_TRAP_PASSWORD_MASK = "***";

/** 后端 trap.rs 接受的协议取值（认证 / 加密），与设备 SNMP 弹窗的取值集不同 */
export const AUTH_PROTOCOLS = ["md5", "sha", "sha224", "sha256", "sha384", "sha512"];
export const PRIV_PROTOCOLS = ["des", "3des", "aes128", "aes192", "aes256"];
