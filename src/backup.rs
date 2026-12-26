use crate::categories::Categories;
use crate::config::{Config, VALID_MODES};
use crate::exec::resolve_cache_target;
use crate::manifest::{Manifest, ToolEntry};
use crate::path_env::{add_bin_to_user_path, path_contains_bin, relocate_user_path, UserPathStore};
use crate::root::Root;
use crate::shimcache::read_entry;
use crate::sync::rebuild_exposure;
use crate::util::{
    display_path, files_equal, now_compact, path_key, path_key_str, root_has_risky_chars,
    strip_verbatim,
};
use anyhow::{Context, Result};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct CheckItem {
    pub level: Level,
    pub message: String,
}

impl CheckItem {
    pub fn ok(msg: impl Into<String>) -> Self {
        Self {
            level: Level::Ok,
            message: msg.into(),
        }
    }
    pub fn warn(msg: impl Into<String>) -> Self {
        Self {
            level: Level::Warn,
            message: msg.into(),
        }
    }
    pub fn error(msg: impl Into<String>) -> Self {
        Self {
            level: Level::Error,
            message: msg.into(),
        }
    }
    pub fn symbol(&self) -> &'static str {
        match self.level {
            Level::Ok => "✓",
            Level::Warn => "!",
            Level::Error => "✗",
        }
    }
}

pub fn print_checks(items: &[CheckItem], out: &mut dyn Write) -> io::Result<()> {
    for it in items {
        writeln!(out, "{} {}", it.symbol(), it.message)?;
    }
    Ok(())
}

pub fn checks_has_errors(items: &[CheckItem]) -> bool {
    items.iter().any(|i| i.level == Level::Error)
}

pub fn count_levels(items: &[CheckItem]) -> (usize, usize, usize) {
    let mut ok = 0;
    let mut warn = 0;
    let mut err = 0;
    for i in items {
        match i.level {
            Level::Ok => ok += 1,
            Level::Warn => warn += 1,
            Level::Error => err += 1,
        }
    }
    (ok, warn, err)
}

/// `my backup path`。
pub fn add_path<S: UserPathStore>(root: &Root, store: &S) -> Result<bool> {
    add_bin_to_user_path(store, &root.bin_dir())
}

/// 把 old_root 下的绝对路径前缀替换为 new_root（大小写不敏感，仅 Windows 风格分隔符归一）。
pub fn remap_path_under(path: &str, old_root: &str, new_root: &str) -> String {
    if old_root.trim().is_empty() {
        return path.to_string();
    }
    let normalized = display_path(Path::new(path));
    let old_norm = display_path(Path::new(old_root));
    let new_norm = display_path(Path::new(new_root));
    let p_low = normalized.to_lowercase();
    let o_low = old_norm.to_lowercase();
    if p_low == o_low {
        return new_norm;
    }
    let prefix = format!("{}/", o_low.trim_end_matches('/'));
    if p_low.starts_with(&prefix) {
        let rest = &normalized[prefix.len()..];
        return format!("{}/{}", new_norm.trim_end_matches('/'), rest);
    }
    path.to_string()
}

#[derive(Debug, Default, Clone)]
pub struct RelocateOutcome {
    pub old_root: String,
    pub new_root: String,
    pub path_changed: bool,
    pub path_error: Option<String>,
    pub remapped_paths: usize,
    pub broken_external: Vec<String>,
    pub exposure_errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// `my backup relocate`：以 current_exe 推出的 root 为准重写绝对路径并重建 shim。
pub fn relocate<S: UserPathStore>(root: &Root, store: &S) -> Result<RelocateOutcome> {
    let mut cfg = Config::load(&root.config_path())?;
    let mut manifest = Manifest::load_or_empty(&root.manifest_path())?;
    let old_root = cfg.root.root.clone();
    let mut out = RelocateOutcome {
        old_root: old_root.clone(),
        new_root: root.display().to_string(),
        ..Default::default()
    };

    // 1. config：python runner 若在旧 root 下则重映射
    if !old_root.is_empty() {
        let remapped_runner = remap_path_under(&cfg.python.runner, &old_root, root.display());
        if remapped_runner != cfg.python.runner {
            cfg.python.runner = remapped_runner;
        }
    }
    cfg.root.root = root.display().to_string();
    cfg.root.root_hash = root.hash().to_string();
    cfg.validate()?;
    crate::config::write_config(&root.config_path(), &cfg)?;

    // 2. PATH：仅当旧 bin 存在于用户 PATH 时替换
    if !old_root.is_empty() {
        let old_bin = Path::new(&old_root).join("bin");
        match relocate_user_path(store, &old_bin, &root.bin_dir()) {
            Ok(changed) => out.path_changed = changed,
            Err(e) => out.path_error = Some(format!("{e:#}")),
        }
    }
    if root_has_risky_chars(root.display()) {
        out.warnings.push(format!(
            "路径含非 ASCII 或空格（{}）：部分工具对非 ASCII 路径支持不佳，建议迁移到纯 ASCII 无空格路径。",
            root.display()
        ));
    }

    // 3. manifest：外部引用绝对路径若在旧 root 下则重映射
    let old_shims = manifest.active_paths();
    let mut rewrite = |e: &mut ToolEntry| {
        if !e.is_external() {
            return;
        }
        let mut changed = false;
        if let Some(p) = e.external_path.clone() {
            let np = remap_path_under(&p, &old_root, root.display());
            if np != p {
                e.external_path = Some(np);
                changed = true;
            }
        }
        if let Some(p) = e.exe.clone() {
            let np = remap_path_under(&p, &old_root, root.display());
            if np != p {
                e.exe = Some(np);
                changed = true;
            }
        }
        if changed {
            out.remapped_paths += 1;
        }
    };
    for e in manifest.tools.values_mut() {
        rewrite(e);
    }
    for e in manifest.shadowed.iter_mut() {
        rewrite(e);
    }

    // 检查外部引用可达性
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for e in manifest
        .tools
        .values()
        .chain(manifest.shadowed.iter())
        .filter(|e| e.is_external())
    {
        if let Some(p) = e.external_path.as_deref() {
            let key = path_key_str(p);
            if seen.insert(key) && !Path::new(p).is_file() {
                out.broken_external.push(format!("{} → {}", e.name, p));
            }
        }
    }

    manifest.save(&root.manifest_path())?;
    out.exposure_errors = rebuild_exposure(root, &cfg, &manifest, &old_shims);
    Ok(out)
}

fn target_abs(root: &Root, e: &ToolEntry) -> Option<PathBuf> {
    e.target_path().map(|t| resolve_cache_target(root, t))
}

/// 体检核心：backup check / doctor / wizard 共用。
pub fn run_checks(
    root: &Root,
    cfg: &Config,
    cats: &Categories,
    manifest: &Manifest,
    store: &dyn UserPathStore,
) -> Vec<CheckItem> {
    let mut items = Vec::new();

    // PATH
    match store.read() {
        Ok(val) => {
            if path_contains_bin(val.as_ref().map(|v| v.value.as_str()), &root.bin_dir()) {
                items.push(CheckItem::ok(format!(
                    "PATH 包含 {}",
                    display_path(&root.bin_dir())
                )));
            } else {
                items.push(CheckItem::error(format!(
                    "PATH 未包含 {}；运行 `my backup path` 修复",
                    display_path(&root.bin_dir())
                )));
            }
        }
        Err(e) => items.push(CheckItem::error(format!("无法读取用户 PATH: {e:#}"))),
    }

    // root 一致性
    if cfg.root_is_consistent(root) {
        items.push(CheckItem::ok(format!("root 一致: {}", root.display())));
    } else {
        items.push(CheckItem::error(format!(
            "root 不一致：记录 {}（{}），当前 {}（{}）；运行 `my backup relocate`",
            if cfg.root.root.is_empty() {
                "<未记录>"
            } else {
                cfg.root.root.as_str()
            },
            if cfg.root.root_hash.is_empty() {
                "无 hash"
            } else {
                cfg.root.root_hash.as_str()
            },
            root.display(),
            root.hash()
        )));
    }

    // 非 ASCII / 空格
    if root_has_risky_chars(root.display()) {
        items.push(CheckItem::warn(format!(
            "路径含非 ASCII 或空格（{}），部分工具（旧版 python、C++ 运行时）兼容性较差，建议用纯 ASCII 无空格路径",
            root.display()
        )));
    }

    // my.exe
    if root.my_exe().is_file() {
        items.push(CheckItem::ok("bin/my.exe 存在"));
    } else {
        items.push(CheckItem::error(
            "bin/my.exe 不存在；重新运行 `my init-root`",
        ));
    }

    // 外部引用可迁移性 & 可达性
    for e in manifest.tools.values() {
        if e.is_external() {
            let p = e.external_path.as_deref().unwrap_or("");
            if Path::new(p).is_file() {
                items.push(CheckItem::warn(format!(
                    "外部引用 {} 不可迁移（portable=false）：{}；路径可达",
                    e.name, p
                )));
            } else {
                items.push(CheckItem::error(format!(
                    "外部引用 {} 不可达: {}；请重新 `my add` 或改用 --copy",
                    e.name, p
                )));
            }
        }
    }
    for e in &manifest.shadowed {
        items.push(CheckItem::warn(format!(
            "同名落败项 {}（{}）被 {} 覆盖，未生成 shim；可用 `my run` 全名直调",
            e.name,
            if e.is_external() {
                e.external_path.as_deref().unwrap_or("?")
            } else {
                e.project.as_deref().unwrap_or("?")
            },
            e.shadowed_by.as_deref().unwrap_or("?")
        )));
        if e.is_external() {
            let p = e.external_path.as_deref().unwrap_or("");
            if !Path::new(p).is_file() {
                items.push(CheckItem::error(format!(
                    "落败的外部引用 {} 不可达: {}",
                    e.name, p
                )));
            }
        }
    }

    let mut expected_bins: BTreeSet<String> = BTreeSet::new();
    let mut requires_seen: BTreeSet<String> = BTreeSet::new();
    for (name, e) in &manifest.tools {
        let Some(target) = target_abs(root, e) else {
            items.push(CheckItem::error(format!("工具 {} 缺少目标路径", name)));
            continue;
        };
        if !target.is_file() {
            items.push(CheckItem::error(format!(
                "工具 {} 的目标不存在: {}",
                name,
                target.display()
            )));
        }
        if let Some(cat) = &e.category {
            if !cats.exists(cat) {
                items.push(CheckItem::warn(format!(
                    "工具 {} 的 category = {:?} 不在 categories.toml 中",
                    name, cat
                )));
            }
        }
        if crate::project::is_reserved(name) && !e.reserved {
            items.push(CheckItem::warn(format!(
                "工具 {} 与 my 保留字同名但未标 reserved = true；`my {}` 会走 my 子命令",
                name, name
            )));
        }
        if e.kind_str() == "python" {
            if let Some(toml_path) = crate::actions::my_toml_for_entry(root, e) {
                if requires_seen.insert(path_key(&toml_path)) {
                    if let Ok(project) = crate::project::read_project(&toml_path) {
                        let requires = project.requires();
                        if !requires.is_empty() {
                            items.push(CheckItem::warn(format!(
                                "Python 工具 {} 声明依赖 requires = [{}]（{}）；my 不自动安装，请自行用 uv/venv 等安装",
                                name,
                                requires.join(", "),
                                toml_path.display()
                            )));
                        }
                    }
                }
            }
        }
        // shim_cache
        match read_entry(&root.shim_cache_dir(), name) {
            Ok(cache) => {
                if cache.kind != e.kind_str() || cache.mode != e.shim_mode {
                    items.push(CheckItem::warn(format!(
                        "工具 {} 的 shim_cache 与 manifest 不一致；运行 `my sync`",
                        name
                    )));
                }
                let cached_target = resolve_cache_target(root, &cache.target_path);
                let expected_key = target_abs(root, e).map(|p| path_key(&p));
                if expected_key.as_deref() != Some(path_key(&cached_target).as_str())
                    || cache.detach != e.detach
                {
                    items.push(CheckItem::warn(format!(
                        "工具 {} 的 shim_cache 目标或 detach 与 manifest 不一致；运行 `my sync`",
                        name
                    )));
                }
                if !cached_target.is_file() {
                    items.push(CheckItem::error(format!(
                        "工具 {} 的 shim_cache 指向不存在的目标: {}",
                        name,
                        cached_target.display()
                    )));
                }
            }
            Err(_) => items.push(CheckItem::error(format!(
                "工具 {} 缺少可读的 shim_cache；运行 `my sync`",
                name
            ))),
        }

        if !VALID_MODES.contains(&e.shim_mode.as_str()) {
            items.push(CheckItem::error(format!(
                "工具 {} 的 shim_mode = {:?} 无效",
                name, e.shim_mode
            )));
            continue;
        }
        let shim_rel = e.shim.clone().unwrap_or_else(|| format!("bin/{name}.exe"));
        let shim_path = root.join_relative(&shim_rel);
        expected_bins.insert(path_key(&shim_path));
        match e.shim_mode.as_str() {
            "shim" => {
                if !shim_path.is_file() {
                    items.push(CheckItem::error(format!(
                        "工具 {} 缺少 shim: {}；运行 `my sync`",
                        name,
                        shim_path.display()
                    )));
                } else if root.my_exe().is_file() && !files_equal(&shim_path, &root.my_exe()) {
                    items.push(CheckItem::warn(format!(
                        "工具 {} 的 shim 与当前 bin/my.exe 不一致（my.exe 升级后需 `my sync` 重建硬链接）",
                        name
                    )));
                }
            }
            "copy" => {
                if !shim_path.is_file() {
                    items.push(CheckItem::error(format!(
                        "工具 {} 缺少 copy 暴露文件: {}；运行 `my sync`",
                        name,
                        shim_path.display()
                    )));
                } else if target.is_file() && !files_equal(&shim_path, &target) {
                    items.push(CheckItem::warn(format!(
                        "工具 {} 的 copy 暴露文件与源文件不同（可能已重新编译）；运行 `my sync` 更新",
                        name
                    )));
                }
            }
            "symlink" if fs::symlink_metadata(&shim_path).is_err() => {
                items.push(CheckItem::error(format!(
                    "工具 {} 缺少 symlink: {}；运行 `my sync`（需开发者模式）",
                    name,
                    shim_path.display()
                )));
            }
            "symlink" => {
                items.push(CheckItem::warn(format!(
                    "工具 {} 使用 symlink 模式（创建需开发者模式或管理员权限）",
                    name
                )));
                match fs::read_link(&shim_path) {
                    Ok(link) => {
                        let resolved = if link.is_absolute() {
                            link
                        } else {
                            shim_path
                                .parent()
                                .unwrap_or_else(|| Path::new("."))
                                .join(link)
                        };
                        if target_abs(root, e).map(|p| path_key(&p)) != Some(path_key(&resolved)) {
                            items.push(CheckItem::warn(format!(
                                "工具 {} 的 symlink 指向 {}，与 manifest 目标不一致；运行 `my sync`",
                                name,
                                resolved.display()
                            )));
                        }
                        if !resolved.is_file() {
                            items.push(CheckItem::error(format!(
                                "工具 {} 的 symlink 已断链（指向不存在: {}）",
                                name,
                                resolved.display()
                            )));
                        }
                    }
                    Err(err) => items.push(CheckItem::error(format!(
                        "工具 {} 的 symlink 无法读取: {err}",
                        name
                    ))),
                }
            }
            _ => {}
        }
    }

    // 检查 bin 下未被 manifest 管理的 exe（可能是 stale shim）
    if let Ok(rd) = fs::read_dir(root.bin_dir()) {
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_file() {
                continue;
            }
            let is_exe = p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("exe"))
                == Some(true);
            if !is_exe {
                continue;
            }
            let fname = p.file_name().unwrap().to_string_lossy().to_lowercase();
            if fname == "my.exe" {
                continue;
            }
            if !expected_bins.contains(&path_key(&p)) {
                items.push(CheckItem::warn(format!(
                    "bin/{} 不在当前 manifest 中（可能是旧 shim 残留；确认后可手动删除或重新 sync）",
                    p.file_name().unwrap().to_string_lossy()
                )));
            }
        }
    }

    items
}

fn derive_summary(items: &[CheckItem]) -> (usize, usize, usize) {
    count_levels(items)
}

/// `my backup check` 输出。
pub fn print_check_summary(items: &[CheckItem], out: &mut dyn Write) -> io::Result<()> {
    print_checks(items, out)?;
    let (ok, warn, err) = derive_summary(items);
    writeln!(out, "\n合计: ✓ {ok}  ! {warn}  ✗ {err}")?;
    Ok(())
}

fn prompt_yes_no<R: BufRead>(
    input: &mut R,
    out: &mut dyn Write,
    question: &str,
    default_yes: bool,
) -> io::Result<bool> {
    write!(
        out,
        "{} [{}] ",
        question,
        if default_yes { "Y/n" } else { "y/N" }
    )?;
    out.flush()?;
    let mut line = String::new();
    let n = input.read_line(&mut line)?;
    if n == 0 {
        return Ok(default_yes);
    }
    let a = line.trim().to_lowercase();
    if a.is_empty() {
        Ok(default_yes)
    } else {
        Ok(a == "y" || a == "yes" || a == "是")
    }
}

fn prompt_line<R: BufRead>(
    input: &mut R,
    out: &mut dyn Write,
    question: &str,
    default: &str,
) -> io::Result<String> {
    write!(out, "{} [{}] ", question, default)?;
    out.flush()?;
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        return Ok(default.to_string());
    }
    let a = line.trim();
    if a.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(a.to_string())
    }
}

/// 把整个 root 打成 zip 备份（供 wizard 使用）。
pub fn backup_zip(root: &Root, dest: &Path) -> Result<PathBuf> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            crate::util::ensure_dir(parent)?;
        }
    }
    let dest_abs = std::path::absolute(dest).unwrap_or_else(|_| dest.to_path_buf());
    let dest_key = path_key(&dest_abs);
    let file = File::create(dest).with_context(|| format!("无法创建备份 {}", dest.display()))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for ent in WalkDir::new(root.path()).into_iter().flatten() {
        if !ent.file_type().is_file() {
            continue;
        }
        let p = ent.path();
        if path_key(p) == dest_key {
            continue;
        }
        let rel = p.strip_prefix(root.path()).unwrap_or(p);
        let name = display_path(rel);
        let meta = match ent.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        zw.start_file(name, opts)
            .with_context(|| format!("写入压缩包条目失败: {}", p.display()))?;
        let mut f = File::open(p).with_context(|| format!("读取 {} 失败", p.display()))?;
        let mut buf = Vec::with_capacity(meta.len() as usize);
        f.read_to_end(&mut buf)?;
        zw.write_all(&buf)?;
    }
    zw.finish().context("完成 zip 备份失败")?;
    Ok(dest.to_path_buf())
}

/// `my backup wizard`（以及无子命令的 `my backup`）。
pub fn wizard<R: BufRead, S: UserPathStore>(
    root: &Root,
    store: &S,
    input: &mut R,
    out: &mut dyn Write,
) -> Result<i32> {
    writeln!(out, "== my backup wizard: {} ==", root.display())?;
    let mut cfg = Config::load(&root.config_path())?;
    let cats = Categories::load_lenient(&root.categories_path()).unwrap_or_default();
    let mut manifest = Manifest::load_or_empty(&root.manifest_path())?;
    let items = run_checks(root, &cfg, &cats, &manifest, store);
    print_check_summary(&items, out)?;

    let path_ok_before = store
        .read()
        .map(|v| path_contains_bin(v.as_ref().map(|x| x.value.as_str()), &root.bin_dir()))
        .unwrap_or(false);
    let path_needed = !path_ok_before;
    let root_mismatch = !cfg.root_is_consistent(root);

    // 按契约顺序提问：是否加 PATH → 是否 relocate → 是否备份，然后统一执行。
    let do_path = if path_needed {
        prompt_yes_no(
            input,
            out,
            &format!(
                "用户 PATH 未包含 {}，是否加入？",
                display_path(&root.bin_dir())
            ),
            true,
        )?
    } else {
        writeln!(out, "✓ PATH 已包含 {}", display_path(&root.bin_dir()))?;
        false
    };

    let do_relocate = if root_mismatch {
        prompt_yes_no(
            input,
            out,
            "检测到 root 变化，是否运行 relocate 修复绝对路径？",
            true,
        )?
    } else {
        false
    };

    let do_backup = prompt_yes_no(input, out, "是否备份当前工具箱为 zip？", false)?;
    let backup_dest = if do_backup {
        let folder = root
            .path()
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "my".into());
        let default_dest = root
            .path()
            .parent()
            .unwrap_or(root.path())
            .join(format!("{folder}-backup-{}.zip", now_compact()));
        let dest_str = prompt_line(input, out, "备份文件路径：", &native_path(&default_dest))?;
        Some(PathBuf::from(dest_str.trim().trim_matches('"')))
    } else {
        None
    };

    // 1. relocate
    let mut path_fixed_by_relocate = false;
    if do_relocate {
        let ro = relocate(root, store)?;
        writeln!(out, "✓ relocate 完成：{} → {}", ro.old_root, ro.new_root)?;
        if ro.path_changed {
            path_fixed_by_relocate = true;
            writeln!(out, "✓ 已修复用户 PATH 中的旧 bin 路径")?;
        }
        if let Some(e) = &ro.path_error {
            writeln!(out, "! PATH 修复失败: {e}")?;
        }
        for w in &ro.warnings {
            writeln!(out, "! {w}")?;
        }
        for b in &ro.broken_external {
            writeln!(out, "✗ 外部引用仍不可达: {b}")?;
        }
        for e in &ro.exposure_errors {
            writeln!(out, "✗ {e}")?;
        }
        cfg = Config::load(&root.config_path())?;
        manifest = Manifest::load_or_empty(&root.manifest_path())?;
    }

    // 2. 加 PATH（若上面的 relocate 已把旧 bin 替换成新 bin，则这里无需重复添加）
    if path_needed && do_path {
        let path_ok_now = store
            .read()
            .map(|v| path_contains_bin(v.as_ref().map(|x| x.value.as_str()), &root.bin_dir()))
            .unwrap_or(false);
        if !path_ok_now {
            match add_path(root, store) {
                Ok(true) => writeln!(out, "✓ 已加入用户 PATH（新开终端后生效）")?,
                Ok(false) => writeln!(out, "✓ PATH 已包含该目录")?,
                Err(e) => writeln!(out, "✗ 加入 PATH 失败: {e:#}")?,
            }
        } else if !path_fixed_by_relocate {
            writeln!(out, "✓ PATH 已包含该目录")?;
        }
    }

    // 3. 可选 zip 备份
    let mut backup_failed = false;
    if let Some(dest) = backup_dest {
        match backup_zip(root, &dest) {
            Ok(p) => writeln!(out, "✓ 已备份到 {}", p.display())?,
            Err(e) => {
                backup_failed = true;
                writeln!(out, "✗ 备份失败: {e:#}")?;
            }
        }
    }

    // 4. 最后再体检一遍
    let cfg2 = Config::load(&root.config_path()).unwrap_or(cfg);
    let manifest2 = Manifest::load_or_empty(&root.manifest_path()).unwrap_or(manifest);
    let final_items = run_checks(root, &cfg2, &cats, &manifest2, store);
    let (ok, warn, err) = count_levels(&final_items);
    writeln!(out, "\n完成。最终体检: ✓ {ok}  ! {warn}  ✗ {err}")?;
    if err > 0 {
        print_checks(&final_items, out)?;
        return Ok(1);
    }
    if backup_failed {
        return Ok(1);
    }
    Ok(0)
}

fn native_path(p: &Path) -> String {
    strip_verbatim(&p.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaps_paths_under_old_root_case_insensitively() {
        assert_eq!(
            remap_path_under(r"c:\old\my\projects\x\x.exe", "C:/old/my", "D:/new/my"),
            "D:/new/my/projects/x/x.exe"
        );
        assert_eq!(
            remap_path_under(r"D:\elsewhere\x.exe", "C:/old/my", "D:/new/my"),
            r"D:\elsewhere\x.exe"
        );
        assert_eq!(
            remap_path_under(r"C:\old\my2\x.exe", "C:/old/my", "D:/new/my"),
            r"C:\old\my2\x.exe"
        );
    }
}
