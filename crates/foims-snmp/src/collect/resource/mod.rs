//! 资源采集解释器：读数模型、行缓存、族驱动与共享 SNMP IO。
//! 候选按声明顺序尝试，具体失败语义见 [`driver::ResourceReader`]。

pub mod cpu;
pub mod mem;
pub mod sensors;
pub mod storage;
pub mod temp;
pub mod transform;

mod cache;
mod driver;
mod io;
mod protocol;
mod types;

pub use cache::IndexCache;
pub(crate) use cache::{EntitySensorSample, RowMeta, SelectionRows};
pub use driver::{CpuSeeding, ResourceReader};
pub(crate) use protocol::{CandidateFailure, ExecArgs, ExecOutput};
pub use types::{CpuReading, MemReading, SensorReading, TempReading};
pub(crate) type RowIndex = types::RowIndex;

#[cfg(test)]
pub(crate) use driver::aggregate;
#[cfg(test)]
pub(crate) use io::index_after;
pub(crate) use io::{
    child_oid, exec_value_column, get_one, get_one_checked, get_rows, row_index_text,
    walk_indexed_column, walk_indexed_column_checked,
};
pub(crate) use protocol::{numeric, numeric_u64, varbind_text, varbind_value};

#[cfg(test)]
mod tests;
