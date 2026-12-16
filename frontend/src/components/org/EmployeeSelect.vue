<script setup lang="ts">
/**
 * 管理人远程搜索下拉：按组织过滤，关键词查询服务端分页。
 * 已选员工不在当前结果页时，通过 /employees/{id} 单独回显，避免静默丢失。
 */
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useQuery } from "@tanstack/vue-query";
import { apiGet } from "../../api/client";
import type { Paged } from "../../types/api";
import type { Employee } from "../../types/api/generated/Employee";

const props = withDefaults(
  defineProps<{
    orgId: string;
    modelValue: string;
    disabled?: boolean;
    ariaLabel?: string;
    id?: string;
  }>(),
  { disabled: false, ariaLabel: "", id: undefined }
);

const emit = defineEmits<{ "update:modelValue": [value: string] }>();
const { t } = useI18n();
const keyword = ref("");
const debouncedKeyword = ref("");
let debounceTimer: ReturnType<typeof setTimeout> | null = null;

watch(keyword, (value) => {
  if (debounceTimer !== null) {
    clearTimeout(debounceTimer);
  }
  debounceTimer = setTimeout(() => {
    debouncedKeyword.value = value.trim();
  }, 300);
});

watch(
  () => props.orgId,
  () => {
    keyword.value = "";
    debouncedKeyword.value = "";
  }
);

const employeesQuery = useQuery({
  queryKey: computed(() => ["employee-options", props.orgId, debouncedKeyword.value]),
  enabled: computed(() => Boolean(props.orgId)),
  queryFn: async ({ signal }): Promise<Paged<Employee>> => {
    const params = new URLSearchParams({ page: "1", page_size: "50" });
    if (props.orgId) {
      params.set("org_id", props.orgId);
    }
    if (debouncedKeyword.value) {
      params.set("search", debouncedKeyword.value);
    }
    const result = await apiGet<Paged<Employee>>(`/api/resources/employees?${params}`, { signal });
    if (!result.success || !result.data) {
      throw new Error(result.message || t("employee.load_failed"));
    }
    return result.data;
  }
});

const selectedEnabled = computed(() => {
  if (!props.modelValue) {
    return false;
  }
  return !(employeesQuery.data.value?.items ?? []).some(
    (employee) => employee.id === props.modelValue
  );
});

const selectedQuery = useQuery({
  queryKey: computed(() => ["employee-option-selected", props.modelValue]),
  enabled: selectedEnabled,
  queryFn: async (): Promise<Employee | null> => {
    const result = await apiGet<Employee>(`/api/resources/employees/${props.modelValue}`);
    if (!result.success) {
      return null;
    }
    return result.data;
  }
});

const options = computed<Employee[]>(() => {
  const list = employeesQuery.data.value?.items ?? [];
  const selected = selectedQuery.data.value;
  if (!selected || !props.modelValue || list.some((employee) => employee.id === selected.id)) {
    return list;
  }
  // 组织切换后旧选中值应由父组件清空；这里不跨组织回显错误员工。
  if (selected.org_id !== props.orgId) {
    return list;
  }
  return [selected, ...list];
});

function onChange(event: Event): void {
  const target = event.target;
  if (target instanceof HTMLSelectElement) {
    emit("update:modelValue", target.value);
  }
}

onBeforeUnmount(() => {
  if (debounceTimer !== null) {
    clearTimeout(debounceTimer);
  }
});
</script>

<template>
  <div class="employee-select">
    <input
      v-model="keyword"
      class="form-control employee-select-search"
      type="search"
      :placeholder="t('employee.search_manager_placeholder')"
      :aria-label="t('employee.search_manager_placeholder')"
      autocomplete="off"
    >
    <select
      :id="id"
      :value="modelValue"
      :disabled="disabled || !orgId"
      :aria-label="ariaLabel || t('workstation.manager')"
      autocomplete="off"
      @change="onChange"
    >
      <option value="">{{ t("workstation.manager_unset") }}</option>
      <option v-for="employee in options" :key="employee.id" :value="employee.id">
        {{ employee.name }}
      </option>
    </select>
    <small v-if="(employeesQuery.data.value?.total ?? 0) > (employeesQuery.data.value?.items.length ?? 0)" class="form-hint">
      {{ t("employee.search_refine_hint", {
        total: employeesQuery.data.value?.total ?? 0,
        shown: employeesQuery.data.value?.items.length ?? 0
      }) }}
    </small>
  </div>
</template>

<style scoped>
.employee-select-search {
  margin-bottom: 4px;
}
</style>
