/**
 * 设备域能力判断。
 *
 * 路由/菜单可见性与数据权限不是同一概念：设备管理对所有原 IP 页角色开放，
 * 但 Agent 指标、历史、实时流和采集来源写操作仍仅 admin/secadmin；
 * 资源写（含 MAC 拉取）沿用后端 admin/user 守卫。
 */
export function canViewAgentMonitoring(role: string): boolean {
  return role === "admin" || role === "secadmin";
}

export function canWriteResource(role: string): boolean {
  return role === "admin" || role === "user";
}
