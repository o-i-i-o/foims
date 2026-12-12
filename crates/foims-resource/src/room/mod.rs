//! 房间（rooms）资源：房间 CRUD、网段绑定与工位/机柜/信息点子资源的差量
//! 同步，供前端空间管理与设备位置绑定使用。
//!
//! 子模块按职责划分：
//! - record：房间读模型与按 id 查询构建器（内部助手）；
//! - list：房间分页列表；
//! - create：房间创建；
//! - detail：房间详情与编辑回显；
//! - dependencies：删除预检关联资源依赖树；
//! - update：房间更新；
//! - delete：房间删除；
//! - networks：房间绑定网段查询；
//! - sync：工位/机柜/信息点子资源差量同步；
//! - validators：子资源名称唯一性预检（内部助手）。

mod create;
mod delete;
mod dependencies;
mod detail;
mod list;
mod networks;
mod record;
mod sync;
mod update;
mod validators;

pub use crate::helpers::{validate_ip_room_binding, validate_workstation_layout_room};
pub use create::*;
pub use delete::*;
pub use dependencies::*;
pub use detail::*;
pub use list::*;
pub use networks::*;
pub use sync::*;
pub use update::*;
