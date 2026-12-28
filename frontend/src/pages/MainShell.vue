<script setup lang="ts">
/**
 * 主界面壳：顶栏（品牌、账户、语言、主题、个性化、修改密码、退出）+
 * 侧边栏（收起/展开、RBAC 分组导航）+ 面包屑/页面动作 + RouterView。
 *
 * 分区内容页由 RouterView 按路由懒加载渲染，侧边栏视觉与交互样式
 * 由 layouts/sidebar.css（@layer layouts）承载。
 */
import { computed, onBeforeUnmount, onMounted, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { RouterLink, RouterView, useRoute, useRouter } from "vue-router";
import { apiGet } from "../api/client";
import { useAuthStore } from "../stores/auth";
import { NAV_ITEMS } from "../router/index";
import { initTooltip } from "../composables/useTooltip";
import { showToast } from "../composables/useToast";
import { usePageTimeout } from "../composables/usePageTimeout";
import { activeSectionTabs, requestSectionSubTab } from "../composables/useSubTabs";
import { SECTION_SUB_TABS } from "../config/subNavigation";
import { useFocusTrap } from "../composables/useFocusTrap";
import AppToast from "../components/AppToast.vue";
import AppearanceModal from "../components/AppearanceModal.vue";
import ChangePasswordModal from "../components/ChangePasswordModal.vue";
import LanguageMenu from "../components/LanguageMenu.vue";
import NavIcon from "../components/NavIcon.vue";
import PageHeader from "../components/PageHeader.vue";
import { useTheme } from "../composables/useTheme";
import type { UserInfo } from "../utils/session";

const { t } = useI18n();
const auth = useAuthStore();
const route = useRoute();
const router = useRouter();
const { isDark, toggleTheme } = useTheme();
const showAppearance = ref(false);

const expandedGroups = reactive<Record<string, boolean>>({});

function sectionChildren(name: string) {
  return SECTION_SUB_TABS[name] ?? [];
}

function isGroupActive(name: string): boolean {
  return route.name === name;
}

function isChildActive(section: string, tab: string): boolean {
  return route.name === section && activeSectionTabs[section] === tab;
}

function toggleGroup(name: string): void {
  if (collapsed.value && window.innerWidth > 768) {
    applyCollapsedState(false);
    expandedGroups[name] = true;
    return;
  }
  expandedGroups[name] = !expandedGroups[name];
}

/** 收起态下点击一级图标：先展开侧栏并打开分组，不进行路由跳转 */
function onParentClick(name: string, event: MouseEvent): void {
  if (collapsed.value && window.innerWidth > 768) {
    event.preventDefault();
    applyCollapsedState(false);
    expandedGroups[name] = true;
    return;
  }
  mobileOpen.value = false;
}

async function openChild(section: string, tab: string): Promise<void> {
  expandedGroups[section] = true;
  if (route.name === section) {
    requestSectionSubTab(section, tab);
  } else if (section === "visualization") {
    requestSectionSubTab(section, tab);
    await router.push({ name: section });
  } else {
    await router.push({ name: section, query: { tab } });
  }
  mobileOpen.value = false;
}

const SIDEBAR_COLLAPSE_KEY = "sidebar-collapsed";

function readCollapsedState(): boolean {
  try {
    return localStorage.getItem(SIDEBAR_COLLAPSE_KEY) === "1";
  } catch {
    return false;
  }
}

const collapsed = ref(readCollapsedState());

function applyCollapsedState(value: boolean) {
  collapsed.value = value;
  // 收起样式由 body.sidebar-collapsed 驱动（布局层 CSS 按类切换展开/收起两套结构）
  document.body.classList.toggle("sidebar-collapsed", value);
  try {
    localStorage.setItem(SIDEBAR_COLLAPSE_KEY, value ? "1" : "0");
  } catch {
    // 存储被禁用时仅保留会话内状态
  }
}

const toggleLabel = computed(() => t(collapsed.value ? "nav.expand_sidebar" : "nav.collapse_sidebar"));

const mobileOpen = ref(false);

// 抽屉打开期间 Tab 焦点循环约束在侧边栏内（复用弹窗焦点陷阱，随开关启停；桌面端不触发）
const sidebarRef = ref<HTMLElement | null>(null);
useFocusTrap(sidebarRef, mobileOpen);

watch(mobileOpen, (open) => {
  // 抽屉开合样式由 body.sidebar-open 驱动，与桌面收起态（sidebar-collapsed）解耦
  document.body.classList.toggle("sidebar-open", open);
});

// 选中分区/按 Esc 即收起抽屉；Esc 与弹窗栈无冲突（抽屉非弹层栈成员）
watch(
  () => route.name,
  (name) => {
    mobileOpen.value = false;
    if (typeof name === "string" && sectionChildren(name).length > 0) {
      expandedGroups[name] = true;
    }
  },
  { immediate: true }
);

function onDrawerEsc(event: KeyboardEvent) {
  if (event.key === "Escape" && mobileOpen.value) {
    mobileOpen.value = false;
  }
}

onMounted(() => {
  window.addEventListener("keydown", onDrawerEsc);
});

onBeforeUnmount(() => {
  window.removeEventListener("keydown", onDrawerEsc);
  document.body.classList.remove("sidebar-open");
});

// 空闲超时看护（等保：超时尝试续期，失败回登录页）
usePageTimeout();

/** 按角色过滤可见分区（RBAC；路由守卫兜底重定向） */
const visibleNavItems = computed(() => NAV_ITEMS.filter((item) => !auth.hiddenSections.includes(item.name)));

// /auth/me 更新角色后，当前停留页若刚变为无权访问，立即回仪表盘。
watch(
  () => auth.hiddenSections,
  (hidden) => {
    if (typeof route.name === "string" && hidden.includes(route.name)) {
      void router.replace({ name: "dashboard" });
    }
  }
);

const showChangePassword = ref(false);

/** 登录态复核：401 由 client 统一续期/跳转；网络或服务端临时故障仅提示不清会话 */
async function verifySession() {
  if (!auth.user) {
    return;
  }
  try {
    const result = await apiGet<Pick<UserInfo, "id" | "username" | "role">>("/api/auth/me");
    if (!result.success || !result.data) {
      if (result.errorType !== "token_expired") {
        showToast(result.message || t("api.request_failed"), "error");
      }
      return;
    }
    // 其他会话调整角色后，以服务端当前 claims 刷新本地快照、菜单与只读能力。
    auth.updateCurrentUser(result.data);
  } catch (error) {
    console.error("检查登录状态失败:", error);
    showToast(t("api.network_error"), "error");
  }
}

onMounted(() => {
  document.body.classList.toggle("sidebar-collapsed", collapsed.value);
  initTooltip();
  verifySession();
});
</script>

<template>
  <!-- 根节点不得复用 id="app"：该 id 已属 main.html 挂载容器，
       模板根再占用会在 DOM 里形成嵌套重复 id，污染 querySelector("#app") 语义 -->
  <div class="app-root">
    <header class="app-header">
      <div class="header-start">
        <button
          type="button"
          class="header-icon-button mobile-menu-btn"
          aria-controls="app-sidebar"
          :aria-expanded="mobileOpen ? 'true' : 'false'"
          :aria-label="t('nav.main_navigation')"
          @click="mobileOpen = !mobileOpen"
        >
          <NavIcon name="list" />
        </button>
        <RouterLink :to="{ name: 'dashboard' }" class="header-brand" :aria-label="t('nav.dashboard')">
          <span class="brand-mark" aria-hidden="true">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
              <path d="M12 2 3 7v10l9 5 9-5V7z" />
              <path d="m3 7 9 5 9-5M12 12v10" />
            </svg>
          </span>
          <span class="brand-name">FOIMS</span>
          <span class="brand-divider" aria-hidden="true"></span>
          <span class="header-app-name">{{ t("app.name") }}</span>
        </RouterLink>
      </div>

      <div class="header-end">
        <button
          id="sidebar-toggle-btn"
          type="button"
          class="header-icon-button desktop-collapse-btn"
          aria-controls="app-sidebar"
          :aria-expanded="collapsed ? 'false' : 'true'"
          :aria-label="toggleLabel"
          :data-tooltip="toggleLabel"
          @click="applyCollapsedState(!collapsed)"
        >
          <span class="header-icon collapse-icon" aria-hidden="true"><NavIcon name="chevronRight" /></span>
        </button>
        <button
          type="button"
          class="header-icon-button"
          :aria-label="t(isDark ? 'common.switch_light' : 'common.switch_dark')"
          :data-tooltip="t(isDark ? 'common.switch_light' : 'common.switch_dark')"
          @click="toggleTheme"
        >
          <span class="header-icon" aria-hidden="true"><NavIcon :name="isDark ? 'sun' : 'moon'" /></span>
        </button>
        <button
          type="button"
          class="header-icon-button appearance-toggle"
          :aria-label="t('appearance.button')"
          :data-tooltip="t('appearance.button')"
          @click="showAppearance = true"
        >
          <span class="header-icon" aria-hidden="true"><NavIcon name="appearance" /></span>
        </button>
        <LanguageMenu />
        <span class="header-divider" aria-hidden="true"></span>
        <div class="header-user" :title="auth.displayName">
          <span class="header-avatar" aria-hidden="true">{{ (auth.displayName || "?").slice(0, 1).toUpperCase() }}</span>
          <span class="header-user-name">{{ auth.displayName }}</span>
        </div>
        <button
          id="change-password-btn"
          type="button"
          class="header-icon-button"
          :aria-label="t('auth.change_password')"
          :data-tooltip="t('auth.change_password')"
          @click="showChangePassword = true"
        >
          <span class="header-icon" aria-hidden="true"><NavIcon name="password" /></span>
        </button>
        <button
          id="logout-btn"
          type="button"
          class="header-icon-button logout-button"
          :aria-label="t('auth.logout')"
          :data-tooltip="t('auth.logout')"
          @click="auth.logout()"
        >
          <span class="header-icon" aria-hidden="true"><NavIcon name="logout" /></span>
        </button>
      </div>
    </header>

    <div class="workspace">
      <div class="app-shell">
        <div v-if="mobileOpen" class="sidebar-scrim" aria-hidden="true" @click="mobileOpen = false"></div>

        <aside id="app-sidebar" ref="sidebarRef" class="sidebar" role="navigation" :aria-label="t('nav.main_navigation')">
          <nav class="sidebar-scroll">
        <ul class="sidebar-menu">
          <li
            v-for="item in visibleNavItems"
            :key="item.name"
            class="nav-item"
            :class="{ 'nav-group': sectionChildren(item.name).length > 0, open: expandedGroups[item.name] }"
          >
            <RouterLink
              v-if="sectionChildren(item.name).length === 0"
              :to="{ name: item.name }"
              class="nav-link"
              :class="`nav-${item.name}`"
              :aria-current="route.name === item.name ? 'page' : undefined"
              active-class="active"
              :data-tooltip="t(item.title)"
              @click="mobileOpen = false"
            >
              <span class="nav-icon" aria-hidden="true"><NavIcon :name="item.icon" /></span>
              <span class="nav-text">{{ t(item.title) }}</span>
            </RouterLink>

            <template v-else>
              <div class="nav-parent-row">
                <RouterLink
                  :to="{ name: item.name }"
                  class="nav-link nav-parent"
                  :class="[`nav-${item.name}`, { active: isGroupActive(item.name) }]"
                  :data-tooltip="t(item.title)"
                  @click="onParentClick(item.name, $event)"
                >
                  <span class="nav-icon" aria-hidden="true"><NavIcon :name="item.icon" /></span>
                  <span class="nav-text">{{ t(item.title) }}</span>
                </RouterLink>
                <button
                  type="button"
                  class="nav-group-toggle"
                  :aria-expanded="Boolean(expandedGroups[item.name])"
                  :aria-controls="`nav-children-${item.name}`"
                  :aria-label="t(expandedGroups[item.name] ? 'nav.collapse_group' : 'nav.expand_group', { name: t(item.title) })"
                  @click="toggleGroup(item.name)"
                >
                  <span class="nav-chevron" aria-hidden="true"><NavIcon name="chevronRight" /></span>
                </button>
              </div>
              <ul
                v-if="expandedGroups[item.name]"
                :id="`nav-children-${item.name}`"
                class="nav-children"
              >
                <li v-for="child in sectionChildren(item.name)" :key="child.id" class="nav-child">
                  <button
                    type="button"
                    class="nav-child-link"
                    :class="{ active: isChildActive(item.name, child.id) }"
                    :aria-current="isChildActive(item.name, child.id) ? 'page' : undefined"
                    :data-tooltip="t(child.titleKey)"
                    @click="openChild(item.name, child.id)"
                  >
                    <span class="nav-child-dot" aria-hidden="true"></span>
                    <span class="nav-text">{{ t(child.titleKey) }}</span>
                  </button>
                </li>
              </ul>
            </template>
          </li>
          </ul>
          </nav>
        </aside>

        <main class="main-content" role="main">
          <div class="page-scroll">
            <PageHeader />
            <!-- 分区组件离场即销毁：画布状态由各页面自行持有，重新进入时重新加载 -->
            <RouterView />
          </div>
        </main>
      </div>
    </div>

    <AppToast />
    <AppearanceModal v-if="showAppearance" @close="showAppearance = false" />
    <ChangePasswordModal v-if="showChangePassword" @close="showChangePassword = false" />
  </div>
</template>
