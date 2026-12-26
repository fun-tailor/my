use crate::config::{write_config, Config, DEFAULT_CATEGORIES_TOML};
use crate::contract::sync_contract_file;
use crate::manifest::Manifest;
use crate::path_env::{add_bin_to_user_path, path_contains_bin, UserPathStore};
use crate::root::{prepare_explicit_root, Root};
use crate::util::{display_path, ensure_dir, files_equal, native_display, write_text};
use anyhow::{bail, Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct InitRootOptions {
    pub root: Option<PathBuf>,
    pub add_path: bool,
    pub force: bool,
}

#[derive(Debug, Clone)]
pub struct InitRootOutcome {
    pub root: Root,
    pub copied_exe: bool,
    pub wrote_config: bool,
    pub path_added: bool,
    pub path_present: bool,
}

fn readme_text(root: &Root) -> String {
    format!(
        "# my 工具箱\n\nroot: `{}`\n\n- 工具项目放 `projects\\<项目>\\`，完成后执行 `my sync`\n- 查看命令：`my help`\n- 工具作者契约：`CONTRACT.md`\n- 体检：`my doctor`\n- 迁移后修复路径：`my backup relocate`\n\n`bin\\` 已加入用户 PATH 后，可直接运行 `tree` 等工具（等价 `my run tree`）。\n",
        root.display()
    )
}

fn resolve_target_root(opts: &InitRootOptions, current_exe: &Path, cwd: &Path) -> Result<Root> {
    if let Some(dir) = &opts.root {
        return prepare_explicit_root(dir, cwd);
    }
    let Some(parent) = current_exe.parent() else {
        bail!("无法确定 my.exe 所在目录");
    };
    let is_bin = parent
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("bin"))
        == Some(true);
    let Some(root_dir) = parent.parent().filter(|_| is_bin) else {
        bail!(
            "my.exe 不在 <root>\\bin\\ 下，无法推断 root。\n请用 --root 指定，或先把 my.exe 复制到 <root>\\bin\\。"
        );
    };
    Root::from_existing(root_dir)
        .with_context(|| format!("无法定位 root（my.exe 位于 {}）", current_exe.display()))
}

/// 安装/刷新 `<root>\bin\my.exe`。返回是否实际写入。
fn install_exe(root: &Root, current_exe: &Path, out: &mut dyn Write) -> Result<bool> {
    let dest = root.my_exe();
    if crate::util::same_path(&dest, current_exe) {
        writeln!(out, "✓ my.exe 已位于 {}", native_display(&dest))?;
        return Ok(false);
    }
    if dest.is_file() && files_equal(&dest, current_exe) {
        writeln!(
            out,
            "· my.exe 已是最新，跳过复制 → {}",
            native_display(&dest)
        )?;
        return Ok(false);
    }
    let existed = dest.exists();
    let bytes = fs::read(current_exe)
        .with_context(|| format!("无法读取当前 my.exe {}", current_exe.display()))?;
    crate::util::write_atomic(&dest, &bytes).with_context(|| {
        format!(
            "无法复制 my.exe 到 {}（若目标正在运行，请先退出占用它的进程）",
            dest.display()
        )
    })?;
    if existed {
        writeln!(out, "✓ 更新 my.exe → {}", native_display(&dest))?;
    } else {
        writeln!(out, "✓ 复制 my.exe → {}", native_display(&dest))?;
    }
    Ok(true)
}

/// 执行 `my init-root`。不直接依赖进程环境，便于在测试里指定 exe/cwd/store。
pub fn run_init_root(
    opts: &InitRootOptions,
    current_exe: &Path,
    cwd: &Path,
    store: &dyn UserPathStore,
    out: &mut dyn Write,
) -> Result<InitRootOutcome> {
    let current_exe = fs::canonicalize(current_exe)
        .with_context(|| format!("无法定位当前 my.exe {}", current_exe.display()))?;
    let current_exe = PathBuf::from(crate::util::strip_verbatim(&current_exe.to_string_lossy()));
    let root = resolve_target_root(opts, &current_exe, cwd)?;

    if crate::util::root_has_risky_chars(root.display()) {
        writeln!(
            out,
            "! root 路径含非 ASCII 字符或空格（{}），部分工具兼容性较差，建议改用纯 ASCII 且无空格的路径。",
            root.display()
        )?;
    }

    // 1. 目录结构
    for dir in [
        root.meta_dir(),
        root.shim_cache_dir(),
        root.projects_dir(),
        root.bin_dir(),
    ] {
        ensure_dir(&dir)?;
    }
    writeln!(out, "✓ 创建目录结构 {}\\", native_display(root.path()))?;

    // 2. my.exe
    let copied_exe = install_exe(&root, &current_exe, out)?;

    // 3. config.toml
    let mut wrote_config = false;
    if root.config_path().is_file() {
        if opts.force {
            let cfg = Config::fresh(&root);
            write_config(&root.config_path(), &cfg)?;
            wrote_config = true;
            writeln!(
                out,
                "✓ 重写 _meta\\config.toml   (root = \"{}\")",
                root.display()
            )?;
        } else {
            writeln!(
                out,
                "! 保留已有 _meta\\config.toml（默认不覆盖；需要重写请加 --force）"
            )?;
            if let Ok(old) = Config::load(&root.config_path()) {
                if !old.root_matches(&root) {
                    writeln!(
                        out,
                        "  （配置记录的 root 为 {}，当前为 {}；迁移场景请用 `my backup relocate`）",
                        if old.root.root.is_empty() {
                            "<未记录>"
                        } else {
                            old.root.root.as_str()
                        },
                        root.display()
                    )?;
                }
            } else {
                writeln!(out, "  （现有 config.toml 无法解析；可用 --force 重写）")?;
            }
        }
    } else {
        let cfg = Config::fresh(&root);
        write_config(&root.config_path(), &cfg)?;
        wrote_config = true;
        writeln!(
            out,
            "✓ 生成 _meta\\config.toml   (root = \"{}\")",
            root.display()
        )?;
    }

    // 4. categories.toml
    if root.categories_path().is_file() {
        writeln!(out, "· _meta\\categories.toml 已存在，保留")?;
    } else {
        write_text(&root.categories_path(), DEFAULT_CATEGORIES_TOML)?;
        writeln!(out, "✓ 生成 _meta\\categories.toml")?;
    }

    // 5. manifest.json
    if root.manifest_path().is_file() {
        writeln!(out, "· _meta\\manifest.json 已存在，保留")?;
    } else {
        let mut json = serde_json::to_string_pretty(&Manifest::empty())?;
        json.push('\n');
        write_text(&root.manifest_path(), &json)?;
        writeln!(out, "✓ 生成 _meta\\manifest.json")?;
    }

    // 6. CONTRACT.md（生成物，始终与当前模板一致）
    let contract_changed = sync_contract_file(&root.contract_path())?;
    if contract_changed {
        writeln!(out, "✓ 导出 CONTRACT.md")?;
    } else {
        writeln!(out, "· CONTRACT.md 已是最新")?;
    }

    // 7. README.md（仅缺失时生成）
    if root.readme_path().is_file() {
        writeln!(out, "· README.md 已存在，保留")?;
    } else {
        write_text(&root.readme_path(), &readme_text(&root))?;
        writeln!(out, "✓ 生成 README.md")?;
    }

    // 8. PATH 检查 / --add-path
    let bin = root.bin_dir();
    let current_path = store.read();
    let mut path_present = false;
    let mut path_added = false;
    match current_path {
        Ok(val) => {
            path_present = path_contains_bin(val.as_ref().map(|v| v.value.as_str()), &bin);
            if path_present {
                writeln!(out, "✓ PATH 已包含 {}", display_path(&bin))?;
            } else if opts.add_path {
                path_added =
                    add_bin_to_user_path(store, &bin).context("把 bin 加入用户 PATH 失败")?;
                path_present = true;
                if path_added {
                    writeln!(
                        out,
                        "✓ 已把 {} 加入用户 PATH（新开终端后生效）",
                        display_path(&bin)
                    )?;
                } else {
                    writeln!(out, "✓ PATH 已包含 {}", display_path(&bin))?;
                }
            } else {
                writeln!(
                    out,
                    "! PATH 未包含 {}，请运行 `my backup path`（或加 --add-path）",
                    display_path(&bin)
                )?;
            }
        }
        Err(err) => {
            if opts.add_path {
                return Err(err).context("读取用户 PATH 失败，无法执行 --add-path");
            }
            writeln!(out, "! 无法检查用户 PATH: {err:#}")?;
        }
    }

    writeln!(out)?;
    writeln!(out, "下一步：把工具放进 projects\\ 后运行 `my sync`")?;

    Ok(InitRootOutcome {
        root,
        copied_exe,
        wrote_config,
        path_added,
        path_present,
    })
}

#[cfg(test)]
mod tests {
    use crate::contract::CONTRACT_MD;

    #[test]
    fn contract_constant_is_nonempty() {
        assert!(CONTRACT_MD.len() > 1000);
    }
}
