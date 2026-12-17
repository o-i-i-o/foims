//! 应用组装层：路由、系统管理、日志、关闭流程与共享状态；领域实现位于各业务 crate。
//!
//! 跨 crate 状态访问经依赖倒置：业务 crate 定义/使用 `DbProvider`
//! （连接池）与 `AuthProvider`（认证扩展）trait，由本 crate 的
//! [`app_state::AppState`] 实现。

// FOIMS - Organization Infrastructure Management System
// Copyright (c) 2024-2025 oi-io <boss@oi-io.cc>
// SPDX-License-Identifier: MIT

// 测试代码允许 unwrap/expect（AGENTS.md「测试代码除外」）；生产代码仍由
// workspace lints + CI `-D warnings` 强制禁止。cfg(test) 仅作用于测试构建。
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

#[macro_use]
extern crate rust_i18n;

// 注册 i18n 词条目录：当前仅日志文案走 i18n（缺失语言回退英文）
i18n!("src/i18n", fallback = "en");

pub mod app_state;
pub mod debug;
pub mod log;
pub mod routes;
pub mod shutdown;
pub mod system;
