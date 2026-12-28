/**
 * 定时任务名称展示。
 *
 * 内置任务的名称是稳定身份 `system_<task_type>`（后端 task_catalog::system_task_seeds
 * 固定播种，不允许修改），按任务类型词条翻译；用户任务名称是自由文本，原样返回。
 * 执行日志只带 task_name、没有 is_system 标记，因此这里按名称前缀判断。
 */
import { i18n } from "../i18n/index";

const SYSTEM_TASK_NAME_PREFIX = "system_";

export function taskDisplayName(name: string): string {
  if (!name.startsWith(SYSTEM_TASK_NAME_PREFIX)) {
    return name;
  }
  const key = `scheduled_tasks.task_types.${name.slice(SYSTEM_TASK_NAME_PREFIX.length)}`;
  const translated = i18n.global.t(key);
  return translated === key ? name : translated;
}
