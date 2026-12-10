// 各功能模块的命令分发入口：commands/mod.rs 依次调用，谁认领谁处理。
pub mod files;
pub mod git;
pub mod history;
pub mod omp_config;
pub mod shell;
pub mod terminal;
pub mod workflows;
