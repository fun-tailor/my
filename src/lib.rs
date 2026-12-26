pub mod actions;
pub mod backup;
pub mod categories;
pub mod cli;
pub mod completion;
pub mod config;
pub mod contract;
pub mod exec;
pub mod init_root;
pub mod manifest;
pub mod path_env;
pub mod project;
pub mod query;
pub mod resolve;
pub mod root;
pub mod shimcache;
pub mod sync;
pub mod util;

/// 进程入口实现：根据 argv[0]/current_exe 分流 my CLI 或 shim。
pub fn main_entry() -> i32 {
    cli::entry()
}
