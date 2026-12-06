/**
 * 分区二级导航的唯一清单：侧栏与各分区页共用，避免两处维护标题和顺序。
 * id 同时作为 query.tab、localStorage 记忆值与侧栏子项标识。
 */
export interface SubTabMeta<Id extends string = string> {
  id: Id;
  titleKey: string;
}

export const RESOURCE_TABS = [
  { id: "network-regions", titleKey: "resources.network_regions" },
  { id: "networks", titleKey: "resources.network_segments" },
  { id: "rooms", titleKey: "resources.rooms" },
  { id: "cabinets", titleKey: "resources.cabinets" },
  { id: "devices", titleKey: "resources.devices" },
  { id: "cable-links", titleKey: "resources.cable_links" }
] as const satisfies readonly [SubTabMeta, ...SubTabMeta[]];

export const VISUALIZATION_TABS = [
  { id: "workstation-visualization", titleKey: "visualization.workstation" },
  { id: "cabinet-visualization", titleKey: "visualization.cabinet" },
  { id: "global-visualization", titleKey: "visualization.device" }
] as const satisfies readonly [SubTabMeta, ...SubTabMeta[]];

export const LOG_TABS = [
  { id: "operation", titleKey: "logs.operation_logs" },
  { id: "login", titleKey: "logs.login_logs" },
  { id: "runtime", titleKey: "logs.runtime_logs" },
  { id: "notifications", titleKey: "logs.notifications" }
] as const satisfies readonly [SubTabMeta, ...SubTabMeta[]];

export const SYSTEM_TABS = [
  { id: "system-config", titleKey: "system.config" },
  { id: "users", titleKey: "system.users" },
  { id: "system-notification", titleKey: "system.notification" },
  { id: "data-management", titleKey: "system.data-management" },
  { id: "scheduled-tasks", titleKey: "system.scheduled_tasks" },
  { id: "security", titleKey: "system.security" },
  { id: "system-info", titleKey: "system.info" }
] as const satisfies readonly [SubTabMeta, ...SubTabMeta[]];

export const SECTION_SUB_TABS: Record<string, readonly SubTabMeta[]> = {
  resources: RESOURCE_TABS,
  visualization: VISUALIZATION_TABS,
  logs: LOG_TABS,
  system: SYSTEM_TABS
};
