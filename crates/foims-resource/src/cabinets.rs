//! 机柜（cabinets）资源：机柜 CRUD、柜内机位差量同步与区域/网段视图，
//! 供前端机柜管理与设备上架定位使用。

mod create;
mod delete;
mod dependencies;
mod detail;
mod list;
mod networks;
mod positions_sync;
mod region;
mod update;

pub use create::create_cabinet;
pub use delete::delete_cabinet;
pub use dependencies::get_cabinet_dependencies;
pub use detail::get_cabinet;
pub use list::get_cabinets;
pub use networks::get_cabinet_networks;
pub use positions_sync::sync_cabinet_positions;
pub use region::get_cabinets_by_network_region;
pub use update::update_cabinet;

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;

use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::dependencies::{DEPENDENCY_ITEM_LIMIT, DependencyItem, DependencyNode};
use foims_common::msg;
use foims_common::pagination::{Pagination, paged_response};
use foims_models::{
    Cabinet, CabinetCreate, CabinetPositionsSync, CabinetUpdate, CabinetWithNetworks, NetworkInfo,
    PatchPanelBrief, PositionBrief, PositionSyncItem,
};
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;
use validator::Validate;
