use crate::categories::Categories;
use crate::config::{Config, VALID_MODES};
use crate::exec::resolve_cache_target;
use crate::manifest::{Manifest, ToolEntry};
use crate::project::{
    find_my_toml_up, probe_project, read_project, render_empty_toml, render_my_toml,
    validate_project_dir_name,
};
use crate::root::Root;
use crate::sync::{has_neighbor_config, remove_tool, save_and_rebuild, sync, SyncReport};
use crate::util::{display_path, ensure_dir, path_key, write_text};
use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct InitProjectOutcome {
    pub path: PathBuf,
    pub name: String,
    pub kind: String,
    pub target: String,
    pub probed: bool,
}

/// `my init`：在当前目录探测并生成 my.toml。
pub fn init_project(dir: &Path, force: bool, auto_acronym: bool) -> Result<InitProjectOutcome> {
    let path = dir.join("my.toml");
    if path.exists() && !force {
        bail!("{} 已存在；如需覆盖请加 --force", path.display());
    }
    let (name, kind, target, probed) = match probe_project(dir) {
        Some(p) => (p.name, p.kind, p.rel_path, true),
        None => {
            let name = dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "mytool".to_string());
            (
                name.clone(),
                "exe".to_string(),
                format!("{name}.exe"),
                false,
            )
        }
    };
    let text = if probed {
        render_my_toml(&name, &kind, &target, false, auto_acronym)
    } else {
        render_empty_toml(&name, auto_acronym)
    };
    if name.eq_ignore_ascii_case("my") {
        bail!("工具/项目名不可为 \"my\"，请改名目录或目标可执行文件后再运行 `my init`");
    }
    write_text(&path, &text)?;
    Ok(InitProjectOutcome {
        path,
        name,
        kind,
        target,
        probed,
    })
}

pub fn reset_categories(root: &Root) -> Result<()> {
    ensure_dir(&root.meta_dir())?;
    write_text(
        &root.categories_path(),
        crate::config::DEFAULT_CATEGORIES_TOML,
    )
}

#[derive(Debug)]
pub struct AddOutcome {
    pub copied: bool,
    pub in_projects: bool,
    pub dest: Option<PathBuf>,
    pub report: SyncReport,
}

fn external_entry_for_bin(
    cfg: &Config,
    project: &crate::project::ProjectFile,
    external_dir: &Path,
    bin: &crate::project::BinSpec,
) -> Result<ToolEntry> {
    let target = external_dir.join(bin.path.replace('\\', "/"));
    if !target.is_file() {
        bail!("工具 {} 的目标不存在: {}", bin.name, target.display());
    }
    let mode = cfg.mode_for(bin.behavior.mode.as_deref()).to_string();
    if bin.kind == "python" && mode != "shim" {
        bail!(
            "工具 {} 是 python 类型，只支持 shim 模式（当前 mode = {:?}）",
            bin.name,
            mode
        );
    }
    if mode == "copy" {
        if let Some(neighbors) = has_neighbor_config(&target) {
            bail!(
                "工具 {} 使用 copy 模式，但 exe 同目录存在配置/依赖（{}）；请改用 shim",
                bin.name,
                neighbors
            );
        }
    }
    let abs = fs::canonicalize(&target).unwrap_or(target);
    let abs_display = display_path(&abs);
    let (aliases, aliases_auto) = crate::resolve::aliases_from_package(&project.package);
    Ok(ToolEntry {
        name: bin.name.clone(),
        project: None,
        kind: Some(bin.kind.clone()),
        exe: None,
        external: Some(true),
        external_path: Some(abs_display),
        portable: Some(false),
        shim: Some(format!("bin/{}.exe", bin.name)),
        shim_mode: mode,
        category: project.package.category.clone(),
        keywords: project.package.keywords.clone(),
        aliases,
        aliases_auto,
        description: project.package.description.clone(),
        detach: bin.behavior.detach,
        reserved: bin.behavior.reserved,
        priority: bin.behavior.priority,
        simplify: bin.behavior.simplify,
        shadow: bin.behavior.shadow,
        shadowed_by: None,
    })
}

fn skip_copy_dir(name: &str) -> bool {
    matches!(
        name.to_lowercase().as_str(),
        "target"
            | ".git"
            | ".hg"
            | ".svn"
            | ".venv"
            | "venv"
            | "__pycache__"
            | "node_modules"
            | ".mypy_cache"
            | ".pytest_cache"
    )
}

fn is_python_non_code_root_file(name: &str) -> bool {
    if name.eq_ignore_ascii_case("my.toml") {
        return false;
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_lowercase());
    !matches!(
        ext.as_deref(),
        Some("exe" | "dll" | "pyd" | "pyc" | "pyo" | "so" | "dylib" | "o" | "obj" | "a" | "lib")
    )
}

fn copy_python_sources(src_dir: &Path, dest_dir: &Path) -> Result<()> {
    // 先收集所有应复制的文件：全部 *.py，以及与任一 .py 同目录的非代码文件。
    let mut files: Vec<(PathBuf, String, bool)> = Vec::new();
    for entry in WalkDir::new(src_dir)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            if e.file_type().is_dir() {
                return !skip_copy_dir(&e.file_name().to_string_lossy());
            }
            true
        })
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        let rel = p.strip_prefix(src_dir).unwrap_or(p).to_path_buf();
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let is_py = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("py"))
            == Some(true);
        files.push((rel, name, is_py));
    }

    let py_dirs: BTreeSet<PathBuf> = files
        .iter()
        .filter(|(_, _, is_py)| *is_py)
        .map(|(rel, _, _)| rel.parent().unwrap_or_else(|| Path::new("")).to_path_buf())
        .collect();

    for (rel, name, is_py) in files {
        if !is_py {
            let dir = rel.parent().unwrap_or_else(|| Path::new(""));
            if !py_dirs.contains(dir) || !is_python_non_code_root_file(&name) {
                continue;
            }
        }
        let src = src_dir.join(&rel);
        let dst = dest_dir.join(&rel);
        if let Some(parent) = dst.parent() {
            ensure_dir(parent)?;
        }
        fs::copy(&src, &dst)
            .with_context(|| format!("复制 {} → {} 失败", src.display(), dst.display()))?;
    }
    Ok(())
}

fn list_exe_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("exe"))
                    == Some(true)
            {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn copy_rel_file(src_root: &Path, dest_root: &Path, rel: &Path) -> Result<()> {
    let src = src_root.join(rel);
    let dst = dest_root.join(rel);
    if let Some(parent) = dst.parent() {
        ensure_dir(parent)?;
    }
    fs::copy(&src, &dst)
        .with_context(|| format!("复制 {} → {} 失败", src.display(), dst.display()))?;
    Ok(())
}

/// 旧外部引用是否属于本次 `my add` 的同一项目目录（避免重复 add 后改名/删 bin 留下陈旧项）。
fn external_belongs_to_dir(entry: &ToolEntry, dir: &Path, toml_path: &Path) -> bool {
    let Some(p) = entry.external_path.as_deref() else {
        return false;
    };
    let target = Path::new(p);
    let dir_key = path_key(dir);
    let k = path_key(target);
    if !(k == dir_key || k.starts_with(&format!("{dir_key}/"))) {
        return false;
    }
    match crate::project::find_my_toml_up(target) {
        Some(found) => path_key(&found) == path_key(toml_path),
        None => true,
    }
}

/// `my add [--copy] [dir]`。
pub fn add_project(
    root: &Root,
    cfg: &Config,
    cats: &Categories,
    dir: &Path,
    copy: bool,
) -> Result<AddOutcome> {
    let dir = fs::canonicalize(dir).with_context(|| format!("无法定位目录 {}", dir.display()))?;
    let toml_path = dir.join("my.toml");
    if !toml_path.is_file() {
        bail!(
            "{} 中没有 my.toml；请先在该目录运行 `my init`",
            dir.display()
        );
    }
    let project = read_project(&toml_path)?;

    // 先确认所有目标存在，再做副作用。
    for bin in &project.bins {
        let target = dir.join(bin.path.replace('\\', "/"));
        if !target.is_file() {
            bail!("工具 {} 的目标不存在: {}", bin.name, target.display());
        }
        if target.starts_with(root.path()) {
            // 已在 root 内的项目更推荐放 projects/ 让 sync 管理；仍允许引用，但给出语义即可。
        }
    }

    // 目录已经位于 projects/ 内：由 sync 直接扫描注册，--copy 也不再复制自己。
    let projects_key = path_key(&root.projects_dir());
    let dir_key = path_key(&dir);
    if dir_key == projects_key {
        bail!("不能把 projects 目录本身当作项目；请把工具项目放到 projects/<项目>/ 下");
    }
    if dir_key.starts_with(&format!("{projects_key}/")) {
        let report = sync(root, cfg, cats, None)?;
        return Ok(AddOutcome {
            copied: false,
            in_projects: true,
            dest: Some(dir),
            report,
        });
    }

    if copy {
        validate_project_dir_name(&project.package.name)?;
        let dest = root.projects_dir().join(&project.package.name);
        if dest.exists() {
            bail!(
                "目标项目目录已存在: {}；请先移除/改名后再 --copy",
                dest.display()
            );
        }
        ensure_dir(&dest)?;
        let rollback = |dest: &Path| {
            let _ = fs::remove_dir_all(dest);
        };
        if let Err(e) = (|| -> Result<()> {
            write_text(&dest.join("my.toml"), &fs::read_to_string(&toml_path)?)?;
            let mut python_copied = false;
            let mut copied_exes: BTreeSet<String> = BTreeSet::new();

            // exe 类工具：复制 [[bin]] 声明目标，以及项目根和声明目标同目录下的全部 *.exe
            // （SPEC §10.3：复制当前目录的可执行文件，只复制 *.exe）。
            for bin in project.bins.iter().filter(|b| b.kind != "python") {
                let rel_clean = bin.path.replace('\\', "/");
                let rel = Path::new(&rel_clean);
                if copied_exes.insert(rel_clean.to_lowercase()) {
                    copy_rel_file(&dir, &dest, rel)?;
                }
                if let Some(src_parent) = dir.join(rel).parent().map(|p| p.to_path_buf()) {
                    for exe in list_exe_files(&src_parent) {
                        let rel_exe = exe.strip_prefix(&dir).unwrap_or(&exe);
                        let key = display_path(rel_exe).to_lowercase();
                        if copied_exes.insert(key) {
                            copy_rel_file(&dir, &dest, rel_exe)?;
                        }
                    }
                }
            }
            for exe in list_exe_files(&dir) {
                let rel_exe = exe.strip_prefix(&dir).unwrap_or(&exe);
                let key = display_path(rel_exe).to_lowercase();
                if copied_exes.insert(key) {
                    copy_rel_file(&dir, &dest, rel_exe)?;
                }
            }
            for bin in project.bins.iter().filter(|b| b.kind == "python") {
                if !python_copied {
                    copy_python_sources(&dir, &dest)?;
                    python_copied = true;
                }
                // 确保入口文件（即使扩展名大小写异常）也被复制。
                let rel_clean = bin.path.replace('\\', "/");
                let rel = Path::new(&rel_clean);
                let dst = dest.join(rel);
                if !dst.is_file() {
                    copy_rel_file(&dir, &dest, rel)?;
                }
            }
            Ok(())
        })() {
            rollback(&dest);
            return Err(e);
        }
        // 若之前用默认外部引用注册过同一来源，--copy 后应换成可迁移项目，
        // 避免旧外部引用作为 shadowed 残留。
        let old = Manifest::load_or_empty(&root.manifest_path())?;
        let mut external = old.external_candidates();
        external.retain(|e| {
            let Some(p) = e.external_path.as_deref() else {
                return true;
            };
            let k = path_key(Path::new(p));
            !(k == dir_key || k.starts_with(&format!("{dir_key}/")))
        });
        let report = sync(root, cfg, cats, Some(external))?;
        return Ok(AddOutcome {
            copied: true,
            in_projects: true,
            dest: Some(dest),
            report,
        });
    }

    // 默认：外部引用。先构造候选，再并入已有外部引用并交给 sync 统一做冲突处理/暴露。
    let mut fresh = Vec::new();
    for bin in &project.bins {
        fresh.push(external_entry_for_bin(cfg, &project, &dir, bin)?);
    }
    let old = Manifest::load_or_empty(&root.manifest_path())?;
    let fresh_ids: std::collections::BTreeSet<String> =
        fresh.iter().map(|e| e.identity()).collect();
    let mut external = old.external_candidates();
    external.retain(|e| {
        !fresh_ids.contains(&e.identity()) && !external_belongs_to_dir(e, &dir, &toml_path)
    });
    external.extend(fresh);
    let report = sync(root, cfg, cats, Some(external))?;
    Ok(AddOutcome {
        copied: false,
        in_projects: false,
        dest: None,
        report,
    })
}

/// 找到 manifest 条目对应的 my.toml（项目位于 root 内，外部引用向上查找）。
pub fn my_toml_for_entry(root: &Root, entry: &ToolEntry) -> Option<PathBuf> {
    if entry.is_external() {
        let target = PathBuf::from(entry.external_path.as_deref()?);
        find_my_toml_up(&target)
    } else {
        let proj = entry.project.as_deref()?;
        let p = root.join_relative(proj).join("my.toml");
        p.is_file().then_some(p)
    }
}

fn target_for_entry(root: &Root, entry: &ToolEntry) -> Result<PathBuf> {
    let t = entry.target_path().context("工具缺少目标路径")?;
    Ok(resolve_cache_target(root, t))
}

/// 用 toml_edit 只改 `[bin.behavior].mode`，保留注释与其他字段。
pub fn set_bin_mode_in_toml(toml_path: &Path, bin_name: &str, mode: &str) -> Result<()> {
    let text = fs::read_to_string(toml_path)
        .with_context(|| format!("无法读取 {}", toml_path.display()))?;
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("解析 {} 失败", toml_path.display()))?;
    let bins = doc
        .get_mut("bin")
        .and_then(|item| item.as_array_of_tables_mut())
        .with_context(|| format!("{} 中没有 [[bin]] 数组", toml_path.display()))?;
    let mut found = false;
    for table in bins.iter_mut() {
        let name_match = table
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.eq_ignore_ascii_case(bin_name))
            == Some(true);
        if !name_match {
            continue;
        }
        found = true;
        let behavior_item = table
            .entry("behavior")
            .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
        match behavior_item {
            toml_edit::Item::Table(t) => {
                t["mode"] = toml_edit::value(mode);
            }
            toml_edit::Item::Value(toml_edit::Value::InlineTable(t)) => {
                t.insert("mode", toml_edit::Value::from(mode));
            }
            _ => bail!("工具 {} 的 [bin.behavior] 不是表", bin_name),
        }
        break;
    }
    if !found {
        bail!(
            "{} 中找不到 [[bin]] name = {:?}",
            toml_path.display(),
            bin_name
        );
    }
    write_text(toml_path, &doc.to_string())
}

/// `my link <tool> --mode M`。
pub fn link_tool(
    root: &Root,
    cfg: &Config,
    cats: &Categories,
    name: &str,
    mode: &str,
) -> Result<SyncReport> {
    if !VALID_MODES.contains(&mode) {
        bail!("无效模式 {:?}，可选: {}", mode, VALID_MODES.join(" | "));
    }
    let mut manifest = Manifest::load_or_empty(&root.manifest_path())?;
    let entry = manifest
        .find_active(name)
        .cloned()
        .with_context(|| format!("没有已注册的工具 {}", name))?;
    let name = entry.name.clone();
    if entry.kind_str() == "python" && mode != "shim" {
        bail!("Python 工具 {} 只支持 shim 模式", name);
    }
    let target = target_for_entry(root, &entry)?;
    if !target.is_file() {
        bail!(
            "工具 {} 的目标不存在: {}（若是外部引用，请重新 `my add` 或改用 `--copy`）",
            name,
            target.display()
        );
    }
    if mode == "copy" {
        if let Some(neighbors) = has_neighbor_config(&target) {
            bail!(
                "工具 {} 的 exe 同目录存在配置/依赖（{}）；copy 模式会丢失它们，请改用 shim",
                name,
                neighbors
            );
        }
    }
    let toml_path = my_toml_for_entry(root, &entry);
    if entry.is_external() {
        // 外部引用：manifest 是持久注册处；如果源 my.toml 存在也顺手同步 mode。
        if let Some(tp) = &toml_path {
            if let Err(e) = set_bin_mode_in_toml(tp, &name, mode) {
                eprintln!(
                    "警告：未能更新外部 my.toml（{}），仅更新 manifest: {e:#}",
                    tp.display()
                );
            }
        }
        let old_shims = manifest.active_paths();
        for e in manifest.tools.values_mut() {
            if e.name.eq_ignore_ascii_case(&name) && e.is_external() {
                e.shim_mode = mode.to_string();
            }
        }
        for e in manifest.shadowed.iter_mut() {
            if e.name.eq_ignore_ascii_case(&name) && e.is_external() {
                e.shim_mode = mode.to_string();
            }
        }
        let errors = save_and_rebuild(root, cfg, &mut manifest, &old_shims)?;
        let report = SyncReport {
            registered: manifest.tools.keys().cloned().collect(),
            errors,
            ..Default::default()
        };
        return Ok(report);
    }

    let Some(toml_path) = toml_path else {
        bail!("找不到工具 {} 对应的项目 my.toml", name);
    };
    set_bin_mode_in_toml(&toml_path, &name, mode)?;
    sync(root, cfg, cats, None)
}

/// `my edit <tool>`：打开对应 my.toml。
pub fn edit_tool(root: &Root, name: &str) -> Result<PathBuf> {
    let manifest = Manifest::load_or_empty(&root.manifest_path())?;
    let entry = manifest
        .find_active(name)
        .with_context(|| format!("没有已注册的工具 {}", name))?;
    let toml_path = my_toml_for_entry(root, entry)
        .with_context(|| format!("找不到工具 {} 对应的 my.toml", name))?;
    if let Ok(text) = fs::read_to_string(&toml_path) {
        if text.starts_with("# auto-generated") {
            eprintln!(
                "提示：{} 由 `my sync` 自动生成，可直接编辑补充 category/keywords/description 等元数据",
                toml_path.display()
            );
        }
    }
    let editor = std::env::var_os("VISUAL")
        .or_else(|| std::env::var_os("EDITOR"))
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad.exe".to_string()
            } else {
                "vi".to_string()
            }
        });
    // 支持 EDITOR="code --wait" 这类简单形式。
    let parts: Vec<&str> = editor.split_whitespace().collect();
    if parts.is_empty() {
        bail!("编辑器命令为空");
    }
    let status = Command::new(parts[0])
        .args(&parts[1..])
        .arg(&toml_path)
        .status()
        .with_context(|| format!("启动编辑器 {} 失败", editor))?;
    if !status.success() {
        bail!("编辑器退出码非 0: {:?}", status.code());
    }
    Ok(toml_path)
}

/// `my build [tool]`；无 tool 时构建当前目录所在项目。
pub fn build_project(root: &Root, tool: Option<&str>, cwd: &Path) -> Result<i32> {
    let toml_path = match tool {
        Some(name) => {
            let manifest = Manifest::load_or_empty(&root.manifest_path())?;
            let entry = manifest
                .find_active(name)
                .with_context(|| format!("没有已注册的工具 {}", name))?;
            my_toml_for_entry(root, entry)
                .with_context(|| format!("找不到工具 {} 对应的 my.toml", name))?
        }
        None => find_my_toml_up(cwd).context(
            "当前目录及其上级没有 my.toml；用法: `my build <tool>` 或进入项目目录后 `my build`",
        )?,
    };
    let project = read_project(&toml_path)?;
    let build = project.build_spec().with_context(|| {
        format!(
            "{} 没有配置 [build].cmd（例如 cmd = \"cargo build --release\"）",
            toml_path.display()
        )
    })?;
    let project_dir = toml_path.parent().context("my.toml 没有父目录")?;
    let work_dir = project_dir.join(build.cwd.replace('\\', "/"));
    if !work_dir.is_dir() {
        bail!("[build].cwd 不存在: {}", work_dir.display());
    }
    let status = if cfg!(windows) {
        Command::new("cmd.exe")
            .arg("/C")
            .arg(&build.cmd)
            .current_dir(&work_dir)
            .status()
            .with_context(|| format!("执行构建命令失败: {}", build.cmd))?
    } else {
        Command::new("sh")
            .arg("-c")
            .arg(&build.cmd)
            .current_dir(&work_dir)
            .status()
            .with_context(|| format!("执行构建命令失败: {}", build.cmd))?
    };
    Ok(status.code().unwrap_or(1))
}

/// `my remove <tool>`：按 manifest 精确移除并删 shim。
pub fn remove(root: &Root, cfg: &Config, name: &str) -> Result<Option<ToolEntry>> {
    remove_tool(root, cfg, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_dirs() {
        assert!(skip_copy_dir("target"));
        assert!(skip_copy_dir("__pycache__"));
        assert!(!skip_copy_dir("src"));
    }
}
