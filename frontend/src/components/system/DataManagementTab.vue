<script setup lang="ts">
/**
 * 数据管理页签：
 * Agent 服务 / SNMP Trap / CSV 导入导出 / 配置备份恢复 / 日志管理卡片。
 * 台账自动同步入口位于「定时任务」页签的 SNMP 台账同步任务中。
 */
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import {
  backupSystemConfig,
  downloadDatabaseExport,
  downloadImportTemplate,
  restoreSystemConfig
} from "../../api/system";
import { isSectionReadonly } from "../../utils/roleCapabilities";
import { showErrorWithDetail, showToast } from "../../composables/useToast";
import { useCsvTransfer } from "../../composables/useCsvTransfer";
import AgentServiceCard from "./AgentServiceCard.vue";
import SnmpTrapCard from "./SnmpTrapCard.vue";
import LogsManagementCard from "./LogsManagementCard.vue";
import SystemSectionCard from "./SystemSectionCard.vue";
import { downloadBlobResult } from "../../utils/download";
import ConfirmModal from "../ConfirmModal.vue";
import CsvImportResultModal from "../CsvImportResultModal.vue";

const props = withDefaults(defineProps<{ active?: boolean }>(), { active: false });

const { t } = useI18n();

const readonly = isSectionReadonly("system");

// CSV 导入导出逻辑与资源管理各子页共用
const { setImportFileInput, importing, importResultVisible, importResults, exporting, triggerImportCsv, handleImportFile, exportCsvData } = useCsvTransfer();

const exportType = ref("all");

async function downloadTemplate(): Promise<void> {
  const result = await downloadImportTemplate();
  if (!result.success) {
    showErrorWithDetail(t("import_export.download_template_failed"), result.message);
    return;
  }
  downloadBlobResult(result, "template.zip");
}

async function exportDatabase(): Promise<void> {
  const result = await downloadDatabaseExport();
  if (!result.success) {
    showErrorWithDetail(t("import_export.export_db_failed"), result.message);
    return;
  }
  downloadBlobResult(result, `foims_backup_${new Date().toISOString().slice(0, 10)}.sql`);
  showToast(t("import_export.export_db_success"), "success");
}

// 恢复暂存：（备份导出的 JSON 载荷 + 原文件名）二次确认后提交
const configFileInput = ref<HTMLInputElement | null>(null);
const backingUp = ref(false);
const restoring = ref(false);
const restoreCandidate = ref<{ name: string; config: unknown } | null>(null);

async function backupConfigFile(): Promise<void> {
  if (backingUp.value) {
    return;
  }
  backingUp.value = true;
  try {
    // 端点以 application/json + attachment 下发，client 层已按附件归一为 Blob
    const result = await backupSystemConfig();
    if (!result.success) {
      showErrorWithDetail(t("import_export.backup_failed"), result.message);
      return;
    }
    downloadBlobResult(result, `foims_config_backup_${new Date().toISOString().slice(0, 10)}.json`);
    showToast(t("import_export.backup_success"), "success");
  } finally {
    backingUp.value = false;
  }
}

function triggerRestoreConfig(): void {
  const input = configFileInput.value;
  if (!input) {
    return;
  }
  // 清空上次选择，保证重复选择同一文件也触发 change
  input.value = "";
  input.click();
}

async function handleRestoreFile(event: Event): Promise<void> {
  // 模板 change 事件目标恒为文件输入框（边界断言）
  const input = event.target as HTMLInputElement;
  const file = input.files?.[0];
  if (!file || restoring.value) {
    return;
  }
  // 服务端备份产物为 JSON，仅接受 .json 文件
  if (!file.name.toLowerCase().endsWith(".json")) {
    showToast(t("import_export.invalid_file_type"), "error");
    return;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(await file.text());
  } catch {
    showToast(t("import_export.config_invalid"), "error");
    return;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    showToast(t("import_export.config_invalid"), "error");
    return;
  }
  restoreCandidate.value = { name: file.name, config: parsed };
}

async function confirmRestoreConfig(): Promise<void> {
  const candidate = restoreCandidate.value;
  restoreCandidate.value = null;
  if (!candidate || restoring.value) {
    return;
  }
  restoring.value = true;
  try {
    // 后端以整体 Config 为载荷：字段校验与脱敏值还原均由服务端完成
    const result = await restoreSystemConfig(candidate.config);
    if (!result.success) {
      showErrorWithDetail(t("import_export.restore_failed"), result.message);
      return;
    }
    showToast(t("import_export.restore_success"), "success");
    showToast(t("system.config_saved_restart_needed"), "warning");
  } finally {
    restoring.value = false;
  }
}
</script>

<template>
  <div class="tab-content" :class="{ active: props.active }">
    <div class="system-config-section">
      <AgentServiceCard :active="props.active" />
      <SnmpTrapCard :active="props.active" />

      <!-- 导入导出：四个功能组改为四张卡片，复用日志统计的网格与卡片样式 -->
      <SystemSectionCard icon="resources" :title="t('data-management.data_management')">
        <div class="logs-stats-grid data-manage-cards">
          <div class="log-stat-card">
            <div class="log-stat-title">{{ t("data-management.csv_import") }}</div>
            <div v-if="!readonly" class="data-manage-card-actions">
              <button type="button" class="btn btn-secondary btn-sm" @click="downloadTemplate">
                {{ t("data-management.download_template") }}
              </button>
              <button type="button" class="btn btn-primary btn-sm" :disabled="importing" @click="triggerImportCsv">
                {{ t("data-management.import_csv") }}
              </button>
            </div>
          </div>
          <div class="log-stat-card">
            <div class="log-stat-title">{{ t("data-management.csv_export") }}</div>
            <div v-if="!readonly" class="data-manage-card-actions">
              <select id="export-type" v-model="exportType" class="form-control" :aria-label="t('data-management.export_module')">
                <option value="all">{{ t("data-management.module_all") }}</option>
                <option value="organization">{{ t("data-management.module_organization") }}</option>
                <option value="network">{{ t("data-management.module_network") }}</option>
                <option value="room">{{ t("data-management.module_room") }}</option>
                <option value="cabinet">{{ t("data-management.module_cabinet") }}</option>
                <option value="device">{{ t("data-management.module_device") }}</option>
                <option value="cable-link">{{ t("data-management.module_cable_link") }}</option>
                <option value="visualization">{{ t("data-management.module_visualization") }}</option>
              </select>
              <button type="button" class="btn btn-primary btn-sm" :disabled="exporting" @click="exportCsvData(exportType)">
                {{ t("data-management.export_csv") }}
              </button>
            </div>
          </div>
          <div class="log-stat-card">
            <div class="log-stat-title">{{ t("data-management.db_export") }}</div>
            <div v-if="!readonly" class="data-manage-card-actions">
              <button type="button" class="btn btn-primary btn-sm" @click="exportDatabase">
                {{ t("data-management.export_database") }}
              </button>
            </div>
          </div>
          <div class="log-stat-card">
            <div class="log-stat-title">{{ t("data-management.config_file") }}</div>
            <div v-if="!readonly" class="data-manage-card-actions">
              <button type="button" class="btn btn-primary btn-sm" :disabled="backingUp" @click="backupConfigFile">
                {{ t("data-management.config_backup") }}
              </button>
              <button type="button" class="btn btn-secondary btn-sm" :disabled="restoring" @click="triggerRestoreConfig">
                {{ t("data-management.config_restore") }}
              </button>
            </div>
          </div>
        </div>
        <!-- 隐藏文件选择框：导入/恢复按钮触发点击 -->
        <input :ref="setImportFileInput" type="file" accept=".zip,.csv" hidden @change="handleImportFile">
        <input ref="configFileInput" type="file" accept=".json,application/json" hidden @change="handleRestoreFile">
      </SystemSectionCard>

      <LogsManagementCard :active="props.active" />
    </div>

    <CsvImportResultModal :open="importResultVisible" :results="importResults" @close="importResultVisible = false" />

    <!-- 恢复配置：覆盖磁盘配置属破坏性操作，二次确认后提交 -->
    <ConfirmModal
      v-if="restoreCandidate"
      :title="t('data-management.config_restore')"
      :message="t('data-management.config_restore_confirm', { name: restoreCandidate.name })"
      danger
      @confirm="confirmRestoreConfig"
      @cancel="restoreCandidate = null"
    />
  </div>
</template>
