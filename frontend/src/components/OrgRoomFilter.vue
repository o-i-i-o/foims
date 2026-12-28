<script setup lang="ts">
/**
 * 组织-房间筛选组件：组织树下拉 + 可选房间下拉，供设备管理顶栏与可视化页复用。
 *
 * 组织树复用全局缓存查询；房间列表按「组织 + 房间类型」分键缓存，
 * 条件变化时自动重取。默认插槽位于组织与房间下拉之间，便于调用方插入
 * 房间类型筛选等附加控件。
 */
import { computed, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery } from "@tanstack/vue-query";
import { getOrganizationTree, getRooms } from "../api/visualization";
import { showToast } from "../composables/useToast";
import { notifyLoadFailure } from "../utils/pagedFetch";
import { queryKeys } from "../utils/queryKeys";
import { flattenOrgTree, organizationOptionLabel } from "../utils/organization";
import type { OrganizationTreeNode } from "../types/api/generated/OrganizationTreeNode";
import type { Room } from "../types/api/generated/Room";

const props = withDefaults(
  defineProps<{
    orgId: string;
    roomId?: string;
    /** 房间类型过滤（后端逗号分隔值；空串表示不过滤） */
    roomTypes?: string;
    /** 是否显示房间下拉（拓扑画布只按组织筛选） */
    showRoom?: boolean;
    /** 房间列表变化后自动选中第一间（可视化画布必须落到具体房间） */
    autoSelectFirstRoom?: boolean;
    emptyOrgLabel?: string;
    emptyRoomLabel?: string;
  }>(),
  { roomId: "", roomTypes: "", showRoom: true, autoSelectFirstRoom: false }
);

const emit = defineEmits<{
  (e: "update:orgId", value: string): void;
  (e: "update:roomId", value: string): void;
  (e: "rooms-change", rooms: Room[]): void;
  (e: "rooms-error"): void;
  (e: "org-tree-change", tree: OrganizationTreeNode[]): void;
}>();

const { t } = useI18n();

const orgTreeQuery = useQuery({
  queryKey: queryKeys.organizationsTree,
  queryFn: async (): Promise<OrganizationTreeNode[]> => {
    const result = await getOrganizationTree();
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return Array.isArray(result.data) ? result.data : [];
  }
});

const orgTree = computed<OrganizationTreeNode[]>(() => orgTreeQuery.data.value ?? []);
const orgOptions = computed(() => flattenOrgTree(orgTree.value));
const orgEmptyLabel = computed(() => props.emptyOrgLabel ?? t("organization.select_org"));
const roomEmptyLabel = computed(() => props.emptyRoomLabel ?? t("room.select_room"));

watch(
  orgTree,
  (tree) => {
    if (orgTreeQuery.isSuccess.value) {
      emit("org-tree-change", tree);
    }
  },
  { immediate: true }
);

watch(
  () => orgTreeQuery.isError.value,
  (isError) => {
    if (isError) {
      notifyLoadFailure(showToast, orgTreeQuery.error.value?.message, "获取组织树");
    }
  }
);

const roomsQuery = useQuery({
  queryKey: computed(() => [queryKeys.rooms, "picker", props.orgId, props.roomTypes]),
  enabled: computed(() => props.showRoom),
  queryFn: async (): Promise<Room[]> => {
    const result = await getRooms({
      orgId: props.orgId || null,
      roomTypes: props.roomTypes || null
    });
    if (!result.success) {
      throw new Error(result.message || t("common.load_failed"));
    }
    return result.data?.items ?? [];
  }
});

const rooms = computed<Room[]>(() => roomsQuery.data.value ?? []);

watch(
  () => props.orgId,
  (orgId, prevOrgId) => {
    if (props.showRoom && prevOrgId !== undefined && orgId !== prevOrgId && props.roomId !== "") {
      emit("update:roomId", "");
    }
  }
);

watch(
  () => roomsQuery.data.value,
  (data) => {
    if (!data) {
      return;
    }
    emit("rooms-change", data);
    if (!props.showRoom) {
      return;
    }
    if (props.autoSelectFirstRoom) {
      if (!data.some((room) => room.id === props.roomId)) {
        emit("update:roomId", data[0]?.id ?? "");
      }
    } else if (props.roomId && !data.some((room) => room.id === props.roomId)) {
      emit("update:roomId", "");
    }
  },
  { immediate: true }
);

watch(
  () => roomsQuery.isError.value,
  (isError) => {
    if (isError) {
      notifyLoadFailure(showToast, roomsQuery.error.value?.message, "获取房间列表");
      emit("rooms-change", []);
      emit("rooms-error");
    }
  }
);

function onOrgChange(event: Event): void {
  emit("update:orgId", (event.target as HTMLSelectElement).value);
}

function onRoomChange(event: Event): void {
  emit("update:roomId", (event.target as HTMLSelectElement).value);
}
</script>

<template>
  <select
    class="form-control"
    :aria-label="t('organization.filter_label')"
    :value="props.orgId"
    @change="onOrgChange"
  >
    <option value="">{{ orgEmptyLabel }}</option>
    <option v-for="org in orgOptions" :key="org.id" :value="org.id">
      {{ organizationOptionLabel(org) }}
    </option>
  </select>
  <slot />
  <select
    v-if="props.showRoom"
    class="form-control"
    :aria-label="t('room.select_room')"
    :value="props.roomId"
    @change="onRoomChange"
  >
    <option value="">{{ roomEmptyLabel }}</option>
    <option v-for="room in rooms" :key="room.id" :value="room.id">
      {{ room.name }}
    </option>
  </select>
</template>
