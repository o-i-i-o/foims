<script setup lang="ts">
/**
 * 安全页签：
 * 限流设置（共享 ["system-config"] 查询键）/ 应用层 Fail2ban。
 * 等保密码策略已迁至用户管理页头的密码策略弹窗。
 */
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery } from "@tanstack/vue-query";
import { getSystemConfig, updateSystemConfig } from "../../api/system";
import { isSectionReadonly } from "../../utils/roleCapabilities";
import { showToast } from "../../composables/useToast";
import { useDirtyDraft } from "../../composables/useDirtyDraft";
import Fail2banCard from "./Fail2banCard.vue";
import SystemSectionCard from "./SystemSectionCard.vue";

/** rate_limit 段配置（GET /api/system/config 的 rate_limit 段，后端未生成 ts-rs 类型） */
interface RateLimitSection {
  enabled?: boolean;
  ip_limit?: number;
  user_limit?: number;
  login_limit?: number;
  window_secs?: number;
  email_limit?: number;
  email_window_secs?: number;
}

/** GET/PUT /api/system/config 局部载荷（本页签仅带 rate_limit 段） */
interface RateLimitConfigPayload {
  rate_limit?: RateLimitSection | null;
}

const props = withDefaults(defineProps<{ active?: boolean }>(), { active: false });

const { t } = useI18n();

const readonly = isSectionReadonly("system");

const configQuery = useQuery({
  queryKey: ["system-config"],
  queryFn: async () => {
    const result = await getSystemConfig<RateLimitConfigPayload>();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data;
  },
  enabled: computed(() => props.active)
});

const rateEnabled = ref(true);
const rateIpLimit = ref("100");
const rateUserLimit = ref("200");
const rateLoginLimit = ref("5");
const rateWindow = ref("60");
const rateEmailLimit = ref("5");
const rateEmailWindow = ref("3600");

const rateDraft = useDirtyDraft<RateLimitConfigPayload>({
  data: configQuery.data,
  isSuccess: configQuery.isSuccess,
  inputs: [rateEnabled, rateIpLimit, rateUserLimit, rateLoginLimit, rateWindow, rateEmailLimit, rateEmailWindow],
  hydrate: (data) => {
    const rateLimit = data.rate_limit;
    if (!rateLimit) return false;
    // enabled 缺省视为开启（与后端 serde 默认值一致）
    rateEnabled.value = rateLimit.enabled !== false;
    rateIpLimit.value = String(rateLimit.ip_limit || 100);
    rateUserLimit.value = String(rateLimit.user_limit || 200);
    rateLoginLimit.value = String(rateLimit.login_limit || 5);
    rateWindow.value = String(rateLimit.window_secs || 60);
    rateEmailLimit.value = String(rateLimit.email_limit || 5);
    rateEmailWindow.value = String(rateLimit.email_window_secs || 3600);
    return true;
  }
});

const savingRateLimit = ref(false);

async function saveRateLimitConfig(): Promise<void> {
  if (savingRateLimit.value || !rateDraft.canSave.value) {
    return;
  }
  const savedRevision = rateDraft.revision.value;
  savingRateLimit.value = true;
  try {
    const payload: { rate_limit: RateLimitSection } = {
      rate_limit: {
        enabled: rateEnabled.value,
        ip_limit: Number.parseInt(rateIpLimit.value, 10) || 100,
        user_limit: Number.parseInt(rateUserLimit.value, 10) || 200,
        login_limit: Number.parseInt(rateLoginLimit.value, 10) || 5,
        window_secs: Number.parseInt(rateWindow.value, 10) || 60,
        email_limit: Number.parseInt(rateEmailLimit.value, 10) || 5,
        email_window_secs: Number.parseInt(rateEmailWindow.value, 10) || 3600
      }
    };
    const result = await updateSystemConfig(payload);
    if (result.success) {
      const refreshed = await configQuery.refetch();
      if (refreshed.isSuccess) rateDraft.markSaved(savedRevision);
      showToast(t("config.rate_limit_saved"), "success");
    } else {
      showToast(result.message || t("common.save_failed"), "error");
    }
  } finally {
    savingRateLimit.value = false;
  }
}
</script>

<template>
  <div class="tab-content" :class="{ active: props.active }">
    <div class="system-config-section">
      <!-- 限流设置 -->
      <SystemSectionCard icon="zap" :title="t('config.rate_limit_settings')">
        <template #actions>
          <div class="card-header-actions">
            <label class="form-switch" for="rate-limit-enabled">
              <span>{{ t("config.rate_limit_enabled") }}</span>
              <input id="rate-limit-enabled" v-model="rateEnabled" type="checkbox" :disabled="readonly || !rateDraft.canSave.value" :aria-label="t('config.rate_limit_enabled')">
            </label>
            <button v-if="!readonly" type="button" class="btn btn-primary btn-sm" :disabled="savingRateLimit || !rateDraft.canSave.value" @click="saveRateLimitConfig">
              {{ t("common.save") }}
            </button>
          </div>
        </template>

        <!-- 连接：普通 API 请求的 IP / 用户维度限额与统计窗口 -->
        <div class="section-title-row">
          <h3>{{ t("config.rate_limit_group_connection") }}</h3>
        </div>
        <div class="form-row">
          <div class="form-group">
            <label for="rate-limit-ip">{{ t("config.rate_limit_ip") }}</label>
            <input id="rate-limit-ip" v-model="rateIpLimit" type="number" min="1" max="10000" :disabled="readonly || !rateDraft.canSave.value" :aria-label="t('config.rate_limit_ip')">
          </div>
          <div class="form-group">
            <label for="rate-limit-user">{{ t("config.rate_limit_user") }}</label>
            <input id="rate-limit-user" v-model="rateUserLimit" type="number" min="1" max="10000" :disabled="readonly || !rateDraft.canSave.value" :aria-label="t('config.rate_limit_user')">
          </div>
          <div class="form-group">
            <label for="rate-limit-window">{{ t("config.rate_limit_window") }}</label>
            <input id="rate-limit-window" v-model="rateWindow" type="number" min="10" max="3600" :disabled="readonly || !rateDraft.canSave.value" :aria-label="t('config.rate_limit_window')">
          </div>
        </div>

        <!-- 登录：登录/验证码/改密等爆破入口的独立限额（共用上方时间窗口） -->
        <div class="section-title-row">
          <h3>{{ t("config.rate_limit_group_login") }}</h3>
        </div>
        <div class="form-row">
          <div class="form-group">
            <label for="rate-limit-login">{{ t("config.rate_limit_login") }}</label>
            <input id="rate-limit-login" v-model="rateLoginLimit" type="number" min="1" max="100" :disabled="readonly || !rateDraft.canSave.value" :aria-label="t('config.rate_limit_login')">
          </div>
        </div>

        <!-- 邮件：发码类接口的独立限额与统计窗口 -->
        <div class="section-title-row">
          <h3>{{ t("config.rate_limit_group_email") }}</h3>
        </div>
        <div class="form-row">
          <div class="form-group">
            <label for="rate-limit-email">{{ t("config.rate_limit_email") }}</label>
            <input id="rate-limit-email" v-model="rateEmailLimit" type="number" min="1" max="100" :disabled="readonly || !rateDraft.canSave.value" :aria-label="t('config.rate_limit_email')">
          </div>
          <div class="form-group">
            <label for="rate-limit-email-window">{{ t("config.rate_limit_email_window") }}</label>
            <input id="rate-limit-email-window" v-model="rateEmailWindow" type="number" min="60" max="86400" :disabled="readonly || !rateDraft.canSave.value" :aria-label="t('config.rate_limit_email_window')">
          </div>
        </div>
      </SystemSectionCard>

      <!-- 应用层 Fail2ban -->
      <Fail2banCard :active="props.active" />
    </div>
  </div>
</template>
