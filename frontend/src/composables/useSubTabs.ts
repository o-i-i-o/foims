/**
 * 分区子页签状态：localStorage 记忆 + 路由 query 深链（分区页共用）。
 *
 * 统一语义（资源/可视化/日志/系统四个分区共用）：
 * - 初始页签：`#/system?tab=users` 深链优先 → 上次记忆的页签 → 清单首项；
 * - 切换：写回 localStorage 并用 replace 更新 query（不产生历史记录）；
 * - 前进/后退：监听 query 反向同步（仅深链模式）。
 *
 * 记忆值与 query 值都必须命中页签清单，脏值（历史遗留/手改 URL）回落到默认项。
 */
import { onBeforeUnmount, reactive, shallowRef, watch, type Ref } from "vue";
import { useRoute, useRouter } from "vue-router";
import type { SubTabMeta } from "../config/subNavigation";

export type { SubTabMeta } from "../config/subNavigation";

/**
 * 跨路由的侧栏子项切换请求。MainShell 写入，目标分区挂载/激活后消费。
 * 可视化页不使用 query.tab，因此不能只靠 URL 传递目标画布。
 */
export interface SubTabRequest {
  section: string;
  tab: string;
  /** 单调序号：重复选择同一子项也能被页面识别 */
  nonce: number;
}

const pendingRequests = new Map<string, SubTabRequest>();
const requestListeners = new Set<(request: SubTabRequest) => void>();
let nextRequestNonce = 0;

/** 各分区当前子项：页面初始化/切换时登记，侧栏据此高亮和展开 */
export const activeSectionTabs = reactive<Record<string, string>>({});

export function setActiveSectionTab(section: string, tab: string): void {
  activeSectionTabs[section] = tab;
}

export function requestSectionSubTab(section: string, tab: string): void {
  nextRequestNonce += 1;
  const request = { section, tab, nonce: nextRequestNonce };
  pendingRequests.set(section, request);
  requestListeners.forEach((listener) => listener(request));
}

export function consumeSectionSubTab(section: string): SubTabRequest | null {
  const request = pendingRequests.get(section) ?? null;
  pendingRequests.delete(section);
  return request;
}

export function onSectionSubTabRequest(listener: (request: SubTabRequest) => void): () => void {
  requestListeners.add(listener);
  return () => requestListeners.delete(listener);
}

export interface UseSubTabsOptions<Id extends string> {
  /** localStorage 记忆键（各分区页唯一） */
  storageKey: string;
  /** 分区路由名：用于向侧栏登记当前子项并接收跨页切换请求 */
  sectionName: string;
  /** 页签清单：顺序即渲染顺序，首项为默认页签（不可为空） */
  tabs: readonly [SubTabMeta<Id>, ...SubTabMeta<Id>[]];
  /** 是否与路由 query 的 tab 参数双向同步（默认 true；可视化页签不参与深链） */
  syncQuery?: boolean;
  /** 切换到非当前页签后的附加动作（首次进入不触发） */
  onSwitch?: (tabId: Id) => void;
}

export interface SubTabs<Id extends string> {
  /** 当前页签 id（响应式） */
  activeTab: Ref<Id>;
  /** 切换页签：记忆 + 深链 + 附加动作 */
  switchTab: (tabId: Id) => void;
}

export function useSubTabs<Id extends string>(options: UseSubTabsOptions<Id>): SubTabs<Id> {
  const { storageKey, sectionName, tabs, syncQuery = true, onSwitch } = options;

  // 深链模式下才接线路由：非深链页面（可视化）不产生 route 依赖
  const route = syncQuery ? useRoute() : null;
  const router = syncQuery ? useRouter() : null;

  const isTabId = (value: string): value is Id => tabs.some((tab) => tab.id === value);

  function readInitialTab(): Id {
    if (route) {
      const fromQuery = String(route.query.tab ?? "");
      if (isTabId(fromQuery)) {
        return fromQuery;
      }
    }
    try {
      const saved = localStorage.getItem(storageKey);
      if (saved !== null && isTabId(saved)) {
        return saved;
      }
    } catch {
      // 存储被禁用时按默认页签展示
    }
    return tabs[0].id;
  }

  // 页签 id 为字符串字面量：用 shallowRef 避免 ref 的深层解包改宽泛型
  const activeTab = shallowRef(readInitialTab()) as Ref<Id>;
  setActiveSectionTab(sectionName, activeTab.value);

  function persistTab(tabId: Id): void {
    try {
      localStorage.setItem(storageKey, tabId);
    } catch {
      // 存储被禁用时仅会话内生效
    }
  }

  function switchTab(tabId: Id, notify = true): void {
    if (!isTabId(tabId)) {
      return;
    }
    setActiveSectionTab(sectionName, tabId);
    if (tabId === activeTab.value) {
      return;
    }
    activeTab.value = tabId;
    persistTab(tabId);
    if (route && router) {
      // hash query 记录页签，便于书签直达（replace 不产生历史记录）
      void router.replace({ query: { ...route.query, tab: tabId } });
    }
    if (notify) {
      onSwitch?.(tabId);
    }
  }

  // 跨页导航请求可能在 setup 阶段被消费。此时页面其余 ref 尚未初始化，
  // 不能触发 onSwitch；各页 onMounted 会按最终 activeTab 完成首次加载。
  const pending = consumeSectionSubTab(sectionName);
  if (pending && isTabId(pending.tab)) {
    switchTab(pending.tab as Id, false);
  }
  const stopListening = onSectionSubTabRequest((request) => {
    if (request.section === sectionName) {
      // 当前页面已接收实时请求，不能让它在下次挂载时再次生效
      if (pendingRequests.get(sectionName)?.nonce === request.nonce) {
        pendingRequests.delete(sectionName);
      }
      if (isTabId(request.tab)) {
        switchTab(request.tab as Id);
      }
    }
  });
  onBeforeUnmount(stopListening);

  if (route) {
    // 浏览器前进/后退时按 URL 同步页签
    watch(
      () => route.query.tab,
      (value) => {
        const tabId = String(value ?? "");
        if (isTabId(tabId) && tabId !== activeTab.value) {
          activeTab.value = tabId;
          setActiveSectionTab(sectionName, tabId);
          persistTab(tabId as Id);
          onSwitch?.(tabId as Id);
        }
      }
    );
  }

  return { activeTab, switchTab };
}
