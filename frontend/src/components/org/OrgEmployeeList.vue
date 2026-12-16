<script setup lang="ts">
/**
 * 组织详情面板-人员列表（内联）：列出选中组织节点下的员工，支持新增/编辑/删除
 * （工位管理人的员工引用由后端自动解绑）。列表使用统一分页响应，
 * 支持姓名/电话/邮箱搜索；编辑表单复用小号弹窗；切换组织节点关闭旧状态。
 */
import { computed, reactive, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useMutation, useQueryClient } from "@tanstack/vue-query";
import { apiDelete, apiPost, apiPut } from "../../api/client";
import { showErrorWithDetail, showToast } from "../../composables/useToast";
import { usePagedList } from "../../composables/usePagedList";
import NavIcon from "../NavIcon.vue";
import Pagination from "../Pagination.vue";
import ConfirmModal from "../ConfirmModal.vue";
import ModalShell from "../ModalShell.vue";
import type { Employee } from "../../types/api/generated/Employee";
import type { EmployeeCreate } from "../../types/api/generated/EmployeeCreate";
import type { EmployeeUpdate } from "../../types/api/generated/EmployeeUpdate";

const props = withDefaults(defineProps<{
  orgId: string;
  readonly?: boolean;
}>(), { readonly: false });

const { t } = useI18n();
const queryClient = useQueryClient();

const searchInput = ref("");
const search = ref("");
let searchTimer: ReturnType<typeof setTimeout> | null = null;
watch(searchInput, (value) => {
  if (searchTimer !== null) {
    clearTimeout(searchTimer);
  }
  searchTimer = setTimeout(() => {
    search.value = value.trim();
  }, 300);
});

const list = usePagedList<Employee>({
  tag: "employees",
  defaultPageSize: 20,
  enabled: computed(() => Boolean(props.orgId)),
  extraKey: computed(() => ({ org_id: props.orgId, search: search.value })),
  buildUrl: (page, pageSize) => {
    const params = new URLSearchParams({
      page: String(page),
      page_size: String(pageSize),
      org_id: props.orgId
    });
    if (search.value) {
      params.set("search", search.value);
    }
    return `/api/resources/employees?${params}`;
  }
});

const employees = computed(() => list.items);

// 切换组织或搜索条件时回到第一页，并丢弃上一个节点的编辑/确认状态。
watch(
  () => [props.orgId, search.value],
  () => {
    list.page = 1;
    editOpen.value = false;
    deletingEmployee.value = null;
  }
);

// 角色在 /auth/me 刷新为只读后，立即关闭员工编辑/确认框。
watch(() => props.readonly, (value) => {
  if (value) {
    editOpen.value = false;
    deletingEmployee.value = null;
  }
});

function genderText(gender: string): string {
  if (gender === "male") {
    return t("employee.gender_male");
  }
  if (gender === "female") {
    return t("employee.gender_female");
  }
  return t("employee.gender_unknown");
}

/** 编辑表单状态（gender 保持 string：select v-model 会回写 string 值） */
interface EmployeeFormState {
  id: string;
  name: string;
  gender: string;
  phone: string;
  email: string;
  hireDate: string;
}

const editOpen = ref(false);
const editForm = reactive<EmployeeFormState>({
  id: "",
  name: "",
  gender: "unknown",
  phone: "",
  email: "",
  hireDate: ""
});

function openCreate(): void {
  if (props.readonly) return;
  Object.assign(editForm, { id: "", name: "", gender: "unknown", phone: "", email: "", hireDate: "" });
  editOpen.value = true;
}

function openEdit(employee: Employee): void {
  if (props.readonly) return;
  Object.assign(editForm, {
    id: employee.id,
    name: employee.name || "",
    gender: employee.gender || "unknown",
    phone: employee.phone || "",
    email: employee.email || "",
    hireDate: employee.hire_date || ""
  });
  editOpen.value = true;
}

const saveMutation = useMutation({
  mutationFn: () => {
    const body: EmployeeUpdate = {
      name: editForm.name.trim(),
      gender: editForm.gender || "unknown",
      phone: editForm.phone.trim(),
      email: editForm.email.trim(),
      hire_date: editForm.hireDate || null
    };
    if (editForm.id) {
      return apiPut<unknown, EmployeeUpdate>(`/api/resources/employees/${editForm.id}`, body);
    }
    // 新增载荷键集与编辑不同（EmployeeCreate.name 必填 string），独立构造
    const createBody: EmployeeCreate = {
      name: editForm.name.trim(),
      gender: editForm.gender || "unknown",
      phone: editForm.phone.trim(),
      email: editForm.email.trim(),
      hire_date: editForm.hireDate || null,
      org_id: props.orgId
    };
    return apiPost<unknown, EmployeeCreate>("/api/resources/employees", createBody);
  },
  onSuccess: (result) => {
    if (result.success) {
      showToast(result.message, "success");
      editOpen.value = false;
      queryClient.invalidateQueries({ queryKey: ["employees"] });
    } else {
      showErrorWithDetail(t("common.operation_failed"), result.message);
    }
  }
});

function handleSubmit(): void {
  if (props.readonly) return;
  if (!editForm.name.trim()) {
    showToast(t("employee.name_required"), "warning");
    return;
  }
  saveMutation.mutate();
}

const deletingEmployee = ref<Employee | null>(null);

const deleteMutation = useMutation({
  mutationFn: (employee: Employee) => apiDelete(`/api/resources/employees/${employee.id}`),
  onSuccess: (result) => {
    if (result.success) {
      showToast(result.message, "success");
      queryClient.invalidateQueries({ queryKey: ["employees"] });
    } else {
      showErrorWithDetail(t("common.operation_failed"), result.message);
    }
  }
});

function requestDelete(employee: Employee): void {
  if (!props.readonly) deletingEmployee.value = employee;
}

function handleDeleteConfirmed(): void {
  if (props.readonly) {
    deletingEmployee.value = null;
    return;
  }
  const employee = deletingEmployee.value;
  deletingEmployee.value = null;
  if (employee) {
    deleteMutation.mutate(employee);
  }
}

const saving = computed(() => saveMutation.isPending.value);

const editTitle = computed(() => (editForm.id ? t("employee.edit_title") : t("employee.add_title")));
</script>

<template>
  <div class="org-detail-list">
    <div class="org-employee-toolbar">
      <input
        v-model="searchInput"
        class="form-control"
        type="search"
        :placeholder="t('employee.search_placeholder')"
        :aria-label="t('employee.search_placeholder')"
      >
    </div>
    <div class="org-detail-list-body">
      <table class="data-table" :aria-label="t('employee.manager_title')">
        <thead>
          <tr>
            <th>{{ t("employee.col_name") }}</th>
            <th class="col-center">{{ t("employee.col_gender") }}</th>
            <th>{{ t("employee.col_phone") }}</th>
            <th>{{ t("employee.col_email") }}</th>
            <th class="col-center">{{ t("employee.col_hire_date") }}</th>
            <!-- 末列表头即新增入口（同 UsersTab 管理口径），行内为编辑/删除 -->
            <th class="col-center">
              <button v-if="!readonly" type="button" class="btn btn-primary btn-sm" @click="openCreate">
                {{ t("employee.add") }}
              </button>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="list.isError">
            <td colspan="6" class="table-error-cell">{{ list.errorMessage }}</td>
          </tr>
          <tr v-else-if="employees.length === 0" class="empty-row">
            <td colspan="6">{{ t("common.no_data") }}</td>
          </tr>
          <template v-else>
            <tr v-for="employee in employees" :key="employee.id">
              <td>{{ employee.name || "-" }}</td>
              <td class="col-center">{{ genderText(employee.gender) }}</td>
              <td>{{ employee.phone || "-" }}</td>
              <td>{{ employee.email || "-" }}</td>
              <td class="col-center">{{ employee.hire_date || "-" }}</td>
              <td class="col-center">
                <span v-if="!readonly" class="org-detail-actions-cell">
                  <button type="button" class="icon-btn btn-edit" :title="t('common.edit')" :aria-label="t('common.edit')" @click="openEdit(employee)">
                    <NavIcon name="edit" />
                  </button>
                  <button type="button" class="icon-btn btn-delete" :title="t('common.delete')" :aria-label="t('common.delete')" @click="requestDelete(employee)">
                    <NavIcon name="trash" />
                  </button>
                </span>
              </td>
            </tr>
          </template>
        </tbody>
      </table>
    </div>
    <Pagination
      :page="list.page"
      :total-pages="list.totalPages"
      :total="list.total"
      :page-size="list.pageSize"
      @page-change="(target) => (list.page = target)"
      @page-size-change="(size) => list.changePageSize(size)"
    />

    <ModalShell v-if="editOpen" :title="editTitle" size="md" @close="editOpen = false">
      <form @submit.prevent="handleSubmit">
        <!-- 两栏布局：每行两个字段（窄屏由 form-row auto-fit 自动回落单列） -->
        <div class="form-row">
          <div class="form-group">
            <label for="employee-edit-name">
              <span>{{ t("employee.name") }}</span><span class="required">*</span>
            </label>
            <input id="employee-edit-name" v-model="editForm.name" type="text" maxlength="50" required autocomplete="off">
          </div>
          <div class="form-group">
            <label for="employee-edit-gender">{{ t("employee.gender") }}</label>
            <select id="employee-edit-gender" v-model="editForm.gender">
              <option value="unknown">{{ t("employee.gender_unknown") }}</option>
              <option value="male">{{ t("employee.gender_male") }}</option>
              <option value="female">{{ t("employee.gender_female") }}</option>
            </select>
          </div>
        </div>
        <div class="form-row">
          <div class="form-group">
            <label for="employee-edit-phone">{{ t("employee.phone") }}</label>
            <input id="employee-edit-phone" v-model="editForm.phone" type="tel" maxlength="20" autocomplete="off">
          </div>
          <div class="form-group">
            <label for="employee-edit-email">{{ t("employee.email") }}</label>
            <input id="employee-edit-email" v-model="editForm.email" type="email" maxlength="100" autocomplete="off">
          </div>
        </div>
        <div class="form-row">
          <div class="form-group">
            <label for="employee-edit-hire-date">{{ t("employee.hire_date") }}</label>
            <input id="employee-edit-hire-date" v-model="editForm.hireDate" type="date">
          </div>
        </div>
      </form>
      <template #footer>
        <button type="button" class="btn-primary" :disabled="saving" @click="handleSubmit">
          {{ saving ? t("common.saving") : t("common.save") }}
        </button>
      </template>
    </ModalShell>

    <ConfirmModal
      v-if="deletingEmployee"
      :message="t('employee.delete_confirm', { name: deletingEmployee.name })"
      danger
      @confirm="handleDeleteConfirmed"
      @cancel="deletingEmployee = null"
    />
  </div>
</template>
