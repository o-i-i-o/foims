/**
 * 表单草稿水合与脏标记：首次有数据时回填；用户编辑后，后台轮询/聚焦刷新
 * 返回的新数据不得覆盖未保存输入。保存成功调用 markSaved，使下一次查询
 * 数据重新水合。只跟踪传入的输入源，不接管提交与校验。
 */
import { computed, ref, watch, type Ref, type WatchSource } from "vue";

interface DirtyDraftOptions<T> {
  /** 查询数据；缓存命中时 setup 阶段即可同步取得 */
  data: Ref<T | null | undefined>;
  /** 查询是否成功；失败且从未水合时禁止保存 */
  isSuccess: Ref<boolean>;
  /** 需要防止后台刷新覆盖的表单输入源 */
  inputs: WatchSource<unknown>[];
  /** 将服务端数据写入表单；返回 false 表示载荷不完整，不算水合成功 */
  hydrate: (data: T) => boolean | void;
}

export function useDirtyDraft<T>(options: DirtyDraftOptions<T>) {
  const hydrated = ref(false);
  const revision = ref(0);
  let dirty = false;
  let applying = false;

  watch(
    options.inputs,
    () => {
      // 水合赋值本身不能把表单标记为已编辑；sync 保证连续赋值期间也不会误判。
      if (!applying && hydrated.value) {
        dirty = true;
        revision.value += 1;
      }
    },
    { deep: true, flush: "sync" }
  );

  watch(
    options.data,
    (value) => {
      if (value === undefined || value === null || dirty) {
        return;
      }
      // 首次加载由 watch 水合；后续只在保存成功后由 markSaved 主动水合。
      if (hydrated.value) {
        return;
      }
      applying = true;
      try {
        if (options.hydrate(value) !== false) {
          hydrated.value = true;
        }
      } finally {
        applying = false;
      }
    },
    { immediate: true }
  );

  /**
   * 保存并 refetch 成功后调用：把当前最新查询数据水合进表单。
   * 传入提交时 revision，若期间又有新编辑则整体跳过，保住新草稿。
   */
  function markSaved(savedRevision = revision.value): void {
    if (savedRevision !== revision.value) return;
    const value = options.data.value;
    if (value === undefined || value === null || !options.isSuccess.value) return;
    applying = true;
    try {
      if (options.hydrate(value) !== false) {
        dirty = false;
        hydrated.value = true;
      }
    } finally {
      applying = false;
    }
  }

  return {
    canSave: computed(() => options.isSuccess.value && hydrated.value),
    revision,
    markSaved
  };
}
