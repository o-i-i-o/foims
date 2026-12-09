/**
 * 全局通知（showToast）：全站唯一通知入口，模块级响应式队列 + 渲染组件订阅。
 * 通知统一走 showToast，禁止 alert()（项目硬性规范）。
 */
import { reactive } from "vue";

import { i18n } from "../i18n";

export type ToastType = "info" | "success" | "error" | "warning";

export interface ToastItem {
  id: number;
  message: string;
  type: ToastType;
}

let seed = 0;

// 全局单例状态：AppToast 组件挂载后渲染
export const toastState = reactive({
  toasts: [] as ToastItem[]
});

/**
 * 弹出通知
 * @param message 文案（应先经 t() 翻译）
 * @param type 通知类型
 * @param duration 展示时长（毫秒）
 */
export function showToast(message: string, type: ToastType = "info", duration = 3000): number {
  const id = ++seed;
  toastState.toasts.push({ id, message, type });
  setTimeout(() => {
    dismissToast(id);
  }, duration);
  return id;
}

export function dismissToast(id: number): void {
  const index = toastState.toasts.findIndex((item) => item.id === id);
  if (index !== -1) {
    toastState.toasts.splice(index, 1);
  }
}

/**
 * 失败类通知统一拼接：有详情才追加详情，分隔标点由语言包模板
 *（common.detail_join）随当前语言决定，避免空详情出现 `： ` 尾巴
 * 或硬编码标点。
 * @param message 主文案（应先经 t() 翻译）
 * @param detail 错误详情（后端 message 等，空值/空白不追加）
 */
export function showErrorWithDetail(message: string, detail?: string | null): void {
  const trimmed = detail?.trim();
  if (!trimmed) {
    showToast(message, "error");
    return;
  }
  showToast(i18n.global.t("common.detail_join", { message, detail: trimmed }), "error");
}
