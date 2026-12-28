<script setup lang="ts">
/**
 * 密码策略弹窗：从用户管理页头打开，配置最小长度、历史次数与复杂度要求。
 * 原「安全」页签的等保密码策略卡片整体迁入此弹窗，接口与查询键保持不变。
 */
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery } from "@tanstack/vue-query";
import { getPasswordPolicy, updatePasswordPolicy } from "../../api/system";
import { useAuthStore } from "../../stores/auth";
import { showToast } from "../../composables/useToast";
import ModalShell from "../ModalShell.vue";
import type { PasswordPolicy } from "../../types/api/generated/PasswordPolicy";

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();

const auth = useAuthStore();
// 与 PUT /api/system/password-policy 的 SecAdminUser 完全一致。
const readonly = computed(() => auth.role !== "admin" && auth.role !== "secadmin");

const policyQuery = useQuery({
  queryKey: ["password-policy"],
  queryFn: async () => {
    const result = await getPasswordPolicy();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  }
});

const minLength = ref("8");
const historyCount = ref("5");
const requireUpper = ref(true);
const requireLower = ref(true);
const requireDigit = ref(true);
const requireSpecial = ref(false);

watch(
  () => policyQuery.data.value,
  (policy) => {
    if (!policy) {
      return;
    }
    minLength.value = String(policy.min_length ?? 8);
    historyCount.value = String(policy.history_count ?? 5);
    requireUpper.value = Boolean(policy.require_upper);
    requireLower.value = Boolean(policy.require_lower);
    requireDigit.value = Boolean(policy.require_digit);
    requireSpecial.value = Boolean(policy.require_special);
  },
  { immediate: true }
);

const saving = ref(false);

async function save(): Promise<void> {
  if (saving.value || readonly.value) {
    return;
  }
  saving.value = true;
  try {
    const payload: PasswordPolicy = {
      min_length: Number.parseInt(minLength.value, 10) || 8,
      history_count: Number.parseInt(historyCount.value, 10) || 0,
      require_upper: requireUpper.value,
      require_lower: requireLower.value,
      require_digit: requireDigit.value,
      require_special: requireSpecial.value
    };
    const result = await updatePasswordPolicy(payload);
    showToast(result.message, result.success ? "success" : "error");
    if (result.success) {
      emit("close");
    }
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <ModalShell :title="t('config.password_policy')" @close="emit('close')">
    <p class="form-hint">{{ t("config.password_policy_hint") }}</p>
    <div class="form-row">
      <div class="form-group">
        <label for="password-policy-min-length">{{ t("config.password_min_length") }}</label>
        <input id="password-policy-min-length" v-model="minLength" type="number" min="8" max="128" :disabled="readonly">
      </div>
      <div class="form-group">
        <label for="password-policy-history">{{ t("config.password_history") }}</label>
        <input id="password-policy-history" v-model="historyCount" type="number" min="0" max="24" :disabled="readonly">
      </div>
    </div>
    <div class="form-row">
      <div class="form-group">
        <label class="form-switch">
          <span>{{ t("config.password_require_upper") }}</span>
          <input v-model="requireUpper" type="checkbox" :disabled="readonly">
        </label>
      </div>
      <div class="form-group">
        <label class="form-switch">
          <span>{{ t("config.password_require_lower") }}</span>
          <input v-model="requireLower" type="checkbox" :disabled="readonly">
        </label>
      </div>
      <div class="form-group">
        <label class="form-switch">
          <span>{{ t("config.password_require_digit") }}</span>
          <input v-model="requireDigit" type="checkbox" :disabled="readonly">
        </label>
      </div>
      <div class="form-group">
        <label class="form-switch">
          <span>{{ t("config.password_require_special") }}</span>
          <input v-model="requireSpecial" type="checkbox" :disabled="readonly">
        </label>
      </div>
    </div>
    <template #footer>
      <button v-if="!readonly" type="button" class="btn btn-primary" :disabled="saving" @click="save">
        {{ t("common.save") }}
      </button>
    </template>
  </ModalShell>
</template>
