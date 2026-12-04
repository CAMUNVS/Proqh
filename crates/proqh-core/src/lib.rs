//! Proqh 核心引擎：节点任务模型、配置持久化、串行执行、开机自启。
//! 本 crate 不依赖任何 UI 框架，可独立测试。

pub mod autostart;
pub mod config;
pub mod executor;
pub mod launch;

pub use config::{fmt_secs, Config, Edge, FailurePolicy, Node, NodeKind, Task};
pub use executor::{Event, Runner, TaskStatus};
pub use launch::task_from_path;
