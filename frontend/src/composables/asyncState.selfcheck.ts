/**
 * Task 9 异步状态自检：node --experimental-strip-types --import
 * ./scripts/ts-resolve-hook.mjs src/composables/asyncState.selfcheck.ts
 * 不依赖测试框架；脚本不被应用入口引用，也不参与产物打包。
 */
import { nextTick, ref } from "vue";
import { useDirtyDraft } from "./useDirtyDraft";
import { noteSseOpen, recoverFatalSse, sseRetryDelay } from "../utils/sseRecovery";

// usePagedList 间接加载 API client，后者在模块注册时监听 window。
globalThis.window = {
  addEventListener() {},
  setTimeout,
  clearTimeout
} as unknown as Window & typeof globalThis;
const { fetchAllPagedItems } = await import("./usePagedList");

let failures = 0;

function check(name: string, fn: () => void | Promise<void>): Promise<void> {
  return Promise.resolve()
    .then(fn)
    .then(() => console.log(`  ok  ${name}`))
    .catch((error: unknown) => {
      failures += 1;
      console.error(`FAIL  ${name}: ${error instanceof Error ? error.message : String(error)}`);
    });
}

function equal<T>(actual: T, expected: T, what: string): void {
  if (actual !== expected) {
    throw new Error(`${what}：期望 ${String(expected)}，实际 ${String(actual)}`);
  }
}

await check("仅首次/保存后水合，编辑后不被轮询覆盖", async () => {
  const data = ref<{ value: string } | null>({ value: "initial" });
  const input = ref("");
  const draft = useDirtyDraft({
    data,
    isSuccess: ref(true),
    inputs: [input],
    hydrate: (value) => {
      input.value = value.value;
    }
  });
  equal(input.value, "initial", "首次水合");
  equal(draft.canSave.value, true, "缓存同步水合后可保存");

  data.value = { value: "background" };
  await nextTick();
  equal(input.value, "initial", "普通后台刷新不重置表单");

  input.value = "draft";
  data.value = { value: "poll" };
  await nextTick();
  equal(input.value, "draft", "已编辑时保留草稿");
});

await check("保存期间产生的新编辑不会被一次 markSaved 解除保护", async () => {
  const data = ref<{ value: string } | null>({ value: "initial" });
  const input = ref("");
  const draft = useDirtyDraft({
    data,
    isSuccess: ref(true),
    inputs: [input],
    hydrate: (value) => {
      input.value = value.value;
    }
  });
  input.value = "saving";
  const submittedRevision = draft.revision.value;
  input.value = "new-edit";
  draft.markSaved(submittedRevision);
  data.value = { value: "server" };
  await nextTick();
  equal(input.value, "new-edit", "保存期间的新输入仍受保护");

  data.value = { value: "latest" };
  draft.markSaved(draft.revision.value);
  await nextTick();
  equal(input.value, "latest", "无新编辑的保存成功后重新水合");
});

await check("查询未成功或载荷不完整时禁止保存", () => {
  const input = ref("");
  const failed = useDirtyDraft({
    data: ref<{ value: string } | null>(null),
    isSuccess: ref(false),
    inputs: [input],
    hydrate: () => true
  });
  equal(failed.canSave.value, false, "未水合不可保存");

  const incomplete = useDirtyDraft({
    data: ref<{ value: string } | null>({ value: "x" }),
    isSuccess: ref(true),
    inputs: [input],
    hydrate: () => false
  });
  equal(incomplete.canSave.value, false, "不完整载荷不可保存");
});

await check("分页聚合按 total_pages 取第二页并识别上限截断", async () => {
  const originalFetch = globalThis.fetch;
  const urls: string[] = [];
  try {
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = new URL(String(input), "http://localhost");
      urls.push(url.pathname + url.search);
      const page = Number(url.searchParams.get("page"));
      const first = page === 1;
      const total = first ? 1001 : 1001;
      const items = Array.from({ length: first ? 1000 : 1 }, (_, index) =>
        first ? index : 1000
      );
      return new Response(
        JSON.stringify({
          success: true,
          message: "ok",
          data: { items, total, page, page_size: 1000, total_pages: 2 }
        }),
        { status: 200, headers: { "Content-Type": "application/json" } }
      );
    }) as typeof fetch;

    const result = await fetchAllPagedItems<number>("/api/test", {});
    equal(result.items.length, 1001, "两页条目数");
    equal(result.truncated, false, "已到 total_pages 不截断");
    equal(urls.length, 2, "逐页请求两次");
    equal(urls[1]?.includes("page=2"), true, "第二页 URL");

    urls.length = 0;
    const truncated = await fetchAllPagedItems<number>("/api/test", { maxPages: 1 });
    equal(truncated.truncated, true, "达到 maxPages 标记不完整");
    equal(urls.length, 1, "不越过 maxPages");
  } finally {
    globalThis.fetch = originalFetch;
  }
});

equal(sseRetryDelay(1), 1_000, "首次退避");
equal(sseRetryDelay(3), 4_000, "指数退避");
equal(sseRetryDelay(99), 30_000, "退避封顶");

await check("同一致命连接只刷新一次，成功后重建", async () => {
  const originalWindow = globalThis.window;
  globalThis.window = {
    setTimeout,
    clearTimeout
  } as unknown as Window & typeof globalThis;
  try {
    const key = {};
    const source = { readyState: 2 } as EventSource;
    let refreshes = 0;
    let reconnects = 0;
    recoverFatalSse(
      key,
      source,
      () => {
        reconnects += 1;
      },
      () => true,
      async () => {
        refreshes += 1;
        return true;
      }
    );
    recoverFatalSse(key, source, () => {}, () => true, async () => {
      refreshes += 1;
      return true;
    });
    await Promise.resolve();
    await Promise.resolve();
    equal(refreshes, 1, "refresh 单飞");
    equal(reconnects, 1, "成功后只重建一次");
    noteSseOpen(key);
  } finally {
    globalThis.window = originalWindow;
  }
});

if (failures > 0) {
  throw new Error(`${failures} 项自检失败`);
}
console.log("Task 9 异步状态自检通过");
