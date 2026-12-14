/**
 * 导航与页脚图标形状描述（以结构化数据定义内联 SVG 形状）。
 *
 * 统一 viewBox="0 0 24 24"、stroke=currentColor、stroke-width=2、圆角线帽，
 * 各图标仅记录内部形状元素，由 NavIcon 组件渲染（避免 v-html 绕过审计）。
 * 形状来源为 lucide 图标集的 24px 线性风格。
 */

/**
 * 单个 SVG 形状描述：tag 选择元素，children 为文本子节点（字母角标），
 * 其余字段作为 SVG 属性透传（d/points/cx 等）。
 */
export interface IconShape {
  tag: string;
  children?: string;
  /** 其余字段作为 SVG 属性透传，由 NavIcon 组件 v-bind 渲染 */
  [key: string]: unknown;
}

const icon = (...shapes: IconShape[]): IconShape[] => shapes;

/**
 * 「顶部字母 + 列表」的单体组合图标（24x32 纵向视窗）：
 * 上部白底圆内 currentColor 字母，下部完整 list 线条。
 * 字母经 shape.children 由 NavIcon 渲染为文本子节点。
 */
function listBadgeIcon(letter: string): IconShape[] {
  return icon(
    {
      tag: "circle",
      cx: "12",
      cy: "6",
      r: "6",
      fill: "var(--color-bg-white)",
      stroke: "none"
    },
    {
      tag: "text",
      x: "12",
      y: "8.9",
      "text-anchor": "middle",
      "font-size": "9",
      "font-weight": "700",
      "font-family": "inherit",
      fill: "currentColor",
      stroke: "none",
      children: letter
    },
    { tag: "line", x1: "8", y1: "18", x2: "21", y2: "18" },
    { tag: "line", x1: "8", y1: "24", x2: "21", y2: "24" },
    { tag: "line", x1: "8", y1: "30", x2: "21", y2: "30" },
    { tag: "line", x1: "3", y1: "18", x2: "3.01", y2: "18" },
    { tag: "line", x1: "3", y1: "24", x2: "3.01", y2: "24" },
    { tag: "line", x1: "3", y1: "30", x2: "3.01", y2: "30" }
  );
}

/** 图标名 → 形状描述列表（键为运行时数据，按宽化 Record 消费） */
export const ICONS: Record<string, IconShape[]> = {
  dashboard: icon(
    { tag: "path", d: "M3 9l9-7 9 7v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" },
    { tag: "polyline", points: "9 22 9 12 15 12 15 22" }
  ),
  organization: icon(
    { tag: "line", x1: "6", y1: "3", x2: "6", y2: "15" },
    { tag: "circle", cx: "18", cy: "6", r: "3" },
    { tag: "circle", cx: "6", cy: "18", r: "3" },
    { tag: "path", d: "M18 9a9 9 0 0 1-9 9" }
  ),
  resources: icon(
    {
      tag: "path",
      d: "M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z"
    },
    { tag: "polyline", points: "3.27 6.96 12 12.01 20.73 6.96" },
    { tag: "line", x1: "12", y1: "22.08", x2: "12", y2: "12" }
  ),
  rooms: icon(
    { tag: "rect", x: "3", y: "3", width: "18", height: "18", rx: "2" },
    { tag: "path", d: "M3 12h18" },
    { tag: "path", d: "M12 3v18" }
  ),
  /* 机柜：双层抽屉式机架，对应资源管理的机柜页签与仪表盘机柜榜 */
  cabinets: icon(
    { tag: "rect", x: "3", y: "3", width: "18", height: "8", rx: "1.5" },
    { tag: "rect", x: "3", y: "13", width: "18", height: "8", rx: "1.5" },
    { tag: "line", x1: "7", y1: "7", x2: "7.01", y2: "7" },
    { tag: "line", x1: "7", y1: "17", x2: "7.01", y2: "17" }
  ),
  ip: icon(
    { tag: "circle", cx: "11", cy: "11", r: "8" },
    { tag: "line", x1: "21", y1: "21", x2: "16.65", y2: "16.65" }
  ),
  visualization: icon(
    {
      tag: "path",
      d: "M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"
    },
    { tag: "circle", cx: "12", cy: "12", r: "3" }
  ),
  agents: icon(
    { tag: "rect", x: "2", y: "3", width: "20", height: "14", rx: "2", ry: "2" },
    { tag: "line", x1: "8", y1: "21", x2: "16", y2: "21" },
    { tag: "line", x1: "12", y1: "17", x2: "12", y2: "21" }
  ),
  logs: icon(
    { tag: "line", x1: "8", y1: "6", x2: "21", y2: "6" },
    { tag: "line", x1: "8", y1: "12", x2: "21", y2: "12" },
    { tag: "line", x1: "8", y1: "18", x2: "21", y2: "18" },
    { tag: "line", x1: "3", y1: "6", x2: "3.01", y2: "6" },
    { tag: "line", x1: "3", y1: "12", x2: "3.01", y2: "12" },
    { tag: "line", x1: "3", y1: "18", x2: "3.01", y2: "18" }
  ),
  system: icon({
    tag: "path",
    d: "M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z"
  }),
  user: icon(
    {
      tag: "path",
      d: "M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2"
    },
    { tag: "circle", cx: "12", cy: "7", r: "4" }
  ),
  language: icon(
    { tag: "circle", cx: "12", cy: "12", r: "10" },
    { tag: "line", x1: "2", y1: "12", x2: "22", y2: "12" },
    {
      tag: "path",
      d: "M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z"
    }
  ),
  password: icon(
    { tag: "rect", x: "3", y: "11", width: "18", height: "11", rx: "2", ry: "2" },
    { tag: "path", d: "M7 11V7a5 5 0 0 1 10 0v4" }
  ),
  logout: icon(
    { tag: "path", d: "M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4" },
    { tag: "polyline", points: "16 17 21 12 16 7" },
    { tag: "line", x1: "21", y1: "12", x2: "9", y2: "12" }
  ),
  check: icon({ tag: "polyline", points: "20 6 9 17 4 12" }),
  database: icon(
    { tag: "ellipse", cx: "12", cy: "5", rx: "8", ry: "3" },
    { tag: "path", d: "M4 5v6c0 1.66 3.58 3 8 3s8-1.34 8-3V5" },
    { tag: "path", d: "M4 11v6c0 1.66 3.58 3 8 3s8-1.34 8-3v-6" }
  ),
  clock: icon(
    { tag: "circle", cx: "12", cy: "12", r: "9" },
    { tag: "polyline", points: "12 7 12 12 15 14" }
  ),
  info: icon(
    { tag: "circle", cx: "12", cy: "12", r: "9" },
    { tag: "line", x1: "12", y1: "11", x2: "12", y2: "16" },
    { tag: "line", x1: "12", y1: "8", x2: "12.01", y2: "8" }
  ),
  // 禁用（锁，主机监控行内操作）
  lock: icon(
    { tag: "rect", x: "3", y: "11", width: "18", height: "11", rx: "2", ry: "2" },
    { tag: "path", d: "M7 11V7a5 5 0 0 1 10 0v4" }
  ),
  eye: icon(
    { tag: "path", d: "M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z" },
    { tag: "circle", cx: "12", cy: "12", r: "3" }
  ),
  edit: icon({ tag: "path", d: "M17 3a2.828 2.828 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5L17 3z" }),
  trash: icon(
    { tag: "polyline", points: "3 6 5 6 21 6" },
    {
      tag: "path",
      d: "M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"
    },
    { tag: "line", x1: "10", y1: "11", x2: "10", y2: "17" },
    { tag: "line", x1: "14", y1: "11", x2: "14", y2: "17" }
  ),
  // 人员（组织节点员工管理）
  users: icon(
    { tag: "path", d: "M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2" },
    { tag: "circle", cx: "9", cy: "7", r: "4" },
    { tag: "path", d: "M23 21v-2a4 4 0 0 0-3-3.87" },
    { tag: "path", d: "M16 3.13a4 4 0 0 1 0 7.75" }
  ),
  // 添加下级（圆形加号，组织树节点行内操作）
  plusCircle: icon(
    { tag: "circle", cx: "12", cy: "12", r: "10" },
    { tag: "line", x1: "12", y1: "8", x2: "12", y2: "16" },
    { tag: "line", x1: "8", y1: "12", x2: "16", y2: "12" }
  ),
  // 添加（加号，模板层级编辑器）
  plus: icon(
    { tag: "line", x1: "12", y1: "5", x2: "12", y2: "19" },
    { tag: "line", x1: "5", y1: "12", x2: "19", y2: "12" }
  ),
  // 取消（叉号，模板层级编辑器删除层级）
  x: icon(
    { tag: "line", x1: "18", y1: "6", x2: "6", y2: "18" },
    { tag: "line", x1: "6", y1: "6", x2: "18", y2: "18" }
  ),
  // 使用情况（柱状图，网段行内操作）
  chart: icon(
    { tag: "line", x1: "18", y1: "20", x2: "18", y2: "10" },
    { tag: "line", x1: "12", y1: "20", x2: "12", y2: "4" },
    { tag: "line", x1: "6", y1: "20", x2: "6", y2: "14" }
  ),
  // 侧栏分组展开箭头（右向，展开时由 CSS 旋转 90°）
  chevronRight: icon({ tag: "polyline", points: "9 18 15 12 9 6" }),
  sun: icon(
    { tag: "circle", cx: "12", cy: "12", r: "4" },
    { tag: "path", d: "M12 2v2M12 20v2M4.93 4.93l1.42 1.42M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.35 17.66l-1.42 1.41M19.07 4.93l-1.41 1.41" }
  ),
  moon: icon({ tag: "path", d: "M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" }),
  wallpaper: icon(
    { tag: "rect", x: "3", y: "3", width: "18", height: "18", rx: "2", ry: "2" },
    { tag: "circle", cx: "8.5", cy: "8.5", r: "1.5" },
    { tag: "polyline", points: "21 15 16 10 5 21" }
  ),
  appearance: icon(
    { tag: "path", d: "M12 3a9 9 0 1 0 0 18h1.5a1.5 1.5 0 0 0 0-3H12a1.5 1.5 0 0 1 0-3h3a6 6 0 0 0 6-6c0-3.3-4-6-9-6z" },
    { tag: "circle", cx: "7.5", cy: "10.5", r: "1" },
    { tag: "circle", cx: "12", cy: "7.5", r: "1" },
    { tag: "circle", cx: "16.5", cy: "10.5", r: "1" }
  ),
  // 刷新（使用情况弹窗刷新按钮）
  refresh: icon(
    { tag: "polyline", points: "23 4 23 10 17 10" },
    { tag: "path", d: "M20.49 15a9 9 0 1 1-2.12-9.36L23 10" }
  ),
  // 列表（房间子项列表/信息点列表、机柜机位列表行内操作）
  list: icon(
    { tag: "line", x1: "8", y1: "6", x2: "21", y2: "6" },
    { tag: "line", x1: "8", y1: "12", x2: "21", y2: "12" },
    { tag: "line", x1: "8", y1: "18", x2: "21", y2: "18" },
    { tag: "line", x1: "3", y1: "6", x2: "3.01", y2: "6" },
    { tag: "line", x1: "3", y1: "12", x2: "3.01", y2: "12" },
    { tag: "line", x1: "3", y1: "18", x2: "3.01", y2: "18" }
  ),
  // 自动分配 IP（闪电）
  zap: icon({ tag: "polygon", points: "13 2 3 14 12 14 11 22 21 10 12 10 13 2" }),
  // 设备 SNMP 汇聚入口（network 三节点拓扑，语义为网络管理协议）
  snmp: icon(
    { tag: "rect", x: "16", y: "16", width: "6", height: "6", rx: "2" },
    { tag: "rect", x: "2", y: "16", width: "6", height: "6", rx: "2" },
    { tag: "rect", x: "9", y: "2", width: "6", height: "6", rx: "2" },
    { tag: "path", d: "M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3" },
    { tag: "path", d: "M12 12V8" }
  ),
  // 邮件（SMTP 服务器设置）
  mail: icon(
    { tag: "rect", x: "2", y: "4", width: "20", height: "16", rx: "2" },
    { tag: "path", d: "m2 6 10 7L22 6" }
  ),
  // 铃铛（通知设置）
  bell: icon(
    { tag: "path", d: "M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" },
    { tag: "path", d: "M13.7 21a2 2 0 0 1-3.4 0" }
  ),
  // 链接（Webhook 回调地址）
  link: icon(
    { tag: "path", d: "M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" },
    { tag: "path", d: "M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" }
  ),
  // 盾牌（安全防护，如 fail2ban）
  shield: icon({
    tag: "path",
    d: "M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z",
  }),
  // 打印（打印机，线缆标签打印）
  printer: icon(
    { tag: "polyline", points: "6 9 6 2 18 2 18 9" },
    {
      tag: "path",
      d: "M6 18H4a2 2 0 0 1-2-2v-5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2h-2"
    },
    { tag: "rect", x: "6", y: "14", width: "12", height: "8" }
  ),
  // 设备接口（列表 + 字母角标组合，24x32 视窗）
  listP: listBadgeIcon("P"),
  // MAC 表（列表 + 字母角标组合，24x32 视窗）
  listM: listBadgeIcon("M"),
  // LLDP（列表 + 字母角标组合，24x32 视窗）
  listL: listBadgeIcon("L"),
  // 硬件实体清单 ENTITY-MIB（列表 + 字母角标组合）
  listE: listBadgeIcon("E"),
  // VLAN 台账（列表 + 字母角标组合）
  listV: listBadgeIcon("V"),
  // CDP 邻居（列表 + 字母角标组合）
  listC: listBadgeIcon("C"),
  // LAG 聚合口台账（列表 + 字母角标组合）
  listG: listBadgeIcon("G"),
  // 立即执行（定时任务行内操作）
  play: icon({ tag: "polygon", points: "5 3 19 12 5 21 5 3" }),
  // 启停切换（定时任务启用/禁用）
  power: icon(
    { tag: "path", d: "M18.36 6.64a9 9 0 1 1-12.73 0" },
    { tag: "line", x1: "12", y1: "2", x2: "12", y2: "12" }
  ),
  // 解封（应用层 fail2ban 已封禁 IP 行内操作）
  unlock: icon(
    { tag: "rect", x: "3", y: "11", width: "18", height: "11", rx: "2", ry: "2" },
    { tag: "path", d: "M7 11V7a5 5 0 0 1 9.9-1" }
  )
};
