<script setup lang="ts">
/**
 * 证书导入弹窗：用途下拉（nginx / agent）+ 证书与私钥必选。
 * 附带 CA 会替换站点签发 CA 并删除旧 CA 私钥，提交前单独确认。
 */
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import { useQueryClient } from "@tanstack/vue-query";
import { importCertificate } from "../../api/system";
import { showToast } from "../../composables/useToast";
import type { CertPurpose } from "../../types/api/generated/CertPurpose";
import ModalShell from "../ModalShell.vue";
import ConfirmModal from "../ConfirmModal.vue";

const emit = defineEmits<{ close: []; saved: [] }>();

const { t } = useI18n();
const queryClient = useQueryClient();

const purpose = ref<CertPurpose>("nginx");
const certInput = ref<HTMLInputElement | null>(null);
const keyInput = ref<HTMLInputElement | null>(null);
const caInput = ref<HTMLInputElement | null>(null);
const saving = ref(false);
const showCaConfirm = ref(false);

/** 未选择 CA 时直接导入；选择 CA 时必须确认覆盖站点签发 CA 的后果。 */
function requestSubmit(): void {
  if (saving.value) {
    return;
  }
  const certFile = certInput.value?.files?.[0];
  const keyFile = keyInput.value?.files?.[0];
  if (!certFile || !keyFile) {
    showToast(t("cert.file_required"), "warning");
    return;
  }
  if (caInput.value?.files?.[0]) {
    showCaConfirm.value = true;
    return;
  }
  void handleSubmit();
}

function confirmCaImport(): void {
  showCaConfirm.value = false;
  void handleSubmit();
}

async function handleSubmit(): Promise<void> {
  if (saving.value) {
    return;
  }
  const certFile = certInput.value?.files?.[0];
  const keyFile = keyInput.value?.files?.[0];
  if (!certFile || !keyFile) {
    showToast(t("cert.file_required"), "warning");
    return;
  }
  const fd = new FormData();
  fd.append("purpose", purpose.value);
  fd.append("cert", certFile);
  fd.append("key", keyFile);
  const caFile = caInput.value?.files?.[0];
  if (caFile) {
    fd.append("ca", caFile);
  }

  saving.value = true;
  try {
    const result = await importCertificate(fd);
    if (result.success) {
      showToast(result.message, "success");
      queryClient.invalidateQueries({ queryKey: ["certificates"] });
      emit("saved");
      emit("close");
    } else {
      showToast(result.message, "error");
    }
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <ModalShell size="sm" @close="emit('close')">
    <template #title>{{ t("cert.import_title") }}</template>
    <form @submit.prevent="requestSubmit">
      <div class="form-group">
        <label for="cert-import-purpose">{{ t("cert.purpose") }}<span class="required">*</span></label>
        <select id="cert-import-purpose" v-model="purpose" required>
          <option value="nginx">{{ t("cert.purpose_nginx") }}</option>
          <option value="agent">{{ t("cert.purpose_agent") }}</option>
        </select>
      </div>
      <div class="form-group">
        <label for="cert-file">{{ t("cert.cert_file") }}<span class="required">*</span></label>
        <input id="cert-file" ref="certInput" type="file" accept=".pem,.crt" required>
      </div>
      <div class="form-group">
        <label for="key-file">{{ t("cert.key_file") }}<span class="required">*</span></label>
        <input id="key-file" ref="keyInput" type="file" accept=".pem,.key" required>
      </div>
      <div class="form-group">
        <label for="cert-ca-file">{{ t("cert.ca_file") }}</label>
        <input id="cert-ca-file" ref="caInput" type="file" accept=".pem,.crt,.cer">
        <small class="form-hint">{{ t("cert.ca_replace_warning") }}</small>
      </div>
    </form>
    <template #footer>
      <button type="button" class="btn-primary" :disabled="saving" @click="requestSubmit">
        {{ t("cert.import") }}
      </button>
    </template>
    <ConfirmModal
      v-if="showCaConfirm"
      danger
      :title="t('cert.ca_import_confirm_title')"
      :message="t('cert.ca_import_confirm_message')"
      @confirm="confirmCaImport"
      @cancel="showCaConfirm = false"
    />
  </ModalShell>
</template>
