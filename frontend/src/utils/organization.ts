/**
 * 组织树下拉与筛选的纯函数（无 DOM 依赖）。
 *
 * 组织选项按前序展平并带缩进深度，供可视化页与设备管理页共用；
 * 拓扑按组织筛选时取所选组织及其全部后代的 id 集合。
 */
import type { OrganizationTreeNode } from "../types/api/generated/OrganizationTreeNode";

/** 展平后的组织项（带缩进层级） */
export interface FlatOrganization {
  id: string;
  name: string;
  org_type: string;
  /** 根节点为 0 */
  depth: number;
}

/** 组织树按前序展平为带缩进深度的列表（下拉展示用） */
export function flattenOrgTree(nodes: OrganizationTreeNode[], depth = 0): FlatOrganization[] {
  const result: FlatOrganization[] = [];
  for (const node of nodes) {
    result.push({ id: node.id, name: node.name, org_type: node.org_type, depth });
    if (node.children.length > 0) {
      result.push(...flattenOrgTree(node.children, depth + 1));
    }
  }
  return result;
}

/**
 * 组织选项的展示文本：按层级用不换行空格缩进，后缀组织类型。
 * 用 `\u00A0` 而非普通空格，避免 `<option>` 内连续空格被折叠。
 */
export function organizationOptionLabel(org: FlatOrganization): string {
  return `${"\u00A0\u00A0\u00A0\u00A0".repeat(org.depth)}${org.name} (${org.org_type})`;
}

/**
 * 组织及其全部后代的 id 集合（拓扑按组织筛选）。
 * 树中未命中时退化为自身，保证筛选条件至少包含所选组织。
 */
export function collectOrgSubtreeIds(tree: OrganizationTreeNode[], orgId: string): Set<string> {
  const ids = new Set<string>();
  const walk = (nodes: OrganizationTreeNode[], inside: boolean): void => {
    for (const node of nodes) {
      const hit = inside || node.id === orgId;
      if (hit) {
        ids.add(node.id);
      }
      if (node.children.length > 0) {
        walk(node.children, hit);
      }
    }
  };
  walk(tree, false);
  if (ids.size === 0) {
    ids.add(orgId);
  }
  return ids;
}
