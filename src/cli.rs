use crate::actions::{
    add_project, build_project, edit_tool, init_project, link_tool, remove, reset_categories,
};
use crate::backup::{
    add_path, checks_has_errors, count_levels, print_check_summary, print_checks, relocate,
    run_checks, wizard,
};
use crate::categories::Categories;
use crate::completion;
use crate::config::Config;
use crate::contract::{contract_text, write_contract_to_dir};
use crate::exec::{execute, execute_registered, launch_from_project_file};
use crate::init_root::{run_init_root, InitRootOptions};
use crate::manifest::Manifest;
use crate::path_env::RegistryPathStore;
use crate::project::is_reserved;
use crate::query::{print_list_with_cfg, print_search};
use crate::resolve::{resolve_tool, ResolveOutcome, ResolveSource};
use crate::root::{infer_root_from_exe, Root};
use crate::sync::{sync, SyncReport};
use crate::util::{display_path, native_display};
use anyhow::{bail, Context, Result};
use clap::{Args, CommandFactory, Parser, Subcommand};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// 判断无参数启动时是否应进入持久 cmd：仅当进程独占控制台（双击 my.exe）。
fn should_open_persistent_shell(
    args_len: usize,
    stdin_is_terminal: bool,
    stdout_is_terminal: bool,
    has_console_window: bool,
    console_processes: u32,
) -> bool {
    args_len <= 1
        && stdin_is_terminal
        && stdout_is_terminal
        && has_console_window
        && console_processes == 1
}

#[cfg(windows)]
mod win_console {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleWindow() -> *mut c_void;
        fn GetConsoleProcessList(process_list: *mut u32, process_count: u32) -> u32;
    }

    pub fn has_window() -> bool {
        unsafe { !GetConsoleWindow().is_null() }
    }

    pub fn process_count() -> u32 {
        let mut buf = [0u32; 8];
        let n = unsafe { GetConsoleProcessList(buf.as_mut_ptr(), buf.len() as u32) };
        if n == 0 {
            0
        } else if n as usize <= buf.len() {
            n
        } else {
            let mut all = vec![0u32; n as usize];
            unsafe { GetConsoleProcessList(all.as_mut_ptr(), n) }
        }
    }
}

fn should_open_persistent_cmd(args_len: usize) -> bool {
    #[cfg(windows)]
    {
        use std::io::IsTerminal;
        let has_window = win_console::has_window();
        let console_processes = if has_window {
            win_console::process_count()
        } else {
            0
        };
        should_open_persistent_shell(
            args_len,
            io::stdin().is_terminal(),
            io::stdout().is_terminal(),
            has_window,
            console_processes,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = args_len;
        false
    }
}

fn run_persistent_cmd(exe: &Path) -> i32 {
    let dir = exe
        .parent()
        .map(native_display)
        .unwrap_or_else(|| ".".to_string());
    println!();
    println!("已进入持久 cmd（当前目录：{dir}）；输入 exit 退出。");
    let _ = io::stdout().flush();
    let shell = std::env::var_os("COMSPEC").unwrap_or_else(|| OsString::from("cmd.exe"));
    let mut cmd = std::process::Command::new(shell);
    cmd.arg("/K");
    if let Some(parent) = exe.parent() {
        cmd.current_dir(parent);
    }
    match cmd.status() {
        Ok(status) => status.code().unwrap_or(0),
        Err(e) => {
            eprintln!("启动持久 cmd 失败: {e}");
            1
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "my",
    version,
    about = "my — 可迁移、可搜索、PATH 直调的小工具箱管理器",
    disable_help_subcommand = true,
    after_help = "一级调用: `my <tool> [args...]` 等价 `my run <tool> [args...]`（保留字除外）。\n未初始化时只可用 `my init-root`、`my help`、`my version`。"
)]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// 首次初始化工具箱 root（创建目录、config、manifest、bin\my.exe）
    InitRoot(InitRootArgs),
    /// 扫描 projects/ → 更新 manifest 与 shim_cache → 重建 shims
    Sync,
    /// 列出已注册工具
    List(ListArgs),
    /// 搜索工具（name / keywords / category / description；支持 -排除 与 #分类）
    Search(SearchArgs),
    /// 运行工具
    Run(RunArgs),
    /// 打印工具真实目标路径
    Which { name: String },
    /// 同 which（脚本友好）
    Path { name: String },
    /// 触发项目 my.toml 的 [build].cmd；无 tool 时构建当前项目
    Build { tool: Option<String> },
    /// 注册工具（默认外部引用；--copy 复制进 projects/）
    Add(AddArgs),
    /// 从 manifest 移除工具并删除 shim
    Remove { name: String },
    /// 切换暴露模式 shim | symlink | copy
    Link(LinkArgs),
    /// 打开工具项目的 my.toml
    Edit { name: String },
    /// 在当前目录探测并生成 my.toml
    Init(InitArgs),
    /// 重新生成/重置 _meta/categories.toml
    InitCategories,
    /// 体检：PATH、root、断链、冲突、外部引用
    Doctor,
    /// 打印或导出 CONTRACT.md
    Contract(ContractArgs),
    /// 备份/迁移：path / relocate / check / wizard
    Backup(BackupArgs),
    /// 输出 shell 补全脚本（当前仅 PowerShell；仅补全工具全名，cmd 不提供补全）
    Completion(CompletionArgs),
    /// 显示帮助
    Help { topic: Option<String> },
    /// 显示版本
    Version,
}

#[derive(Args, Debug, Clone)]
pub struct InitRootArgs {
    /// 显式指定 root（my.exe 不在 <root>\bin\ 下时使用）
    #[arg(long, value_name = "DIR")]
    pub root: Option<PathBuf>,
    /// 同时把 <root>\bin 加入用户 PATH
    #[arg(long)]
    pub add_path: bool,
    /// 覆盖已存在的 _meta/config.toml（不会清空 manifest 等项目数据）
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug, Clone)]
pub struct ListArgs {
    /// 显示目标、模式、优先级等详细信息
    #[arg(short, long)]
    pub verbose: bool,
    /// 按分类过滤（包含子类，如 lang 命中 lang.rust）
    #[arg(long, value_name = "CATEGORY")]
    pub category: Option<String>,
    /// 仅逐行输出工具全名（供 PowerShell 补全等脚本使用；不含保留字）
    #[arg(long)]
    pub names_only: bool,
}

#[derive(Args, Debug, Clone)]
pub struct SearchArgs {
    /// 查询词；-词 排除，#category 按分类过滤
    #[arg(
        required = true,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "QUERY"
    )]
    pub query: Vec<String>,
}

#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    /// 工具名，或 projects/<project>/<tool>
    pub tool: String,
    /// 传给工具的原始参数
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "ARGS"
    )]
    pub args: Vec<OsString>,
}

#[derive(Args, Debug, Clone)]
pub struct AddArgs {
    /// 项目目录（缺省为当前目录）
    #[arg(value_name = "DIR")]
    pub dir: Option<PathBuf>,
    /// 把可执行文件/源码复制进 projects/（默认外部引用）
    #[arg(long)]
    pub copy: bool,
}

#[derive(Args, Debug, Clone)]
pub struct LinkArgs {
    pub name: String,
    #[arg(long, value_name = "MODE")]
    pub mode: String,
}

#[derive(Args, Debug, Clone)]
pub struct CompletionArgs {
    #[command(subcommand)]
    pub shell: CompletionShell,
}

#[derive(Subcommand, Debug, Clone)]
pub enum CompletionShell {
    /// 输出 PowerShell 补全脚本（仅补全工具全名；cmd 不提供补全）
    Powershell,
}

#[derive(Args, Debug, Clone)]
pub struct InitArgs {
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug, Clone)]
pub struct ContractArgs {
    /// 写入 <dir>/CONTRACT.md，而不是打印
    #[arg(long, value_name = "DIR")]
    pub write: Option<PathBuf>,
}

#[derive(Args, Debug, Clone)]
pub struct BackupArgs {
    #[command(subcommand)]
    pub cmd: Option<BackupCmd>,
}

#[derive(Subcommand, Debug, Clone)]
pub enum BackupCmd {
    /// 把 <root>\bin 加入用户 PATH（幂等）
    Path,
    /// 重新适配当前 root（同义: root）
    #[command(alias = "root")]
    Relocate,
    /// 体检：PATH、root 一致性、非 ASCII、断链、外部引用
    Check,
    /// 交互式向导：relocate + path + 可选备份（同义: config）
    #[command(alias = "config")]
    Wizard,
}

#[derive(Debug, Clone)]
enum BackupCmdAction {
    Path,
    Relocate,
    Check,
    Wizard,
}

fn backup_action(args: &BackupArgs) -> BackupCmdAction {
    match &args.cmd {
        None => BackupCmdAction::Wizard,
        Some(BackupCmd::Path) => BackupCmdAction::Path,
        Some(BackupCmd::Relocate) => BackupCmdAction::Relocate,
        Some(BackupCmd::Check) => BackupCmdAction::Check,
        Some(BackupCmd::Wizard) => BackupCmdAction::Wizard,
    }
}

fn print_clap_error(err: clap::Error) -> i32 {
    let code = err.exit_code();
    let _ = err.print();
    code
}

fn show_help(topic: Option<&str>) -> i32 {
    let mut cmd = Cli::command();
    if let Some(t) = topic {
        if let Some(sub) = cmd.find_subcommand_mut(t) {
            let _ = sub.print_long_help();
            println!();
            return 0;
        }
        eprintln!("未知子命令: {t}\n运行 `my help` 查看可用命令。");
        return 2;
    }
    let _ = cmd.print_help();
    println!();
    0
}

fn show_backup_sub_help(sub: &str) -> Option<i32> {
    let normalized = match sub {
        "root" => "relocate",
        "config" => "wizard",
        other => other,
    };
    let mut cmd = Cli::command();
    let backup = cmd.find_subcommand_mut("backup")?;
    let target = backup.find_subcommand_mut(normalized)?;
    let _ = target.print_long_help();
    println!();
    Some(0)
}

fn uninitialized_error() -> i32 {
    eprintln!(
        "my 尚未初始化。\n请运行 `my init-root` 创建工具箱结构。\n（若 my.exe 在 <root>\\bin\\ 下会自动推断 root；\n  否则用 `my init-root --root <dir>`）"
    );
    2
}

fn warn_if_root_moved(root: &Root, cfg: &Config) {
    if !cfg.root_is_consistent(root) {
        let recorded = if cfg.root.root.is_empty() {
            "<未记录>".to_string()
        } else {
            cfg.root.root.clone()
        };
        eprintln!(
            "警告：my 文件夹疑似被移动（记录: {recorded}，当前: {}）。请运行 `my backup relocate` 重新适配。",
            root.display()
        );
    }
}

fn print_sync_report(report: &SyncReport, out: &mut dyn Write) -> io::Result<()> {
    for n in &report.notes {
        writeln!(out, "· {n}")?;
    }
    for w in &report.warnings {
        writeln!(out, "! {w}")?;
    }
    for (loser, winner) in &report.shadowed {
        writeln!(
            out,
            "! 工具 {loser} 与 {winner} 同名，已被优先级更高的项目覆盖（记入 shadowed；可用 `my run projects/<project>/{loser}` 直调）"
        )?;
    }
    for e in &report.errors {
        writeln!(out, "✗ {e}")?;
    }
    if report.has_errors() {
        writeln!(
            out,
            "✗ 完成但有 {} 个错误（当前生效 {} 个工具）",
            report.errors.len(),
            report.registered.len()
        )?;
    } else {
        writeln!(out, "✓ 完成：当前生效 {} 个工具", report.registered.len())?;
    }
    Ok(())
}

fn finish_sync_report(report: &SyncReport, out: &mut dyn Write) -> i32 {
    let _ = print_sync_report(report, out);
    if report.has_errors() {
        1
    } else {
        0
    }
}

fn output_err(err: anyhow::Error) -> i32 {
    eprintln!("错误: {err:#}");
    1
}

fn find_active<'a>(manifest: &'a Manifest, name: &str) -> Option<&'a crate::manifest::ToolEntry> {
    if let Some(e) = manifest.find_active(name) {
        return Some(e);
    }
    manifest
        .tools
        .values()
        .find(|e| e.name.eq_ignore_ascii_case(name))
}

fn run_tool_by_name(
    root: &Root,
    cfg: &Config,
    manifest: &Manifest,
    name: &str,
    args: &[OsString],
) -> Result<i32> {
    if name.contains('/') || name.contains('\\') {
        let norm = name.replace('\\', "/");
        let parts: Vec<&str> = norm.split('/').collect();
        let valid = parts.len() == 3
            && parts[0].eq_ignore_ascii_case("projects")
            && parts
                .iter()
                .all(|p| !p.is_empty() && *p != "." && *p != "..");
        if valid {
            let toml = root.projects_dir().join(parts[1]).join("my.toml");
            if toml.is_file() {
                let spec = launch_from_project_file(root, cfg, &toml, parts[2])?;
                return execute(&spec, args);
            }
        }
        bail!(
            "找不到项目路径: {}（期望 projects/<project>/<tool>，且 projects/<project>/my.toml 存在）",
            name
        );
    }
    if find_active(manifest, name).is_none() {
        bail!(
            "没有已注册的工具 {}；运行 `my list` 查看，或 `my sync`",
            name
        );
    }
    // 用 manifest 中的规范名读取 shim_cache。
    let canonical = find_active(manifest, name).unwrap().name.clone();
    execute_registered(root, cfg, &canonical, args)
}

fn dispatch_backup(
    root: &Root,
    cfg_in: &Config,
    args: &BackupArgs,
    out: &mut dyn Write,
) -> Result<i32> {
    let store = RegistryPathStore;
    match backup_action(args) {
        BackupCmdAction::Path => {
            let added = add_path(root, &store)?;
            if added {
                writeln!(
                    out,
                    "✓ 已把 {} 加入用户 PATH（新开终端后生效）",
                    display_path(&root.bin_dir())
                )?;
            } else {
                writeln!(out, "✓ PATH 已包含 {}", display_path(&root.bin_dir()))?;
            }
            Ok(0)
        }
        BackupCmdAction::Relocate => {
            let ro = relocate(root, &store)?;
            writeln!(
                out,
                "✓ relocate 完成：{} → {}",
                if ro.old_root.is_empty() {
                    "<未记录>"
                } else {
                    ro.old_root.as_str()
                },
                ro.new_root
            )?;
            if ro.path_changed {
                writeln!(out, "✓ 已修复用户 PATH 中的 bin 路径")?;
            } else if let Some(e) = &ro.path_error {
                writeln!(out, "✗ 修复 PATH 失败: {e}")?;
            } else {
                writeln!(
                    out,
                    "· 用户 PATH 中没有旧 bin 路径，未修改（需要时运行 `my backup path`）"
                )?;
            }
            for w in &ro.warnings {
                writeln!(out, "! {w}")?;
            }
            if ro.remapped_paths > 0 {
                writeln!(out, "✓ 重映射 {} 个外部引用绝对路径", ro.remapped_paths)?;
            }
            for b in &ro.broken_external {
                writeln!(out, "✗ 外部引用仍不可达: {b}")?;
            }
            for e in &ro.exposure_errors {
                writeln!(out, "✗ {e}")?;
            }
            if ro.path_error.is_some()
                || !ro.exposure_errors.is_empty()
                || !ro.broken_external.is_empty()
            {
                Ok(1)
            } else {
                Ok(0)
            }
        }
        BackupCmdAction::Check => {
            let cats = Categories::load_lenient(&root.categories_path()).unwrap_or_default();
            let manifest = Manifest::load_or_empty(&root.manifest_path())?;
            let items = run_checks(root, cfg_in, &cats, &manifest, &store);
            print_check_summary(&items, out)?;
            Ok(if checks_has_errors(&items) { 1 } else { 0 })
        }
        BackupCmdAction::Wizard => {
            let stdin = io::stdin();
            let mut input = stdin.lock();
            wizard(root, &store, &mut input, out)
        }
    }
}

fn handle_init_root(args: &[OsString]) -> i32 {
    let cli = match Cli::try_parse_from(args.iter().cloned()) {
        Ok(c) => c,
        Err(e) => return print_clap_error(e),
    };
    let Some(Cmd::InitRoot(a)) = cli.cmd else {
        eprintln!("内部错误：init-root 路由失败");
        return 2;
    };
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("错误: 无法定位当前 my.exe: {e}");
            return 1;
        }
    };
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("错误: 无法获取当前目录: {e}");
            return 1;
        }
    };
    let opts = InitRootOptions {
        root: a.root,
        add_path: a.add_path,
        force: a.force,
    };
    let store = RegistryPathStore;
    let stdout = io::stdout();
    let mut out = stdout.lock();
    match run_init_root(&opts, &exe, &cwd, &store, &mut out) {
        Ok(_) => 0,
        Err(e) => {
            let _ = writeln!(out);
            output_err(e)
        }
    }
}

fn dispatch(cli: Cli, root: &Root, cfg: &Config) -> Result<i32> {
    let Some(cmd) = cli.cmd else {
        return Ok(show_help(None));
    };
    let stdout = io::stdout();
    let mut out = stdout.lock();
    match cmd {
        Cmd::InitRoot(_) => {
            drop(out);
            Ok(handle_init_root(&std::env::args_os().collect::<Vec<_>>()))
        }
        Cmd::Sync => {
            let cats = Categories::load(&root.categories_path())?;
            let report = sync(root, cfg, &cats, None)?;
            Ok(finish_sync_report(&report, &mut out))
        }
        Cmd::List(a) => {
            let manifest = Manifest::load_or_empty(&root.manifest_path())?;
            if a.names_only {
                completion::print_names(&manifest, &mut out)?;
            } else {
                print_list_with_cfg(&manifest, cfg, a.category.as_deref(), a.verbose, &mut out)?;
            }
            Ok(0)
        }
        Cmd::Search(a) => {
            let manifest = Manifest::load_or_empty(&root.manifest_path())?;
            let cats = Categories::load_lenient(&root.categories_path()).unwrap_or_default();
            print_search(&manifest, &cats, &a.query, false, &mut out)?;
            Ok(0)
        }
        Cmd::Run(a) => {
            drop(out);
            let manifest = Manifest::load_or_empty(&root.manifest_path())?;
            run_tool_by_name(root, cfg, &manifest, &a.tool, &a.args)
        }
        Cmd::Which { name } | Cmd::Path { name } => {
            let manifest = Manifest::load_or_empty(&root.manifest_path())?;
            let Some(entry) = find_active(&manifest, &name).cloned() else {
                bail!("没有已注册的工具 {name}");
            };
            let target_path = entry.target_path().context("工具缺少目标路径")?;
            let target = crate::exec::resolve_cache_target(root, target_path);
            if !target.is_file() {
                bail!("工具 {} 的目标不存在: {}", entry.name, target.display());
            }
            writeln!(out, "{}", native_display(&target))?;
            Ok(0)
        }
        Cmd::Build { tool } => {
            let cwd = std::env::current_dir()?;
            drop(out);
            build_project(root, tool.as_deref(), &cwd)
        }
        Cmd::Add(a) => {
            let cwd = std::env::current_dir()?;
            let dir = match a.dir {
                Some(d) if d.is_absolute() => d,
                Some(d) => cwd.join(d),
                None => cwd,
            };
            let cats = Categories::load(&root.categories_path())?;
            let outcome = add_project(root, cfg, &cats, &dir, a.copy)?;
            if outcome.copied {
                writeln!(
                    out,
                    "✓ 已复制项目到 {}（包含 my.toml、[[bin]] 声明的可执行文件/源码；Python 项目另含可识别的同目录非代码文件）",
                    outcome.dest.as_ref().unwrap().display()
                )?;
                writeln!(
                    out,
                    "! 提醒：--copy 只复制 exe（Python 为源码及同目录非代码文件），exe 依赖的同目录 .json/.ini/.dll 等配置不会自动复制；若工具依赖同目录配置，请手动放入该目录或改用默认外部引用模式"
                )?;
            } else if outcome.in_projects {
                writeln!(
                    out,
                    "✓ 目录已位于 projects/ 内，已重新扫描 {}",
                    dir.display()
                )?;
            } else {
                writeln!(
                    out,
                    "✓ 已注册外部引用 {}（portable=false；源目录必须保留）",
                    dir.display()
                )?;
            }
            Ok(finish_sync_report(&outcome.report, &mut out))
        }
        Cmd::Remove { name } => match remove(root, cfg, &name)? {
            Some(removed) => {
                writeln!(
                        out,
                        "✓ 已移除工具 {} 并删除 shim（项目文件未删除；若仍在 projects/，下次 sync 会重新注册）",
                        removed.name
                    )?;
                Ok(0)
            }
            None => {
                writeln!(out, "! 没有已注册的工具 {name}")?;
                Ok(1)
            }
        },
        Cmd::Link(a) => {
            let cats = Categories::load_lenient(&root.categories_path()).unwrap_or_default();
            let report = link_tool(root, cfg, &cats, &a.name, &a.mode)?;
            let code = finish_sync_report(&report, &mut out);
            if code == 0 {
                writeln!(out, "✓ 已切换 {} 为 {} 模式", a.name, a.mode)?;
            }
            Ok(code)
        }
        Cmd::Edit { name } => {
            drop(out);
            let p = edit_tool(root, &name)?;
            println!("✓ 已打开 {}", p.display());
            Ok(0)
        }
        Cmd::Init(a) => {
            let cwd = std::env::current_dir()?;
            let o = init_project(&cwd, a.force, cfg.resolve.auto_acronym)?;
            writeln!(out, "✓ 已生成 {}", o.path.display())?;
            if o.probed {
                writeln!(
                    out,
                    "  探测到 {}: {}（工具名 {}）",
                    o.kind, o.target, o.name
                )?;
            } else {
                writeln!(
                    out,
                    "  未探测到 exe/.py，已生成空模板；请编辑 {} 的 [[bin]].path",
                    o.path.display()
                )?;
            }
            Ok(0)
        }
        Cmd::InitCategories => {
            reset_categories(root)?;
            writeln!(out, "✓ 已重置 {}", root.categories_path().display())?;
            Ok(0)
        }
        Cmd::Doctor => {
            let cats = Categories::load_lenient(&root.categories_path()).unwrap_or_default();
            let manifest = Manifest::load_or_empty(&root.manifest_path())?;
            let store = RegistryPathStore;
            let items = run_checks(root, cfg, &cats, &manifest, &store);
            writeln!(out, "== my doctor: {} ==", root.display())?;
            print_checks(&items, &mut out)?;
            let (ok, warn, err) = count_levels(&items);
            writeln!(out, "\n合计: ✓ {ok}  ! {warn}  ✗ {err}")?;
            if err == 0 && warn == 0 {
                writeln!(out, "✓ 工具箱状态良好")?;
            } else if err == 0 {
                writeln!(out, "! 有 {warn} 条警告，无阻塞错误")?;
            } else {
                writeln!(out, "✗ 有 {err} 个错误需要处理")?;
            }
            Ok(if err > 0 { 1 } else { 0 })
        }
        Cmd::Contract(a) => {
            match a.write {
                Some(dir) => {
                    let p = write_contract_to_dir(&dir)?;
                    writeln!(out, "✓ 已写入 {}", p.display())?;
                }
                None => {
                    out.write_all(contract_text().as_bytes())?;
                    out.flush()?;
                }
            }
            Ok(0)
        }
        Cmd::Completion(a) => {
            let CompletionShell::Powershell = a.shell;
            out.write_all(completion::powershell_script().as_bytes())?;
            out.flush()?;
            Ok(0)
        }
        Cmd::Backup(a) => dispatch_backup(root, cfg, &a, &mut out),
        Cmd::Help { topic } => Ok(show_help(topic.as_deref())),
        Cmd::Version => {
            writeln!(out, "my {}", env!("CARGO_PKG_VERSION"))?;
            Ok(0)
        }
    }
}

fn no_root_safe_command(first: &str) -> bool {
    matches!(
        first,
        "-h" | "--help" | "help" | "-V" | "--version" | "version"
    )
}

fn known_subcommand(first: &str) -> bool {
    is_reserved(first) && !matches!(first, "-h" | "--help" | "-V" | "--version")
}

fn is_help_flag(s: &str) -> bool {
    s == "-h" || s == "--help"
}

fn run_shim(exe: &Path, args: Vec<OsString>) -> i32 {
    let Some(root) = infer_root_from_exe(exe) else {
        return uninitialized_error();
    };
    if !root.config_path().is_file() {
        return uninitialized_error();
    }
    let cfg = match Config::load(&root.config_path()) {
        Ok(c) => c,
        Err(e) => return output_err(e),
    };
    warn_if_root_moved(&root, &cfg);
    let name = match exe.file_stem().and_then(|s| s.to_str()) {
        Some(n) => n.to_string(),
        None => {
            eprintln!("错误: 无法确定 shim 名称");
            return 1;
        }
    };
    let call_args: Vec<OsString> = args.into_iter().skip(1).collect();
    match execute_registered(&root, &cfg, &name, &call_args) {
        Ok(code) => code,
        Err(e) => output_err(e),
    }
}

fn run_my(exe: &Path, args: Vec<OsString>) -> i32 {
    // 无参数：打印帮助（不需要 root）。
    // 资源管理器双击时进程独占新控制台，继续进入持久 cmd，便于接着输入命令；
    // 从已有终端运行 `my` 则只打印帮助并返回。
    if args.len() <= 1 {
        let code = show_help(None);
        let _ = io::stdout().flush();
        if should_open_persistent_cmd(args.len()) {
            return run_persistent_cmd(exe);
        }
        return code;
    }
    let first_os = args[1].clone();
    let first = first_os.to_string_lossy().to_string();

    // 1. 顶层 help/version
    if no_root_safe_command(&first) {
        return match Cli::try_parse_from(args.iter().cloned()) {
            Ok(cli) => match cli.cmd {
                Some(Cmd::Help { topic }) => show_help(topic.as_deref()),
                Some(Cmd::Version) => {
                    println!("my {}", env!("CARGO_PKG_VERSION"));
                    0
                }
                _ => show_help(None),
            },
            Err(e) => print_clap_error(e),
        };
    }

    // 2. 子命令的 --help / -h（不要求初始化；工具名后的 --help 不在此列）
    if args.len() == 3 && known_subcommand(&first) {
        if let Some(s) = args[2].to_str() {
            if is_help_flag(s) {
                return show_help(Some(&first));
            }
        }
    }
    if first == "backup" && args.len() == 4 {
        if let (Some(sub), Some(flag)) = (args[2].to_str(), args[3].to_str()) {
            if is_help_flag(flag) {
                if let Some(code) = show_backup_sub_help(sub) {
                    return code;
                }
            }
        }
    }

    // 3. init-root（可在未初始化/任意位置执行）
    if first == "init-root" {
        return handle_init_root(&args);
    }

    // 4. 其它命令：必须已初始化
    let Some(root) = infer_root_from_exe(exe) else {
        return uninitialized_error();
    };
    if !root.config_path().is_file() {
        return uninitialized_error();
    }
    let cfg = match Config::load(&root.config_path()) {
        Ok(c) => c,
        Err(e) => return output_err(e),
    };

    // 对 relocate/wizard 不先打印过时警告，它们自己会处理。
    let suppress_warning = first == "backup"
        && match args.get(2).and_then(|s| s.to_str()) {
            Some(s) => matches!(s, "relocate" | "root" | "wizard" | "config"),
            None => true,
        };
    if !suppress_warning {
        warn_if_root_moved(&root, &cfg);
    }

    // 5. `my -- <tool> ...` 强制 run
    if first == "--" {
        if args.len() < 3 {
            eprintln!("用法: my -- <tool> [args...]");
            return 2;
        }
        let tool = args[2].to_string_lossy().to_string();
        let call_args: Vec<OsString> = args.iter().skip(3).cloned().collect();
        let manifest = match Manifest::load_or_empty(&root.manifest_path()) {
            Ok(m) => m,
            Err(e) => return output_err(e),
        };
        return match run_tool_by_name(&root, &cfg, &manifest, &tool, &call_args) {
            Ok(code) => code,
            Err(e) => output_err(e),
        };
    }

    // 6. `my #doc ...` → search（接受 # 开头的首个参数作为查询）
    if first.starts_with('#') && !first.starts_with("--") {
        let tokens: Vec<String> = args
            .iter()
            .skip(1)
            .map(|s| s.to_string_lossy().to_string())
            .collect();
        let manifest = match Manifest::load_or_empty(&root.manifest_path()) {
            Ok(m) => m,
            Err(e) => return output_err(e),
        };
        let cats = Categories::load_lenient(&root.categories_path()).unwrap_or_default();
        let stdout = io::stdout();
        let mut out = stdout.lock();
        if let Err(e) = print_search(&manifest, &cats, &tokens, false, &mut out) {
            return output_err(e.into());
        }
        return 0;
    }

    // 6b. `my search ...` 直接透传查询词（支持 -排除，不被 clap 误认成选项）
    if first == "search" && args.len() >= 3 {
        let tokens: Vec<String> = args
            .iter()
            .skip(2)
            .map(|s| s.to_string_lossy().to_string())
            .collect();
        let manifest = match Manifest::load_or_empty(&root.manifest_path()) {
            Ok(m) => m,
            Err(e) => return output_err(e),
        };
        let cats = Categories::load_lenient(&root.categories_path()).unwrap_or_default();
        let stdout = io::stdout();
        let mut out = stdout.lock();
        if let Err(e) = print_search(&manifest, &cats, &tokens, false, &mut out) {
            return output_err(e.into());
        }
        return 0;
    }

    // 6c. `my run <tool> [args...]` 直接透传工具参数（`--help`/`-h` 属于工具而不是 my）
    if first == "run" && args.len() >= 3 {
        let tool = args[2].to_string_lossy().to_string();
        if !tool.starts_with('-') {
            let call_args: Vec<OsString> = args.iter().skip(3).cloned().collect();
            let manifest = match Manifest::load_or_empty(&root.manifest_path()) {
                Ok(m) => m,
                Err(e) => return output_err(e),
            };
            return match run_tool_by_name(&root, &cfg, &manifest, &tool, &call_args) {
                Ok(code) => code,
                Err(e) => output_err(e),
            };
        }
    }

    // 7. 一级调用：`my <tool> ...`（精确全名 → 唯一前缀 → alias/自动缩写）
    if !first.starts_with('-') && !is_reserved(&first) {
        let manifest = match Manifest::load_or_empty(&root.manifest_path()) {
            Ok(m) => m,
            Err(e) => return output_err(e),
        };
        match resolve_tool(&manifest, &cfg, &first) {
            ResolveOutcome::Resolved { name, source } => {
                let call_args: Vec<OsString> = args.iter().skip(2).cloned().collect();
                // 简化调用（前缀/别名/缩写）在工具输出最上方打印一次工具全名；全名调用不打印。
                if source != ResolveSource::Exact {
                    println!("→ {name}");
                    let _ = io::stdout().flush();
                }
                return match run_tool_by_name(&root, &cfg, &manifest, &name, &call_args) {
                    Ok(code) => code,
                    Err(e) => output_err(e),
                };
            }
            ResolveOutcome::Ambiguous { candidates } => {
                eprintln!(
                    "输入 {first} 匹配多个工具，未执行：{}",
                    candidates.join(", ")
                );
                eprintln!("请使用完整名称，或用 `my search {first}` 查看。");
                return 1;
            }
            ResolveOutcome::NotFound => {
                eprintln!("未知命令或工具: {first}");
                eprintln!("提示: 试试 `my search {first}` 或 `my help`");
                return 1;
            }
        }
    }

    // 8. 普通子命令走 clap
    let cli = match Cli::try_parse_from(args.iter().cloned()) {
        Ok(c) => c,
        Err(e) => return print_clap_error(e),
    };
    match dispatch(cli, &root, &cfg) {
        Ok(code) => code,
        Err(e) => output_err(e),
    }
}

/// 进程入口：返回进程退出码。
pub fn entry() -> i32 {
    let args: Vec<OsString> = std::env::args_os().collect();
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("错误: 无法定位当前可执行文件: {e}");
            return 1;
        }
    };
    let stem = exe
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if stem.eq_ignore_ascii_case("my") {
        run_my(&exe, args)
    } else {
        run_shim(&exe, args)
    }
}

/// 库入口（集成测试/嵌入）——使用当前进程环境。
pub fn run_from_env() -> i32 {
    entry()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_shell_only_when_owning_new_console_without_args() {
        assert!(should_open_persistent_shell(1, true, true, true, 1));
        // 从已有 cmd/PowerShell 调用时控制台里还有其他进程，或 stdio 被重定向。
        assert!(!should_open_persistent_shell(1, true, true, true, 2));
        assert!(!should_open_persistent_shell(1, false, true, true, 1));
        assert!(!should_open_persistent_shell(1, true, false, true, 1));
        assert!(!should_open_persistent_shell(1, true, true, false, 1));
        // 有参数（如 my help / my sync）始终不进入交互 cmd。
        assert!(!should_open_persistent_shell(2, true, true, true, 1));
    }
}
