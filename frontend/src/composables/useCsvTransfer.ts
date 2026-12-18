/**
 * CSV 数据导入导出复用逻辑（系统-数据管理、资源管理各子页共用）：
 * 导入前前端校验文件类型/大小/真实内容（与后端校验形成双重防线），
 * 导入成功展示逐表明细并触发调用方刷新回调；按模块导出 CSV ZIP 并
 * 触发浏览器下载。
 */
import { ref, type ComponentPublicInstance } from "vue";
import { useI18n } from "vue-i18n";
import { downloadCsvExport, importCsvData, type ImportResultRow } from "../api/system";
import { downloadBlobResult } from "../utils/download";
import { showErrorWithDetail, showToast } from "./useToast";

/** 导入文件大小上限（与后端一致） */
const MAX_IMPORT_SIZE = 50 * 1024 * 1024;

export interface CsvTransferOptions {
  /** 导入成功后的附加动作（如失效当前页面数据缓存） */
  onImported?: () => void;
}

export function useCsvTransfer(options: CsvTransferOptions = {}) {
  const { t } = useI18n();

  const importFileInput = ref<HTMLInputElement | null>(null);
  const importing = ref(false);
  const importResultVisible = ref(false);
  const importResults = ref<ImportResultRow[]>([]);
  const exporting = ref(false);

  // 前端校验上传文件的真实类型：扩展名 + magic bytes（zip 为 PK 头，
  // csv 须为不含 NUL 的 UTF-8 文本）
  async function validateImportFile(file: File): Promise<boolean> {
    const name = file.name.toLowerCase();
    const isZipName = name.endsWith(".zip");
    const isCsvName = name.endsWith(".csv");
    if (!isZipName && !isCsvName) {
      showToast(t("import_export.invalid_file_type"), "error");
      return false;
    }
    if (file.size > MAX_IMPORT_SIZE) {
      showToast(t("import_export.file_too_large"), "error");
      return false;
    }
    const head = new Uint8Array(await file.slice(0, 4).arrayBuffer());
    const isZipContent = head[0] === 0x50 && head[1] === 0x4b;
    if (isZipContent !== isZipName) {
      showToast(t("import_export.invalid_file_type"), "error");
      return false;
    }
    if (isCsvName) {
      const text = await file.slice(0, 64 * 1024).text();
      if (text.includes("\u0000")) {
        showToast(t("import_export.invalid_file_type"), "error");
        return false;
      }
    }
    return true;
  }

  /** 隐藏文件输入框模板引用回调（配合 :ref，卸载时自动置空） */
  function setImportFileInput(element: Element | ComponentPublicInstance | null): void {
    importFileInput.value = element instanceof HTMLInputElement ? element : null;
  }

  function triggerImportCsv(): void {
    const input = importFileInput.value;
    if (!input) {
      return;
    }
    // 清空上次选择，保证重复选择同一文件也触发 change
    input.value = "";
    input.click();
  }

  async function handleImportFile(event: Event): Promise<void> {
    // 模板 change 事件目标恒为文件输入框（边界断言）
    const input = event.target as HTMLInputElement;
    const file = input.files?.[0];
    if (!file || importing.value) {
      return;
    }
    if (!(await validateImportFile(file))) {
      return;
    }
    importing.value = true;
    try {
      const formData = new FormData();
      formData.append("file", file);
      showToast(t("import_export.importing"), "info");
      const result = await importCsvData(formData);
      if (result.success) {
        importResults.value = result.data?.results ?? [];
        if (importResults.value.length > 0) {
          importResultVisible.value = true;
        }
        showToast(t("import_export.import_success"), "success");
        options.onImported?.();
      } else {
        showErrorWithDetail(t("import_export.import_failed"), result.message);
      }
    } finally {
      importing.value = false;
    }
  }

  async function exportCsvData(moduleType: string): Promise<void> {
    if (exporting.value) {
      return;
    }
    exporting.value = true;
    try {
      const result = await downloadCsvExport(moduleType);
      if (!result.success) {
        showErrorWithDetail(t("import_export.export_failed"), result.message);
        return;
      }
      downloadBlobResult(
        result,
        `foims-export-${moduleType}-${new Date().toISOString().slice(0, 10)}.zip`
      );
    } finally {
      exporting.value = false;
    }
  }

  return {
    setImportFileInput,
    importing,
    importResultVisible,
    importResults,
    exporting,
    triggerImportCsv,
    handleImportFile,
    exportCsvData
  };
}
