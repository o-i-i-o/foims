/**
 * API 客户端：处理所有 API 请求。
 * 使用 HttpOnly Cookie 进行认证（credentials: include），防止 XSS 窃取 token。
 *
 * 请求契约：
 * - 永不 reject：所有失败归一为 { success: false, message, errorType, ... }；
 * - 服务端响应形如 { success, message: "<i18n key>", message_params?, data }，
 *   message 在此处就地翻译（message_key 保留原始键供调用方分支）；
 * - 401 先刷新令牌重试（公共认证端点除外），429 按 Retry-After 退避重试；
 * - 文件下载响应归一为 { success, data: Blob, isBlob: true, filename }。
 *
 * 设计要点：不做并发 GET 去重与 data-mutation 事件广播——查询去重与缓存
 * 失效统一由 TanStack Query 承担；不设 refreshThreshold 主动刷新阈值，
 * 会话续期完全由服务端驱动的 401 重试承担（queryFn 统一走 401 恢复路径）。
 */
import { i18n } from "../i18n/index";
import { clearSession, saveLoginNotice } from "../utils/session";
import type { ApiResult, MessageParams } from "../types/api";

function t(key: string, params: Record<string, string> = {}): string {
  return i18n.global.t(key, params);
}

/** 服务端原始信封中被就地翻译的字段（翻译后 message_params 移除、message_key 保留原键） */
type ServerEnvelope = {
  message?: unknown;
  message_params?: unknown;
  message_key?: unknown;
} & Record<string, unknown>;

/**
 * 集中翻译服务端返回的 i18n 消息：就地翻译 message 并删除 message_params，
 * 保留原始键到 message_key（调用方按键名分支，如验证码联动）。
 */
function translateServerMessage<T>(data: T): T {
  if (data && typeof data === "object" && typeof (data as ServerEnvelope).message === "string") {
    const envelope = data as unknown as ServerEnvelope;
    envelope.message_key = envelope.message as string;
    envelope.message = t(envelope.message as string, (envelope.message_params as MessageParams) || {});
    delete envelope.message_params;
  }
  return data;
}

let isRedirecting = false;
let refreshPromise: Promise<RefreshStatus> | null = null;

/** 刷新结果三态：会话续期成功 / 凭证确已失效 / 网络或服务端临时故障 */
export type RefreshStatus = "ok" | "unauthorized" | "error";

const REFRESH_LOCK_NAME = "foims:auth-refresh";
const REFRESH_RESULT_KEY = "foims:auth-refresh-result";
const SESSION_RESTORED_KEY = "foims:session-restored-at";
interface StoredRefreshResult {
  id: number;
  status: RefreshStatus;
}

function isRefreshStatus(value: unknown): value is RefreshStatus {
  return value === "ok" || value === "unauthorized" || value === "error";
}

/** 读取跨标签刷新结果；id 用来区分本次调用前已见的旧结果。 */
function readRefreshResult(): StoredRefreshResult | null {
  try {
    const raw = localStorage.getItem(REFRESH_RESULT_KEY);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) return null;
    const record = parsed as Record<string, unknown>;
    if (typeof record.id !== "number" || !isRefreshStatus(record.status)) return null;
    return { id: record.id, status: record.status };
  } catch {
    return null;
  }
}

function storeRefreshResult(id: number, status: RefreshStatus): void {
  try {
    const value: StoredRefreshResult = { id, status };
    localStorage.setItem(REFRESH_RESULT_KEY, JSON.stringify(value));
  } catch {
    // 存储被禁用时仍有 Web Lock 内的本标签结果；退化为各标签自行刷新。
  }
}

function dispatchSessionRestored(): void {
  window.dispatchEvent(new CustomEvent("foims:session-restored"));
}

function announceSessionRestored(): void {
  dispatchSessionRestored();
  try {
    // storage 事件只通知其他标签；随机后缀保证连续成功也会产生新值。
    localStorage.setItem(SESSION_RESTORED_KEY, `${Date.now()}:${Math.random()}`);
  } catch {
    // 无 storage 时仅当前标签重建，不影响刷新本身。
  }
}

window.addEventListener("storage", (event) => {
  if (event.key === SESSION_RESTORED_KEY && event.newValue) {
    dispatchSessionRestored();
  }
});

/** 无会话也允许直接调用的公共端点（登录页/初始化向导） */
function isPublicAuthEndpoint(url: unknown): boolean {
  if (typeof url !== "string") {
    return false;
  }
  const normalizedUrl = url.split("?")[0] ?? "";
  return (
    normalizedUrl === "/api/auth/login" ||
    normalizedUrl === "/api/auth/login/email" ||
    normalizedUrl === "/api/auth/login/ldap" ||
    normalizedUrl === "/api/auth/login/send-code" ||
    normalizedUrl === "/api/auth/login/two-factor" ||
    normalizedUrl === "/api/auth/login/send-2fa-code" ||
    normalizedUrl === "/api/auth/forgot-password" ||
    normalizedUrl === "/api/auth/reset-password" ||
    normalizedUrl === "/api/auth/refresh" ||
    normalizedUrl === "/api/auth/logout" ||
    normalizedUrl === "/api/auth/methods" ||
    normalizedUrl === "/api/auth/init-status" ||
    normalizedUrl === "/api/auth/captcha" ||
    normalizedUrl === "/api/certificate/ca/info" ||
    normalizedUrl.startsWith("/api/init/")
  );
}

async function performRefresh(): Promise<RefreshStatus> {
  try {
    const response = await fetch("/api/auth/refresh", {
      method: "POST",
      credentials: "include",
      headers: { "Content-Type": "application/json" }
    });
    if (response.status === 401 || response.status === 403) {
      return "unauthorized";
    }
    if (!response.ok) {
      return "error";
    }
    const result: unknown = await response.json();
    return (result as { success?: unknown }).success === true ? "ok" : "unauthorized";
  } catch (error) {
    console.error("令牌刷新失败:", error);
    return "error";
  }
}

/** 持锁者实际刷新；排队标签若发现调用后产生的新结果，直接复用。 */
async function refreshAsLeader(seenResultId: number): Promise<RefreshStatus> {
  const latest = readRefreshResult();
  if (latest && latest.id > seenResultId) {
    return latest.status;
  }
  const status = await performRefresh();
  const nextId = (latest?.id ?? seenResultId) + 1;
  storeRefreshResult(nextId, status);
  if (status === "ok") {
    // SSE 不走 fetch 拦截器；本标签立即重建，其他标签经 storage 事件重建。
    announceSessionRestored();
  }
  return status;
}

/** 刷新会话并区分失效与临时故障（仅 unauthorized 表示凭证确实失效） */
export function refreshSession(): Promise<RefreshStatus> {
  if (refreshPromise) {
    return refreshPromise;
  }
  const seenResultId = readRefreshResult()?.id ?? 0;

  refreshPromise = (async () => {
    // Web Locks 在支持的同源标签间互斥；不支持/被权限策略禁用时退回
    // 现有单标签 Promise，不引入 BroadcastChannel 的领导者选举与消息协议。
    if (typeof navigator.locks?.request === "function") {
      try {
        return await navigator.locks.request(REFRESH_LOCK_NAME, () => refreshAsLeader(seenResultId));
      } catch (error) {
        console.warn("跨标签刷新锁不可用，改为本标签刷新:", error);
      }
    }
    return refreshAsLeader(seenResultId);
  })().finally(() => {
    refreshPromise = null;
  });

  return refreshPromise;
}

export async function refreshToken(): Promise<boolean> {
  return (await refreshSession()) === "ok";
}

/** 跳转登录页；需展示的提示写入 sessionStorage，跨整页跳转后由登录页读取 */
export function redirectToLogin(message?: string): void {
  clearSession();
  if (message) {
    saveLoginNotice(message);
  }
  window.location.href = "/index.html";
}

/** client 层请求选项：在 RequestInit 基础上将 headers 收窄为普通记录 */
interface RequestOptions extends Omit<RequestInit, "headers"> {
  headers?: Record<string, string>;
}

/** 401 处理：公共认证端点返回真实错误；其余刷新令牌重试，仅凭证失效跳登录页 */
async function handleUnauthorized<T>(
  url: string,
  response: Response,
  options: RequestOptions,
  retryCount: number
): Promise<ApiResult<T>> {
  if (isPublicAuthEndpoint(url)) {
    return parseErrorResponse<T>(response, t("api.auth_failed"), "unauthorized");
  }

  const status = await refreshSession();
  if (status === "ok" && retryCount < 3) {
    return request<T>(url, options, retryCount + 1);
  }

  if (status === "error") {
    // 网络或服务端临时故障：保留会话与当前页面，不把用户踢回登录页
    return {
      success: false,
      message: t("api.network_error"),
      errorType: "network_error",
      data: null
    };
  }

  // 凭证确实失效：立即跳转，原因写入 sessionStorage 由登录页展示，
  // 避免旧页面定时器未触发就被整页卸载导致静默退出。
  if (!isRedirecting) {
    isRedirecting = true;
    redirectToLogin(t("api.token_expired"));
  }
  return { success: false, message: t("api.token_expired"), errorType: "token_expired", data: null };
}

/** 解析非 2xx 响应体：JSON 时提取服务端消息，非 JSON 时保留原文片段 */
async function parseErrorResponse<T>(
  response: Response,
  fallbackMessage: string,
  fallbackType: string
): Promise<ApiResult<T>> {
  const errorText = await response.text();
  try {
    const errorData = translateServerMessage(JSON.parse(errorText) as ServerEnvelope);
    return {
      success: false,
      message: typeof errorData.message === "string" ? errorData.message : fallbackMessage,
      errorType: typeof errorData.error_type === "string" ? errorData.error_type : fallbackType,
      errorDetails: (errorData.error_details as Record<string, unknown>) || {},
      suggestedAction: typeof errorData.suggested_action === "string" ? errorData.suggested_action : "",
      data: null
    };
  } catch {
    const detail = errorText ? ` (${errorText.slice(0, 120)})` : "";
    return {
      success: false,
      message: `${fallbackMessage}: ${response.status}${detail}`,
      errorType: fallbackType === "unauthorized" ? fallbackType : "api_error",
      data: null
    };
  }
}

/** 从 Content-Disposition 提取下载文件名 */
function extractFilename(disposition: string | null): string {
  if (!disposition || disposition.indexOf("attachment") === -1) {
    return "download";
  }
  const matches = /filename[^;=\n]*=((['"]).*?\2|[^;\n]*)/.exec(disposition);
  return matches?.[1] ? matches[1].replace(/['"]/g, "") : "download";
}

const DOWNLOAD_CONTENT_TYPES = [
  "application/octet-stream",
  "application/vnd.openxmlformats",
  "application/x-pem-file",
  "application/zip",
  "application/x-rpm",
  "application/vnd.debian.binary-package",
  "application/sql"
];

async function makeRequest<T>(
  url: string,
  options: RequestOptions,
  retryCount: number
): Promise<ApiResult<T>> {
  try {
    const response = await fetch(url, options);

    if (!response.ok) {
      if (response.status === 401) {
        return handleUnauthorized<T>(url, response, options, retryCount);
      }
      if (response.status === 429 && retryCount < 3) {
        // Retry-After 为秒数或 HTTP-date：解析失败回退默认 2 秒
        const retryAfterSeconds = Number.parseInt(response.headers.get("Retry-After") ?? "", 10);
        const delaySeconds = Number.isNaN(retryAfterSeconds) ? 2 : retryAfterSeconds;
        await new Promise((resolve) => setTimeout(resolve, delaySeconds * 1000));
        return makeRequest<T>(url, options, retryCount + 1);
      }
      return parseErrorResponse<T>(response, t("api.request_failed"), "api_error");
    }

    const contentType = response.headers.get("Content-Type") || "";
    const disposition = response.headers.get("Content-Disposition") || "";

    // 附件响应优先按下载归一：配置备份等端点以 application/json +
    // attachment 下发，若先走 JSON 解析会丢掉文件名并让调用方拿到普通载荷
    if (
      disposition.includes("attachment") ||
      DOWNLOAD_CONTENT_TYPES.some((type) => contentType.includes(type))
    ) {
      // 下载载荷为 Blob：以 isBlob 标记区分于常规 JSON 载荷（边界归一，调用方按 isBlob 分支）
      return {
        success: true,
        data: await response.blob(),
        isBlob: true,
        filename: extractFilename(disposition)
      } as unknown as ApiResult<T>;
    }

    if (contentType.includes("application/json")) {
      return translateServerMessage((await response.json()) as ApiResult<T>);
    }

    // 非 JSON 非 download：先取出原文再按 JSON 解析（body 只读一次），失败按错误处理并保留原文
    const rawText = await response.text();
    try {
      return translateServerMessage(JSON.parse(rawText) as ApiResult<T>);
    } catch {
      return { success: false, message: t("api.parse_failed"), data: rawText as unknown as T };
    }
  } catch (error) {
    console.error("API请求错误:", error);

    // 抛出值不一定是 Error 实例，统一做防御
    const rawMessage = error instanceof Error ? error.message : String(error);
    const errorName = error instanceof Error ? error.name : "";

    let errorType = "network_error";
    let errorMessage = t("api.network_error");

    if (errorName === "AbortError") {
      errorMessage = t("api.cancelled");
      errorType = "request_cancelled";
    } else if (rawMessage.includes("timeout")) {
      errorMessage = t("api.timeout");
      errorType = "timeout";
    } else if (rawMessage.includes("Network")) {
      errorMessage = t("api.network_failed");
    }

    return {
      success: false,
      message: errorMessage,
      errorType,
      errorDetails: { originalError: rawMessage },
      data: null
    };
  }
}

/**
 * 请求入口（内部）：组装默认头后交 makeRequest。会话续期交给 401 恢复路径：
 * 主动刷新阈值依赖全局计时状态，TanStack Query 场景下由服务端 401
 * 驱动重试更可靠。对外只暴露 apiGet/apiPost/apiPut/apiPatch/apiDelete，
 * 避免调用方自行拼 method/body 绕过封装。
 */
async function request<T = unknown>(
  url: string,
  options: RequestOptions = {},
  retryCount = 0
): Promise<ApiResult<T>> {
  const mergedOptions: RequestOptions = {
    ...options,
    headers: {
      "Content-Type": "application/json",
      ...options.headers
    },
    credentials: "include"
  };

  if (options.body instanceof FormData && mergedOptions.headers) {
    delete mergedOptions.headers["Content-Type"];
  }

  return makeRequest<T>(url, mergedOptions, retryCount);
}

export const apiGet = <T = unknown>(url: string, options: RequestOptions = {}): Promise<ApiResult<T>> =>
  request<T>(url, options);

export function apiPost<T = unknown, B = unknown>(
  url: string,
  data?: B,
  options: RequestOptions = {}
): Promise<ApiResult<T>> {
  const body = data instanceof FormData ? data : JSON.stringify(data);
  return request<T>(url, { method: "POST", body, ...options });
}

export function apiPut<T = unknown, B = unknown>(
  url: string,
  data?: B,
  options: RequestOptions = {}
): Promise<ApiResult<T>> {
  return request<T>(url, { method: "PUT", body: JSON.stringify(data), ...options });
}

export function apiPatch<T = unknown, B = unknown>(
  url: string,
  data?: B,
  options: RequestOptions = {}
): Promise<ApiResult<T>> {
  return request<T>(url, { method: "PATCH", body: JSON.stringify(data), ...options });
}

export function apiDelete<T = unknown, B = unknown>(
  url: string,
  data?: B,
  options: RequestOptions = {}
): Promise<ApiResult<T>> {
  const deleteOptions: RequestOptions = { method: "DELETE", ...options };
  if (data) {
    deleteOptions.body = JSON.stringify(data);
  }
  return request<T>(url, deleteOptions);
}
