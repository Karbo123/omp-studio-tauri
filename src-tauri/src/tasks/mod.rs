// 任务运行时：任务表、状态机、TSP 会话和任务池。
pub mod auto_compact;
pub mod feed;
pub mod gate_notifier;
pub mod machine;
pub mod pool;
pub mod registry;
pub mod runner;

/// 已停止的任务最多保留的对话快照数（池按最近使用淘汰，再打开时从会话文件恢复）。
pub const SNAPSHOT_LRU_SIZE: usize = 10;
