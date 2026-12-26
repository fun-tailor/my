use crate::config::Config;
use crate::project::{find_my_toml_up, read_project, BinSpec, ProjectFile};
use crate::root::Root;
use crate::shimcache::{read_entry, ShimCacheEntry};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub kind: String,
    pub target: PathBuf,
    pub detach: bool,
    pub env: BTreeMap<String, String>,
    pub args_prefix: Vec<String>,
    pub python_runner: Option<String>,
    pub python_entry: Option<String>,
    pub project_dir: Option<PathBuf>,
    pub global_runner: String,
    /// 非 detach 模式的等待超时（毫秒）；0 表示不限制。
    pub timeout_ms: u64,
}

impl LaunchSpec {
    pub fn from_project_bin(
        _root: &Root,
        cfg: &Config,
        project_dir: &Path,
        _project: &ProjectFile,
        bin: &BinSpec,
    ) -> Self {
        let target = project_dir.join(bin.path.replace('\\', "/"));
        let mode = cfg.mode_for(bin.behavior.mode.as_deref());
        // env / args_prefix / python 包装仅在 shim 模式生效（symlink/copy 直调无法包装）。
        let wrapped = mode == "shim";
        Self {
            kind: bin.kind.clone(),
            target,
            detach: bin.behavior.detach,
            env: if wrapped {
                bin.env.clone()
            } else {
                BTreeMap::new()
            },
            args_prefix: if wrapped {
                bin.args_prefix.args_prefix.clone()
            } else {
                Vec::new()
            },
            python_runner: if wrapped {
                bin.python.runner.clone()
            } else {
                None
            },
            python_entry: if wrapped {
                bin.python.entry.clone()
            } else {
                None
            },
            project_dir: Some(project_dir.to_path_buf()),
            global_runner: cfg.python.runner.clone(),
            timeout_ms: cfg.behavior.shim_timeout_ms,
        }
    }

    /// 用 shim_cache + 最近的 my.toml 组装执行规格。
    pub fn from_cache(
        root: &Root,
        cfg: &Config,
        name: &str,
        entry: &ShimCacheEntry,
    ) -> Result<Self> {
        let target = resolve_cache_target(root, &entry.target_path);
        let mut spec = Self {
            kind: entry.kind.clone(),
            target: target.clone(),
            detach: entry.detach,
            env: BTreeMap::new(),
            args_prefix: Vec::new(),
            python_runner: None,
            python_entry: None,
            project_dir: None,
            global_runner: cfg.python.runner.clone(),
            timeout_ms: cfg.behavior.shim_timeout_ms,
        };
        // 包装能力仅在 shim 模式读取项目 my.toml 生效；copy/symlink 直接运行文件本身。
        if entry.mode == "shim" {
            if let Some(toml_path) = find_my_toml_up(&target) {
                let project = read_project(&toml_path).with_context(|| {
                    format!("读取 {} 失败（工具 {}）", toml_path.display(), name)
                })?;
                let project_dir = toml_path.parent().map(|p| p.to_path_buf());
                if let Some(bin) = project.bin(name) {
                    spec.env = bin.env.clone();
                    spec.args_prefix = bin.args_prefix.args_prefix.clone();
                    spec.python_runner = bin.python.runner.clone();
                    spec.python_entry = bin.python.entry.clone();
                    spec.project_dir = project_dir;
                } else {
                    spec.project_dir = project_dir;
                }
            }
        }
        Ok(spec)
    }
}

pub fn resolve_cache_target(root: &Root, target_path: &str) -> PathBuf {
    let p = Path::new(target_path);
    if p.is_absolute() || target_path.starts_with('/') || target_path.starts_with('\\') {
        p.to_path_buf()
    } else {
        root.join_relative(target_path)
    }
}

/// 从工程内直接运行某个 bin（用于 `my run projects/<proj>/<tool>`）。
pub fn launch_from_project_file(
    root: &Root,
    cfg: &Config,
    my_toml: &Path,
    bin_name: &str,
) -> Result<LaunchSpec> {
    let project = read_project(my_toml)?;
    let bin = project
        .bin(bin_name)
        .with_context(|| format!("{} 中没有名为 {} 的 [[bin]]", my_toml.display(), bin_name))?;
    let project_dir = my_toml.parent().context("my.toml 没有父目录")?;
    let spec = LaunchSpec::from_project_bin(root, cfg, project_dir, &project, bin);
    if !spec.target.is_file() {
        bail!(
            "目标不存在: {}（请检查 my.toml 的 [[bin]].path 或运行 `my build`）",
            spec.target.display()
        );
    }
    Ok(spec)
}

/// 读取缓存并执行（`my run <tool>` / shim 共用）。
pub fn execute_registered(root: &Root, cfg: &Config, name: &str, args: &[OsString]) -> Result<i32> {
    let entry = read_entry(&root.shim_cache_dir(), name)
        .with_context(|| format!("找不到工具 {} 的 shim_cache；请先运行 `my sync`", name))?;
    let spec = LaunchSpec::from_cache(root, cfg, name, &entry)?;
    execute(&spec, args)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RunnerKind {
    Python,
    Uv,
}

#[derive(Debug, Clone)]
struct Runner {
    exe: PathBuf,
    kind: RunnerKind,
}

fn path_extensions() -> Vec<String> {
    let raw = std::env::var_os("PATHEXT")
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_string());
    raw.split(';')
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .collect()
}

/// 在 PATH 中查找可执行文件（类似 where）。
pub fn find_executable(cmd: &str) -> Option<PathBuf> {
    if cmd.trim().is_empty() {
        return None;
    }
    let p = Path::new(cmd);
    if p.is_absolute() || cmd.contains('/') || cmd.contains('\\') {
        return p.is_file().then(|| p.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    let exts = path_extensions();
    let has_ext = p.extension().is_some();
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let direct = dir.join(cmd);
        if direct.is_file() {
            return Some(direct);
        }
        if !has_ext {
            for ext in &exts {
                let cand = dir.join(format!("{cmd}{ext}"));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn runner_from_exe(exe: PathBuf, kind: RunnerKind) -> Runner {
    Runner { exe, kind }
}

fn resolve_runner(spec: &str) -> Result<Runner> {
    let s = spec.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("auto") {
        for cand in ["python", "python3", "uv"] {
            if let Some(exe) = find_executable(cand) {
                let kind = if cand == "uv" {
                    RunnerKind::Uv
                } else {
                    RunnerKind::Python
                };
                return Ok(runner_from_exe(exe, kind));
            }
        }
        bail!("runner = \"auto\" 找不到 python / python3 / uv，请安装或在 my.toml / config.toml 指定 runner");
    }
    if s.eq_ignore_ascii_case("uv") {
        let exe = find_executable("uv").context("runner = \"uv\"，但 PATH 中找不到 uv")?;
        return Ok(runner_from_exe(exe, RunnerKind::Uv));
    }
    if s.eq_ignore_ascii_case("python") || s.eq_ignore_ascii_case("python3") {
        let exe = find_executable(s)
            .with_context(|| format!("runner = {:?}，但 PATH 中找不到该解释器", s))?;
        return Ok(runner_from_exe(exe, RunnerKind::Python));
    }
    // 显式路径（或含目录的命令）
    if let Some(exe) = find_executable(s) {
        return Ok(runner_from_exe(exe, RunnerKind::Python));
    }
    bail!("指定的 python runner 不存在或不可执行: {}", s);
}

fn validate_entry_module(entry: &str) -> Result<()> {
    if entry.is_empty()
        || entry.starts_with('.')
        || entry.ends_with('.')
        || entry.contains("..")
        || !entry
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
    {
        bail!(
            "[bin.python].entry 必须是合法的模块名（如 main 或 pkg.main）: {:?}",
            entry
        );
    }
    Ok(())
}

fn build_command(spec: &LaunchSpec) -> Result<Command> {
    if !spec.target.is_file() {
        bail!(
            "目标不存在: {}（若是外部引用，可能外部路径不存在；请重新 `my add` 或改用 `--copy`）",
            spec.target.display()
        );
    }
    let mut cmd = if spec.kind == "python" {
        let runner_spec = spec
            .python_runner
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&spec.global_runner);
        let runner = resolve_runner(runner_spec)?;
        let mut c = Command::new(&runner.exe);
        match runner.kind {
            RunnerKind::Uv => {
                c.arg("run");
            }
            RunnerKind::Python => {}
        }
        if let Some(entry) = spec
            .python_entry
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            validate_entry_module(entry)?;
            if runner.kind == RunnerKind::Uv {
                c.arg("python");
            }
            // 从项目根导入 entry 模块，再调用 entry.main()。
            let code =
                format!("import sys; sys.path.insert(0, '.'); import {entry}; {entry}.main()");
            c.arg("-c").arg(code);
            if let Some(dir) = &spec.project_dir {
                c.current_dir(dir);
            }
        } else {
            c.arg(&spec.target);
        }
        c
    } else {
        Command::new(&spec.target)
    };

    for a in &spec.args_prefix {
        cmd.arg(a);
    }
    for env in &spec.env {
        cmd.env(env.0, env.1);
    }
    Ok(cmd)
}

/// 执行目标并把退出码作为 i32 返回；detach 模式启动后立即返回 0。
pub fn execute(spec: &LaunchSpec, args: &[OsString]) -> Result<i32> {
    let mut cmd = build_command(spec)?;
    for a in args {
        cmd.arg(a);
    }
    if spec.detach {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
        }
        let child = cmd
            .spawn()
            .with_context(|| format!("启动 detach 工具失败: {}", spec.target.display()))?;
        drop(child);
        Ok(0)
    } else {
        cmd.stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let mut child = cmd
            .spawn()
            .with_context(|| format!("启动工具失败: {}", spec.target.display()))?;
        let timeout_ms = spec.timeout_ms;
        if timeout_ms == 0 {
            let status = child.wait().context("等待子进程失败")?;
            return Ok(status.code().unwrap_or(1));
        }
        let started = std::time::Instant::now();
        let limit = std::time::Duration::from_millis(timeout_ms);
        loop {
            if let Some(status) = child.try_wait().context("等待子进程失败")? {
                return Ok(status.code().unwrap_or(1));
            }
            if started.elapsed() >= limit {
                let _ = child.kill();
                let _ = child.wait();
                bail!(
                    "工具执行超时（超过 {} ms）: {}",
                    timeout_ms,
                    spec.target.display()
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_module_validation() {
        assert!(validate_entry_module("main").is_ok());
        assert!(validate_entry_module("pkg.main").is_ok());
        assert!(validate_entry_module("os; print(1)").is_err());
        assert!(validate_entry_module(".bad").is_err());
    }

    #[test]
    fn relative_cache_target_resolves_under_root() {
        let root = Root::from_existing(Path::new(".")).unwrap();
        let p = resolve_cache_target(&root, "projects/x/tool.exe");
        assert!(p.starts_with(root.path()));
        assert!(p.ends_with(Path::new("projects").join("x").join("tool.exe")));
        let abs = resolve_cache_target(&root, r"D:\ext\tool.exe");
        assert_eq!(abs, PathBuf::from(r"D:\ext\tool.exe"));
    }

    #[test]
    fn empty_entry_does_not_apply() {
        // 仅验证解析逻辑：空 runner 用全局；不实际启动。
        let spec = LaunchSpec {
            kind: "exe".into(),
            target: PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            detach: false,
            env: BTreeMap::new(),
            args_prefix: vec![],
            python_runner: None,
            python_entry: None,
            project_dir: None,
            global_runner: "auto".into(),
            timeout_ms: 0,
        };
        assert!(build_command(&spec).is_ok());
    }
}
