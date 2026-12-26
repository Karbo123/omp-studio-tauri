// TSP（Tern Surface Protocol）：伪终端里的交互式 omp 把界面描述成节点树，这里解析、应用并推给渲染进程。
pub mod agent_hub;
pub mod btw;
pub mod btw_history;
pub mod command_reply;
pub mod commands;
pub mod composer;
pub mod dirs;
pub mod document;
pub mod facts;
pub mod figures;
pub mod goal;
pub mod image_paste;
pub mod login_flow;
pub mod osc7;
#[cfg(test)]
mod parity_fixtures;
pub mod parser;
pub mod queue;
pub mod run_status;
pub mod session;
pub mod session_files;
pub mod subagent_revival;
pub mod task_status;
pub mod toggles;
