//! ChromiumPortable 构建引擎（Rust）。
//!
//! 职责很窄：把上游 Chromium 系浏览器的安装包解开，重排成便携目录结构，
//! 注入 Chrome++（`version.dll`），压成 7z，并生成 GitHub Release 所需的元数据。
//!
//! 约定：
//! - 全同步实现，不引入 async 运行时
//! - 不含 GUI 依赖（上游的 Tauri 界面已剔除）
//! - 通过环境变量（`GITHUB_ENV` / `GITHUB_OUTPUT`）与 CI 通信

pub mod brave_bundle;
pub mod builder;
pub mod config;
pub mod discovery;
pub mod github_env;
pub mod ini_overlay;
pub mod log_fmt;
pub mod multi;
pub mod pe;
pub mod providers;
pub mod release;
pub mod tools;
pub mod verify;
pub mod versions;
