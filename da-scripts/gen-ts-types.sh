#!/usr/bin/env bash
# 生成前端 TS 类型：从 Rust API 载荷类型（#[derive(TS)]）导出到
# frontend/src/types/api/generated/，生成物提交入库，CI 做漂移校验。
# 导出目录固定为仓库根绝对路径：ts-rs 在各 crate 测试进程中会把相对路径
# 解释到 crate 目录，导致重复生成 crates/*/frontend/ 副本。
# TS_RS_LARGE_INT=number 与前端 number 类型口径一致。
set -euo pipefail
cd "$(dirname "$0")/.."
export TS_RS_EXPORT_DIR="$PWD/frontend/src/types/api/generated"
export TS_RS_LARGE_INT=number
cargo test --workspace export_bindings
