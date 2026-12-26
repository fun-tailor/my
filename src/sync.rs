use crate::categories::Categories;
use crate::config::Config;
use crate::exec::resolve_cache_target;
use crate::manifest::{Manifest, ToolEntry};
use crate::project::{is_reserved, probe_project, read_project, render_my_toml};
use crate::root::Root;
use crate::shimcache::{replace_all, ShimCacheEntry};
use crate::util::{
    ensure_dir, files_equal, native_display, path_key_str, sha1_file, sorted_subdirs, write_text,
};
use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Clone)]
pub struct SyncReport {
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    /// (tool, winner)
    pub shadowed: Vec<(String, String)>,
    pub registered: Vec<String>,
    pub removed: Vec<String>,
}

impl SyncReport {
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }
}

pub(crate) fn has_neighbor_config(exe: &Path) -> Option<String> {
    let dir = exe.parent()?;
    let exe_name = exe.file_name()?.to_string_lossy().to_lowercase();
    let exts = [
        "json", "ini", "toml", "yaml", "yml", "dll", "cfg", "conf", "config", "xml",
    ];
    let mut found = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            if p.file_name()
                .map(|s| s.to_string_lossy().to_lowercase() == exe_name)
                .unwrap_or(false)
            {
                continue;
            }
            // my.toml 是 my 的注册元数据，不是工具运行依赖。
            if p.file_name()
                .map(|s| s.to_string_lossy().eq_ignore_ascii_case("my.toml"))
                .unwrap_or(false)
            {
                continue;
            }
            if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                if exts.contains(&ext.to_lowercase().as_str()) {
                    found.push(p.file_name().unwrap().to_string_lossy().to_string());
                }
            }
        }
    }
    found.sort();
    if found.is_empty() {
        None
    } else {
        Some(found.join(", "))
    }
}

fn project_candidates(
    root: &Root,
    cfg: &Config,
    cats: &Categories,
    project_dir: &Path,
    report: &mut SyncReport,
) -> Vec<ToolEntry> {
    let dir_name = project_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "?".into());
    let toml_path = project_dir.join("my.toml");
    if !toml_path.is_file() {
        match probe_project(project_dir) {
            Some(probe) => {
                if probe.name.eq_ignore_ascii_case("my") {
                    report.errors.push(format!(
                        "项目 {} 探测到工具名 \"my\"；工具/项目名不可为 \"my\"，已跳过",
                        dir_name
                    ));
                    return Vec::new();
                }
                let text = render_my_toml(
                    &probe.name,
                    &probe.kind,
                    &probe.rel_path,
                    true,
                    cfg.resolve.auto_acronym,
                );
                if let Err(e) = write_text(&toml_path, &text) {
                    report.errors.push(format!(
                        "项目 {}：写入自动生成 my.toml 失败: {e:#}",
                        dir_name
                    ));
                    return Vec::new();
                }
                report.notes.push(format!(
                    "自动生成 {}（可编辑补充元数据）",
                    toml_path.display()
                ));
            }
            None => {
                report.warnings.push(format!(
                    "未识别项目 {}：没有 my.toml，也没探测到 exe/.py，已跳过（请手写 my.toml）",
                    dir_name
                ));
                return Vec::new();
            }
        }
    }

    let project = match read_project(&toml_path) {
        Ok(p) => p,
        Err(e) => {
            report
                .errors
                .push(format!("项目 {} 的 my.toml 无效: {e:#}", dir_name));
            return Vec::new();
        }
    };
    if let Some(cat) = &project.package.category {
        if !cats.exists(cat) {
            report.warnings.push(format!(
                "项目 {} 的 category = {:?} 不在 categories.toml 中",
                project.package.name, cat
            ));
        }
    }
    let Some(project_rel) = root.relative_forward(project_dir) else {
        report
            .errors
            .push(format!("项目 {} 不在 root 下，无法计算相对路径", dir_name));
        return Vec::new();
    };

    let mut out = Vec::new();
    for bin in &project.bins {
        if is_reserved(&bin.name) && !bin.behavior.reserved {
            report.warnings.push(format!(
                "工具 {} 与 my 保留字同名，建议在 [bin.behavior] 标 reserved = true；调用请用 `my run {}`",
                bin.name, bin.name
            ));
        }
        if let Some(mode) = &bin.behavior.mode {
            if !crate::config::VALID_MODES.contains(&mode.as_str()) {
                report.errors.push(format!(
                    "工具 {} 的 [bin.behavior].mode = {:?} 无效，已跳过",
                    bin.name, mode
                ));
                continue;
            }
        }
        let target = project_dir.join(bin.path.replace('\\', "/"));
        if !target.is_file() {
            report.errors.push(format!(
                "工具 {} 的目标不存在: {}，已跳过（可运行 `my build {}` 或修正 my.toml）",
                bin.name,
                target.display(),
                bin.name
            ));
            continue;
        }
        let mode = cfg.mode_for(bin.behavior.mode.as_deref()).to_string();
        if bin.kind == "python" && mode != "shim" {
            report.errors.push(format!(
                "工具 {} 是 python 类型，只支持 shim 模式（当前 mode = {:?}），已跳过",
                bin.name, mode
            ));
            continue;
        }
        if mode == "copy" {
            if let Some(neighbors) = has_neighbor_config(&target) {
                report.errors.push(format!(
                    "工具 {} 使用 copy 模式，但 exe 同目录存在配置文件/依赖（{}），会丢失；已跳过，请改用 shim",
                    bin.name, neighbors
                ));
                continue;
            }
        }
        let Some(exe_rel) = root.relative_forward(&target) else {
            report
                .errors
                .push(format!("工具 {} 的目标不在 root 下，已跳过", bin.name));
            continue;
        };
        let (aliases, aliases_auto) = crate::resolve::aliases_from_package(&project.package);
        out.push(ToolEntry {
            name: bin.name.clone(),
            project: Some(project_rel.clone()),
            kind: Some(bin.kind.clone()),
            exe: Some(exe_rel),
            external: None,
            external_path: None,
            portable: Some(true),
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
        });
    }
    out
}

fn resolve_conflicts(candidates: Vec<ToolEntry>) -> (BTreeMap<String, ToolEntry>, Vec<ToolEntry>) {
    let mut groups: BTreeMap<String, Vec<ToolEntry>> = BTreeMap::new();
    for c in candidates {
        groups.entry(c.name.to_lowercase()).or_default().push(c);
    }
    let mut tools = BTreeMap::new();
    let mut shadowed = Vec::new();
    for (_, mut group) in groups {
        group.sort_by_key(|a| a.sort_key());
        let mut winner_idx = 0usize;
        for (i, c) in group.iter().enumerate().skip(1) {
            if c.priority > group[winner_idx].priority {
                winner_idx = i;
            }
        }
        let mut winner = group.remove(winner_idx);
        winner.shim = Some(format!("bin/{}.exe", winner.name));
        winner.shadowed_by = None;
        let winner_name = winner.name.clone();
        let winner_key = winner_name.clone();
        for mut loser in group {
            loser.shim = None;
            loser.shadowed_by = Some(winner_name.clone());
            shadowed.push(loser);
        }
        tools.insert(winner_key, winner);
    }
    shadowed.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.sort_key().cmp(&b.sort_key()))
    });
    (tools, shadowed)
}

fn cache_entry_for(entry: &ToolEntry) -> Result<ShimCacheEntry> {
    let target = entry
        .target_path()
        .with_context(|| format!("工具 {} 缺少目标路径", entry.name))?;
    Ok(ShimCacheEntry {
        kind: entry.kind_str().to_string(),
        mode: entry.shim_mode.clone(),
        target_path: target.to_string(),
        detach: entry.detach,
    })
}

fn is_managed_shim_path(rel: &str) -> bool {
    let key = rel.replace('\\', "/").to_lowercase();
    key.starts_with("bin/") && !key.ends_with("/my.exe") && key != "bin/my.exe"
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

fn path_entry_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn cleanup_old_shims(root: &Root, old_paths: &[String], new_paths: &BTreeSet<String>) {
    for rel in old_paths {
        if !is_managed_shim_path(rel) {
            continue;
        }
        if new_paths.contains(&path_key_str(&root.join_relative(rel).to_string_lossy())) {
            continue;
        }
        let abs = root.join_relative(rel);
        // 用 symlink_metadata，断掉的旧 symlink 也要能清理。
        if path_entry_exists(&abs) {
            let _ = fs::remove_file(&abs);
        }
    }
}

fn current_shim_keys(root: &Root, manifest: &Manifest) -> BTreeSet<String> {
    manifest
        .tools
        .values()
        .filter_map(|e| e.shim.as_deref())
        .map(|rel| path_key_str(&root.join_relative(rel).to_string_lossy()))
        .collect()
}

/// 先在 bin 目录建临时暴露文件，成功后再替换目标；失败时不破坏现有 shim/副本/链接。
fn install_exposure_file<F>(dest: &Path, create: F) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    let parent = dest.parent().context("暴露目标没有父目录")?;
    let file_name = dest
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "tool.exe".to_string());
    let tmp = parent.join(format!(".{file_name}.tmp-{}", std::process::id()));
    if path_entry_exists(&tmp) {
        let _ = fs::remove_file(&tmp);
    }
    if let Err(e) = create(&tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if path_entry_exists(dest) {
        if let Err(e) = fs::remove_file(dest) {
            let _ = fs::remove_file(&tmp);
            return Err(e).with_context(|| {
                format!(
                    "无法替换旧暴露文件 {}（可能正在运行）；本次修改已回滚",
                    dest.display()
                )
            });
        }
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("无法写入暴露文件 {}", dest.display()));
    }
    Ok(())
}

/// 重建单个工具的暴露（shim 硬链接/副本、symlink、copy）。
pub fn create_exposure(root: &Root, entry: &ToolEntry) -> Result<()> {
    let name = &entry.name;
    let bin_dir = root.bin_dir();
    ensure_dir(&bin_dir)?;
    let dest = bin_dir.join(format!("{name}.exe"));
    match entry.shim_mode.as_str() {
        "shim" => {
            let my_exe = root.my_exe();
            if !my_exe.is_file() {
                bail!("{} 不存在，无法创建 shim", my_exe.display());
            }
            // 必须是普通文件（不能是旧 symlink，即使其内容等于 my.exe）。
            if is_regular_file(&dest) && files_equal(&dest, &my_exe) {
                return Ok(());
            }
            install_exposure_file(&dest, |tmp| {
                if fs::hard_link(&my_exe, tmp).is_err() {
                    fs::copy(&my_exe, tmp).with_context(|| {
                        format!("硬链接失败，复制 shim 也失败: {}", dest.display())
                    })?;
                }
                Ok(())
            })?;
            Ok(())
        }
        "copy" => {
            let src = resolve_cache_target(root, entry.target_path().context("缺少目标路径")?);
            if !src.is_file() {
                bail!("copy 源文件不存在: {}", src.display());
            }
            // 普通独立副本且内容一致时复用；旧 symlink（symlink_metadata 不是普通文件）
            // 会在下面被删除并替换为真实副本。copy 模式从不生成硬链接。
            if is_regular_file(&dest) && files_equal(&dest, &src) {
                return Ok(());
            }
            install_exposure_file(&dest, |tmp| {
                fs::copy(&src, tmp)
                    .with_context(|| format!("复制 {} → {} 失败", src.display(), dest.display()))?;
                Ok(())
            })?;
            Ok(())
        }
        "symlink" => {
            let src = resolve_cache_target(root, entry.target_path().context("缺少目标路径")?);
            if !src.is_file() {
                bail!("symlink 目标不存在: {}", src.display());
            }
            install_exposure_file(&dest, |tmp| {
                #[cfg(windows)]
                {
                    std::os::windows::fs::symlink_file(&src, tmp).with_context(|| {
                        format!(
                            "创建符号链接 {} → {} 失败（Windows 需开启开发者模式或管理员权限；建议用 shim）",
                            dest.display(),
                            src.display()
                        )
                    })?;
                }
                #[cfg(not(windows))]
                {
                    std::os::unix::fs::symlink(&src, tmp)?;
                }
                Ok(())
            })?;
            Ok(())
        }
        other => bail!("未知 shim_mode: {}", other),
    }
}

/// 用 manifest.tools 重写 shim_cache、重建暴露并清理旧 shim。返回非致命错误列表。
pub fn rebuild_exposure(
    root: &Root,
    _cfg: &Config,
    manifest: &Manifest,
    old_shim_paths: &[String],
) -> Vec<String> {
    let mut errors = Vec::new();
    let cache_dir = root.shim_cache_dir();
    let mut cache_entries: Vec<(String, ShimCacheEntry)> = Vec::new();
    for (name, entry) in &manifest.tools {
        match cache_entry_for(entry) {
            Ok(c) => cache_entries.push((name.clone(), c)),
            Err(e) => errors.push(format!("工具 {name}: {e:#}")),
        }
    }
    let cache_refs: Vec<(&str, &ShimCacheEntry)> =
        cache_entries.iter().map(|(n, e)| (n.as_str(), e)).collect();
    if let Err(e) = replace_all(&cache_dir, cache_refs) {
        errors.push(format!("写入 shim_cache 失败: {e:#}"));
    }
    for entry in manifest.tools.values() {
        if let Err(e) = create_exposure(root, entry) {
            errors.push(format!("工具 {} 暴露失败: {e:#}", entry.name));
        }
    }
    let new_paths = current_shim_keys(root, manifest);
    cleanup_old_shims(root, old_shim_paths, &new_paths);
    errors
}

fn write_manifest_and_rebuild(
    root: &Root,
    cfg: &Config,
    manifest: &mut Manifest,
    old_shim_paths: &[String],
) -> Result<Vec<String>> {
    manifest.save(&root.manifest_path())?;
    Ok(rebuild_exposure(root, cfg, manifest, old_shim_paths))
}

/// 校验 `<root>/bin/my.exe` 存在且哈希与当前运行的 my.exe 一致（未被工具覆盖）。
pub fn check_my_exe_matches(disk: &Path, running: &Path) -> std::result::Result<(), String> {
    if !disk.is_file() {
        return Err(format!(
            "{} 不存在；请重新运行 `my init-root`，否则无法生成 shim",
            native_display(disk)
        ));
    }
    let disk_hash = sha1_file(disk).map_err(|e| format!("无法读取 {}: {e:#}", disk.display()))?;
    let running_hash = sha1_file(running)
        .map_err(|e| format!("无法读取当前 my.exe {}: {e:#}", running.display()))?;
    if disk_hash != running_hash {
        return Err(format!(
            "{} 的哈希与当前运行的 my.exe 不一致（可能被其他工具覆盖）；请重新运行 `my init-root` 恢复后再 sync",
            native_display(disk)
        ));
    }
    Ok(())
}

/// `my sync` 主流程。`external_override` 供 `my add` 提供合并后的外部引用列表。
pub fn sync(
    root: &Root,
    cfg: &Config,
    cats: &Categories,
    external_override: Option<Vec<ToolEntry>>,
) -> Result<SyncReport> {
    ensure_dir(&root.projects_dir())?;
    ensure_dir(&root.meta_dir())?;
    let old = Manifest::load_or_empty(&root.manifest_path())?;
    let old_shims = old.active_paths();
    let mut report = SyncReport::default();
    let my_exe_ok = match std::env::current_exe() {
        Ok(running) => match check_my_exe_matches(&root.my_exe(), &running) {
            Ok(()) => true,
            Err(msg) => {
                report.errors.push(msg);
                false
            }
        },
        Err(e) => {
            report.errors.push(format!(
                "无法定位当前运行的 my.exe 以校验 bin/my.exe 哈希: {e}"
            ));
            false
        }
    };

    let mut candidates: Vec<ToolEntry> = match external_override {
        Some(ext) => ext,
        None => old.external_candidates(),
    };
    // 外部引用路径缺失：保留引用并报告；不静默丢弃。
    for e in candidates.iter_mut() {
        e.external = Some(true);
        if e.portable.is_none() {
            e.portable = Some(false);
        }
        let target = e.external_path.as_deref().unwrap_or("");
        if target.is_empty() || !Path::new(target).is_file() {
            report.errors.push(format!(
                "外部引用 {} 不可达: {}（源文件可能已移动；请重新 `my add` 或改用 --copy）",
                e.name, target
            ));
        }
    }

    for dir in sorted_subdirs(&root.projects_dir())? {
        let mut entries = project_candidates(root, cfg, cats, &dir, &mut report);
        candidates.append(&mut entries);
    }

    let (tools, shadowed) = resolve_conflicts(candidates);
    for s in &shadowed {
        if let Some(winner) = &s.shadowed_by {
            report.shadowed.push((s.name.clone(), winner.clone()));
        }
    }
    report.registered = tools.keys().cloned().collect();

    let mut manifest = Manifest {
        version: 1,
        generated_at: None,
        tools,
        shadowed,
    };
    let alias_res = crate::resolve::resolve_aliases(manifest.tools.values(), cfg);
    report.warnings.extend(alias_res.warnings);
    manifest.save(&root.manifest_path())?;

    // shim_cache
    let mut cache_entries: Vec<(String, ShimCacheEntry)> = Vec::new();
    for (name, entry) in &manifest.tools {
        match cache_entry_for(entry) {
            Ok(c) => cache_entries.push((name.clone(), c)),
            Err(e) => report.errors.push(format!("工具 {name}: {e:#}")),
        }
    }
    let cache_refs: Vec<(&str, &ShimCacheEntry)> =
        cache_entries.iter().map(|(n, e)| (n.as_str(), e)).collect();
    replace_all(&root.shim_cache_dir(), cache_refs)?;

    // 暴露
    for entry in manifest.tools.values() {
        // 外部引用不可达已报告；避免重复暴露错误堆叠。
        if entry.is_external() {
            let target = entry.external_path.as_deref().unwrap_or("");
            if !target.is_empty() && !Path::new(target).is_file() {
                continue;
            }
        }
        // shim 缺失已由上方统一报错，避免每个工具重复刷屏。
        if entry.shim_mode == "shim" && !my_exe_ok {
            continue;
        }
        if let Err(e) = create_exposure(root, entry) {
            report
                .errors
                .push(format!("工具 {} 暴露失败: {e:#}", entry.name));
        }
    }

    let new_paths = current_shim_keys(root, &manifest);
    cleanup_old_shims(root, &old_shims, &new_paths);
    Ok(report)
}

/// 从 manifest 中移除一个工具（不重扫 projects），并重建其余暴露。
pub fn remove_tool(root: &Root, cfg: &Config, name: &str) -> Result<Option<ToolEntry>> {
    let mut manifest = Manifest::load_or_empty(&root.manifest_path())?;
    let old_shims = manifest.active_paths();
    let removed = manifest.remove_name(name);
    if removed.is_none() {
        return Ok(None);
    }
    let errors = write_manifest_and_rebuild(root, cfg, &mut manifest, &old_shims)?;
    if !errors.is_empty() {
        bail!(
            "工具已从 manifest 移除，但重建时出错: {}",
            errors.join("; ")
        );
    }
    Ok(removed)
}

/// 修改 manifest 并重建（供 link / relocate 使用）。
pub fn save_and_rebuild(
    root: &Root,
    cfg: &Config,
    manifest: &mut Manifest,
    old_shim_paths: &[String],
) -> Result<Vec<String>> {
    write_manifest_and_rebuild(root, cfg, manifest, old_shim_paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, project: &str, priority: u32, mode: &str) -> ToolEntry {
        ToolEntry {
            name: name.into(),
            project: Some(project.into()),
            kind: Some("exe".into()),
            exe: Some(format!("{project}/{name}.exe")),
            external: None,
            external_path: None,
            portable: None,
            shim: Some(format!("bin/{name}.exe")),
            shim_mode: mode.into(),
            category: None,
            keywords: vec![],
            aliases: vec![],
            aliases_auto: true,
            description: String::new(),
            detach: false,
            reserved: false,
            priority,
            simplify: true,
            shadow: false,
            shadowed_by: None,
        }
    }

    #[test]
    fn conflict_priority_then_stable_path() {
        let cands = vec![
            entry("x", "projects/b", 10, "shim"),
            entry("x", "projects/a", 10, "shim"),
            entry("y", "projects/c", 5, "shim"),
            entry("y", "projects/d", 20, "shim"),
        ];
        let (tools, shadowed) = resolve_conflicts(cands);
        assert_eq!(tools["x"].project.as_deref(), Some("projects/a"));
        assert_eq!(tools["y"].project.as_deref(), Some("projects/d"));
        assert_eq!(shadowed.len(), 2);
        assert!(shadowed.iter().all(|s| s.shim.is_none()));
        let x_loser = shadowed.iter().find(|s| s.name == "x").unwrap();
        assert_eq!(x_loser.shadowed_by.as_deref(), Some("x"));
    }

    #[test]
    fn managed_path_ignores_my() {
        assert!(!is_managed_shim_path("bin/my.exe"));
        assert!(is_managed_shim_path("bin/tree.exe"));
        assert!(!is_managed_shim_path("_meta/shim_cache/tree"));
    }

    #[test]
    fn my_exe_must_match_running_hash() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-tmp");
        fs::create_dir_all(&base).unwrap();
        let dir = base.join(format!(
            "myhash-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let disk = dir.join("my.exe");
        let running = dir.join("running.exe");
        assert!(check_my_exe_matches(&disk, &running)
            .unwrap_err()
            .contains("不存在"));
        fs::write(&disk, b"aaaa").unwrap();
        fs::write(&running, b"aaaa").unwrap();
        assert!(check_my_exe_matches(&disk, &running).is_ok());
        fs::write(&disk, b"bbbb").unwrap();
        assert!(check_my_exe_matches(&disk, &running)
            .unwrap_err()
            .contains("哈希"));
        let _ = fs::remove_dir_all(&dir);
    }
}
