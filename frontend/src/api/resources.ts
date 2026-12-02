/**
 * 资源管理 API：删除预检等跨页共用入口。
 */
import { apiGet } from "./client";
import type { DependencyNode } from "../types/api/generated/DependencyNode";

/** 支持删除预检的资源类型（与后端 dependencies 端点一一对应） */
export type DependencyGuardKind =
  | "network-regions"
  | "networks"
  | "rooms"
  | "cabinets"
  | "organizations";

/**
 * 删除预检：拉取关联资源依赖树。
 * 返回 null 表示预检请求本身失败（调用方回退原有确认流程，
 * 最终删除仍由服务端事务内拦截兜底）。
 */
export async function fetchDeleteDependencies(
  kind: DependencyGuardKind,
  id: string
): Promise<DependencyNode[] | null> {
  const result = await apiGet<DependencyNode[]>(`/api/resources/${kind}/${id}/dependencies`);
  if (result.success && result.data) {
    return result.data;
  }
  return null;
}
