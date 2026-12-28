/**
 * EventSource 致命关闭恢复：浏览器对 CONNECTING 网络错误会自动重连，
 * 只有 CLOSED（例如 401）需要主动刷新后重建。退避状态挂在长期存在的
 * 流/通道对象上，而不是一次性 EventSource 上，避免重建后计数被重置。
 * refresh 由调用方注入 client.refreshToken（其内部跨标签单飞）。
 */

const FIRST_RETRY_DELAY_MS = 1_000;
const MAX_RETRY_DELAY_MS = 30_000;

interface RecoveryState {
  /** 新旧连接可能在 refresh 途中交替；按 source 去重，不能互相吞掉错误。 */
  running: Set<EventSource>;
  failures: number;
  timer: number | undefined;
}

const states = new WeakMap<object, RecoveryState>();

/** 指数退避并封顶，避免刷新/鉴权持续失败时形成紧凑重连循环。 */
export function sseRetryDelay(failures: number): number {
  const exponent = Math.max(0, Math.min(5, failures - 1));
  return Math.min(MAX_RETRY_DELAY_MS, FIRST_RETRY_DELAY_MS * 2 ** exponent);
}

function getState(key: object): RecoveryState {
  let state = states.get(key);
  if (!state) {
    state = { running: new Set(), failures: 0, timer: undefined };
    states.set(key, state);
  }
  return state;
}

/** 连接真正建立后清除连续失败计数；浏览器自动重连成功时也取消待执行恢复。 */
export function noteSseOpen(key: object): void {
  const state = getState(key);
  state.failures = 0;
  if (state.timer !== undefined) {
    window.clearTimeout(state.timer);
    state.timer = undefined;
  }
}

/** 主动关闭/替换连接时取消旧定时器；连续失败计数保留给新连接退避。 */
export function cancelSseRecovery(key: object): void {
  const state = states.get(key);
  if (!state?.timer) return;
  window.clearTimeout(state.timer);
  state.timer = undefined;
}

export function recoverFatalSse(
  key: object,
  source: EventSource,
  reconnect: () => void,
  isCurrent: () => boolean,
  refresh: () => Promise<boolean>
): void {
  // EventSource.CLOSED = 2；CONNECTING 交给浏览器原生重连。
  if (source.readyState !== 2 || !isCurrent()) {
    return;
  }
  const state = getState(key);
  if (state.running.has(source) || state.timer !== undefined) {
    return;
  }

  const schedule = (): void => {
    if (!isCurrent() || state.timer !== undefined) return;
    state.timer = window.setTimeout(() => {
      state.timer = undefined;
      void run();
    }, sseRetryDelay(state.failures));
  };

  const run = async (): Promise<void> => {
    if (!isCurrent() || source.readyState !== 2) return;
    state.running.add(source);
    // 刷新期间就计数：刷新成功的全局事件可能已先重建连接，新连接需继承退避。
    state.failures += 1;
    let refreshed = false;
    try {
      refreshed = await refresh();
    } finally {
      state.running.delete(source);
    }
    // 旧实例不得操作已被会话恢复事件/设备签名切换替换的新连接。
    if (!isCurrent() || source.readyState !== 2) return;
    if (refreshed) {
      reconnect();
      return;
    }
    schedule();
  };

  if (state.failures > 0) {
    schedule();
  } else {
    void run();
  }
}
