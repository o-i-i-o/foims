<script setup lang="ts">
/**
 * LLDP/CDP 链路候选面板（实施方案 §8 / 审计报告 E18）。
 *
 * 行为契约：
 * - 打开时加载待处理候选，支持按状态过滤（默认 pending）与手动重生成；
 * - 接受：写入线路台账（cable_links），端点未解析时后端拒绝并提示；
 * - 拒绝：标记 rejected，不再出现在待处理列表；
 * - 列表按置信度（high → medium → low）排序展示证据明细。
 */
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import ModalShell from "../ModalShell.vue";
import {
  acceptLinkCandidate,
  generateLinkCandidates,
  getLinkCandidates,
  rejectLinkCandidate,
  type TopologyLinkCandidate,
} from "../../api/visualization";
import { showErrorWithDetail, showToast } from "../../composables/useToast";

const emit = defineEmits<{ close: []; changed: [] }>();

const { t } = useI18n();

type StatusFilter = "pending" | "accepted" | "rejected";

const statusFilter = ref<StatusFilter>("pending");
const candidates = ref<TopologyLinkCandidate[]>([]);
const loading = ref(false);
const actingId = ref<string | null>(null);

/** 状态过滤键 → 请求参数（pending 为空参也不传，走显式键） */
async function load(): Promise<void> {
  loading.value = true;
  const result = await getLinkCandidates(statusFilter.value);
  loading.value = false;
  if (!result.success) {
    showErrorWithDetail(t("viz.candidates_load_failed"), result.message);
    return;
  }
  candidates.value = result.data ?? [];
}

async function regenerate(): Promise<void> {
  loading.value = true;
  const result = await generateLinkCandidates();
  loading.value = false;
  if (!result.success) {
    showErrorWithDetail(t("viz.candidates_generate_failed"), result.message);
    return;
  }
  const { generated, removed } = result.data ?? { generated: 0, removed: 0 };
  showToast(t("viz.candidates_generate_done", { generated, removed }), "success");
  await load();
}

async function accept(candidate: TopologyLinkCandidate): Promise<void> {
  actingId.value = candidate.id;
  const result = await acceptLinkCandidate(candidate.id);
  actingId.value = null;
  if (!result.success) {
    showErrorWithDetail(t("viz.candidate_accept_failed"), result.message);
    return;
  }
  showToast(t("viz.candidate_accept_done"), "success");
  emit("changed");
  await load();
}

async function reject(candidate: TopologyLinkCandidate): Promise<void> {
  actingId.value = candidate.id;
  const result = await rejectLinkCandidate(candidate.id);
  actingId.value = null;
  if (!result.success) {
    showErrorWithDetail(t("viz.candidate_reject_failed"), result.message);
    return;
  }
  showToast(t("viz.candidate_reject_done"), "success");
  await load();
}

/** 置信度展示文案键（viz.candidate_confidence_high/medium/low） */
function confidenceLabel(confidence: string): string {
  return t(`viz.candidate_confidence_${confidence}`);
}

/** 来源展示：LLDP / CDP */
function sourceLabel(source: string): string {
  return source.toUpperCase();
}

/** 本端设备显示名 */
function deviceLabel(candidate: TopologyLinkCandidate): string {
  return candidate.device_name || candidate.device_id;
}

/** 对端显示名：已解析设备名优先，否则显示 chassis 标识 */
function peerLabel(candidate: TopologyLinkCandidate): string {
  if (candidate.peer_device_name) {
    return candidate.peer_device_name;
  }
  return candidate.peer_chassis_id || "-";
}

const hasCandidates = computed(() => candidates.value.length > 0);

onMounted(load);
</script>

<template>
  <ModalShell :title="t('viz.candidates_title')" size="lg" @close="emit('close')">
    <div class="link-candidates-toolbar">
      <select v-model="statusFilter" class="form-control" @change="load">
        <option value="pending">{{ t("viz.candidate_status_pending") }}</option>
        <option value="accepted">{{ t("viz.candidate_status_accepted") }}</option>
        <option value="rejected">{{ t("viz.candidate_status_rejected") }}</option>
      </select>
      <button type="button" class="btn btn-info btn-sm" :disabled="loading" @click="regenerate">
        {{ t("viz.candidates_regenerate") }}
      </button>
    </div>

    <p v-if="!hasCandidates" class="topology-empty">
      {{ loading ? t("viz.candidates_loading") : t("viz.candidates_empty") }}
    </p>

    <table v-else class="topology-detail-table">
      <thead>
        <tr>
          <th>{{ t("viz.candidate_col_source") }}</th>
          <th>{{ t("viz.candidate_col_local") }}</th>
          <th>{{ t("viz.candidate_col_peer") }}</th>
          <th>{{ t("viz.candidate_col_confidence") }}</th>
          <th>{{ t("viz.candidate_col_evidence") }}</th>
          <th v-if="statusFilter === 'pending'">{{ t("viz.candidate_col_actions") }}</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="candidate in candidates" :key="candidate.id">
          <td>{{ sourceLabel(candidate.discovery_source) }}</td>
          <td>
            {{ deviceLabel(candidate) }} · {{ candidate.local_port }}
          </td>
          <td>
            {{ peerLabel(candidate) }}
            <span v-if="candidate.peer_port_id"> · {{ candidate.peer_port_id }}</span>
          </td>
          <td>{{ confidenceLabel(candidate.confidence) }}</td>
          <td>
            <code class="candidate-evidence">{{ JSON.stringify(candidate.evidence) }}</code>
          </td>
          <td v-if="statusFilter === 'pending'">
            <button
              type="button"
              class="btn btn-primary btn-sm"
              :disabled="actingId === candidate.id"
              @click="accept(candidate)"
            >
              {{ t("viz.candidate_accept") }}
            </button>
            <button
              type="button"
              class="btn btn-secondary btn-sm"
              :disabled="actingId === candidate.id"
              @click="reject(candidate)"
            >
              {{ t("viz.candidate_reject") }}
            </button>
          </td>
        </tr>
      </tbody>
    </table>
  </ModalShell>
</template>
