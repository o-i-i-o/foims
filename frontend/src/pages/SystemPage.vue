<script setup lang="ts">
/**
 * 系统管理页（七页签壳）：
 * 系统配置 / 用户管理 / SMTP 配置 / 导入导出 / 定时任务 / 安全 / 系统信息。
 * 页签常驻挂载（v-show）以保证各子页签查询组件的 enabled 按需加载语义，
 * 页签记忆 + hash query 深链由 useSubTabs 统一承载（与日志/资源分区同机制）。
 */
import { useI18n } from "vue-i18n";
import { useSubTabs } from "../composables/useSubTabs";
import { SYSTEM_TABS } from "../config/subNavigation";
import DataManagementTab from "../components/system/DataManagementTab.vue";
import NotificationTab from "../components/system/NotificationTab.vue";
import ScheduledTasksTab from "../components/system/ScheduledTasksTab.vue";
import SecurityTab from "../components/system/SecurityTab.vue";
import SystemConfigTab from "../components/system/SystemConfigTab.vue";
import SystemInfoTab from "../components/system/SystemInfoTab.vue";
import UsersTab from "../components/system/UsersTab.vue";

const { t } = useI18n();

const { activeTab } = useSubTabs({
  storageKey: "foims_subtab_system",
  sectionName: "system",
  tabs: SYSTEM_TABS
});
</script>

<template>
  <section id="system" class="content-section active system-page" :aria-label="t('nav.system')">
    <!-- 页签常驻：子组件按 props.active 自行控制查询启停 -->
    <SystemConfigTab v-show="activeTab === 'system-config'" :active="activeTab === 'system-config'" />
    <UsersTab v-show="activeTab === 'users'" :active="activeTab === 'users'" />
    <NotificationTab v-show="activeTab === 'system-notification'" :active="activeTab === 'system-notification'" />
    <DataManagementTab v-show="activeTab === 'data-management'" :active="activeTab === 'data-management'" />
    <ScheduledTasksTab v-show="activeTab === 'scheduled-tasks'" :active="activeTab === 'scheduled-tasks'" />
    <SecurityTab v-show="activeTab === 'security'" :active="activeTab === 'security'" />
    <SystemInfoTab v-show="activeTab === 'system-info'" :active="activeTab === 'system-info'" />
  </section>
</template>

<!-- 页面级样式（@layer pages/responsive）：七个子页签组件共用，
 豁免 scoped 走全局层（规则见 docs/CSS-style.md §一）；经 <style src> 随本页路由懒加载 -->
<style src="../styles/pages/system.css"></style>

