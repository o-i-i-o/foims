//! 删除预检依赖树：删除资源前的关联资源预检响应结构，
//! 供 `foims-resource` 与 `foims-organization` 的 dependencies 端点复用。

use serde::Serialize;
use ts_rs::TS;

/// 明细条数上限：依赖树只抽样展示前 N 条，总量由 `count` 表达，
/// 避免大资源（如挂载上百机柜的房间）一次性渲染整棵子树。
pub const DEPENDENCY_ITEM_LIMIT: i64 = 10;

/// 依赖树节点：一类关联资源（类型标识 + 总数 + 明细抽样）。
#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct DependencyNode {
    /// 资源类型标识（如 `cabinet`），前端按 key 做 i18n 渲染
    pub kind: String,
    /// 该类关联资源总数
    pub count: i64,
    /// 明细抽样（最多 10 条，见 [`DEPENDENCY_ITEM_LIMIT`]），仅计数即可时为空
    pub items: Vec<DependencyItem>,
}

/// 依赖树明细：一条关联资源（名称 + 其下一层子资源计数）。
#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct DependencyItem {
    /// 展示名称（IP 明细为 `IP @ 设备名` 等复合标签）
    pub name: String,
    /// 该明细占用的一层子资源计数（叶子明细为空数组）
    pub children: Vec<DependencyNode>,
}
