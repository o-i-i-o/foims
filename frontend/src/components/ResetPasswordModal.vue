<script setup lang="ts">
/** 邮件重置密码：从登录页 URL 读取令牌，成功后清理令牌并返回登录。 */
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import { apiPost } from "../api/client";
import type { ResetPasswordRequest } from "../types/api/generated/ResetPasswordRequest";

const props = defineProps<{ token: string }>();
const emit = defineEmits<{ close: []; succeeded: [] }>();
const { t } = useI18n();

const newPassword = ref("");
const confirmPassword = ref("");
const errorMessage = ref("");
const successMessage = ref("");
const submitting = ref(false);

async function handleSubmit(): Promise<void> {
  errorMessage.value = "";
  successMessage.value = "";
  if (newPassword.value.length < 8) {
    errorMessage.value = t("login.reset_password_min_length");
    return;
  }
  if (newPassword.value !== confirmPassword.value) {
    errorMessage.value = t("login.reset_password_mismatch");
    return;
  }
  submitting.value = true;
  const payload: ResetPasswordRequest = {
    token: props.token,
    new_password: newPassword.value
  };
  const result = await apiPost<unknown, ResetPasswordRequest>("/api/auth/reset-password", payload);
  submitting.value = false;
  if (!result.success) {
    errorMessage.value = result.message || t("login.reset_password_failed");
    return;
  }
  successMessage.value = t("login.reset_password_done");
  window.setTimeout(() => emit("succeeded"), 1200);
}
</script>

<template>
  <div class="login-modal active" role="dialog" aria-modal="true" :aria-label="t('login.reset_password_title')">
    <div class="login-modal-content">
      <header class="login-modal-header">
        <h3 class="login-modal-title">{{ t("login.reset_password_title") }}</h3>
        <button type="button" class="close" :aria-label="t('common.cancel')" @click="emit('close')">&times;</button>
      </header>
      <div class="login-modal-body">
        <form id="reset-password-form" @submit.prevent="handleSubmit">
          <div class="login-form-group">
            <label for="reset-new-password">{{ t("login.new_password_label") }}</label>
            <input
              id="reset-new-password"
              v-model="newPassword"
              type="password"
              autocomplete="new-password"
              required
              minlength="8"
            >
          </div>
          <div class="login-form-group">
            <label for="reset-confirm-password">{{ t("login.confirm_password_label") }}</label>
            <input
              id="reset-confirm-password"
              v-model="confirmPassword"
              type="password"
              autocomplete="new-password"
              required
              minlength="8"
            >
          </div>
          <div class="login-error-message" :class="{ show: errorMessage !== '' }" role="alert">
            {{ errorMessage }}
          </div>
          <div class="login-success-message" :class="{ show: successMessage !== '' }" role="status">
            {{ successMessage }}
          </div>
        </form>
      </div>
      <footer class="login-modal-footer">
        <button type="submit" class="login-btn-primary" form="reset-password-form" :disabled="submitting">
          {{ submitting ? t("login.saving") : t("login.reset_password_submit") }}
        </button>
      </footer>
    </div>
  </div>
</template>
