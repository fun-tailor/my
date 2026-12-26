use crate::config::VALID_MODES;
use crate::util::{display_path, toml_string};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub const RESERVED_WORDS: &[&str] = &[
    "sync",
    "init-root",
    "list",
    "search",
    "run",
    "which",
    "path",
    "build",
    "add",
    "remove",
    "link",
    "edit",
    "init",
    "init-categories",
    "doctor",
    "contract",
    "backup",
    "completion",
    "help",
    "version",
    "-h",
    "--help",
    "-V",
    "--version",
];

pub fn is_reserved(name: &str) -> bool {
    RESERVED_WORDS.iter().any(|w| w.eq_ignore_ascii_case(name))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectFile {
    pub package: Package,
    #[serde(default, rename = "bin")]
    pub bins: Vec<BinSpec>,
    #[serde(default)]
    pub build: Option<BuildSpec>,
    /// `[extra]` 自由字段，my 仅读取约定的 `requires` 作提示。
    #[serde(default)]
    pub extra: toml::Table,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    /// 直接调用用的别名/缩写；None = 字段缺失（允许按 auto_acronym 推导），
    /// Some([]) = 显式禁用自动推导。解析宽容：写错类型/非字符串项静默忽略，不阻断项目。
    #[serde(default, deserialize_with = "deserialize_aliases")]
    pub aliases: Option<Vec<String>>,
}

fn deserialize_aliases<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<toml::Value>::deserialize(deserializer)?;
    Ok(Some(match value {
        Some(toml::Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect(),
        // 写错类型（字符串/数字/表等）静默当作空数组，项目仍可注册。
        _ => Vec::new(),
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinSpec {
    pub name: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    pub path: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub args_prefix: ArgsPrefix,
    #[serde(default)]
    pub behavior: BinBehavior,
    #[serde(default)]
    pub python: PythonBin,
}

/// `[bin.args_prefix] args_prefix = ["--flag"]`（与 SPEC 的嵌套表写法一致）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArgsPrefix {
    #[serde(default)]
    pub args_prefix: Vec<String>,
}

fn default_kind() -> String {
    "exe".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinBehavior {
    #[serde(default)]
    pub detach: bool,
    #[serde(default)]
    pub reserved: bool,
    #[serde(default)]
    pub shadow: bool,
    #[serde(default = "default_priority")]
    pub priority: u32,
    /// false: 高危工具禁用前缀/别名简化，强制全名调用。
    #[serde(default = "default_true")]
    pub simplify: bool,
    #[serde(default)]
    pub mode: Option<String>,
}

impl Default for BinBehavior {
    fn default() -> Self {
        Self {
            detach: false,
            reserved: false,
            shadow: false,
            priority: default_priority(),
            simplify: true,
            mode: None,
        }
    }
}

fn default_priority() -> u32 {
    10
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PythonBin {
    #[serde(default)]
    pub runner: Option<String>,
    #[serde(default)]
    pub entry: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildSpec {
    #[serde(default)]
    pub cmd: String,
    #[serde(default = "default_cwd")]
    pub cwd: String,
}

fn default_cwd() -> String {
    ".".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    pub name: String,
    pub kind: String,
    pub rel_path: String,
}

impl ProjectFile {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("无法读取 {}", path.display()))?;
        let project: ProjectFile = toml::from_str(&text)
            .with_context(|| format!("解析 my.toml 失败 {}", path.display()))?;
        Ok(project)
    }

    /// 与具体目录/类纲无关的结构校验。
    pub fn validate_basic(&self) -> Result<()> {
        if self.package.name.trim().is_empty() {
            bail!("[package].name 不能为空");
        }
        validate_project_dir_name(&self.package.name)?;
        if self.package.name.eq_ignore_ascii_case("my") {
            bail!("工具/项目名不可为 \"my\"");
        }
        if self.bins.is_empty() {
            bail!("至少需要一个 [[bin]]");
        }
        for bin in &self.bins {
            validate_bin_name(&bin.name)?;
            if bin.name.eq_ignore_ascii_case("my") {
                bail!("工具名不可为 \"my\"");
            }
            if bin.kind != "exe" && bin.kind != "python" {
                bail!(
                    "工具 {} 的 kind = {:?} 无效，可选 exe | python",
                    bin.name,
                    bin.kind
                );
            }
            let path_clean = bin.path.replace('\\', "/");
            let p = Path::new(&path_clean);
            if bin.path.trim().is_empty() {
                bail!("工具 {} 的 path 不能为空", bin.name);
            }
            if p.is_absolute()
                || bin.path.starts_with('/')
                || bin.path.starts_with('\\')
                || p.components().any(|c| {
                    matches!(
                        c,
                        std::path::Component::ParentDir
                            | std::path::Component::RootDir
                            | std::path::Component::Prefix(_)
                    )
                })
            {
                bail!(
                    "工具 {} 的 path 必须是相对项目根的路径且不能包含 ..: {}",
                    bin.name,
                    bin.path
                );
            }
            if let Some(mode) = &bin.behavior.mode {
                if !VALID_MODES.contains(&mode.as_str()) {
                    bail!(
                        "工具 {} 的 mode = {:?} 无效，可选: {}",
                        bin.name,
                        mode,
                        VALID_MODES.join(" | ")
                    );
                }
            }
            if bin.kind == "python"
                && p.extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("py"))
                    != Some(true)
            {
                bail!(
                    "工具 {} 为 python 类型，path 应为 .py 脚本: {}",
                    bin.name,
                    bin.path
                );
            }
        }
        // 同项目内 bin 名不得重复。
        let mut names = std::collections::BTreeSet::new();
        for bin in &self.bins {
            if !names.insert(bin.name.to_lowercase()) {
                bail!(
                    "项目 {} 内 [[bin]].name 重复: {}",
                    self.package.name,
                    bin.name
                );
            }
        }
        // [build].cwd 必须相对项目根且不得用 .. 逃出。
        if let Some(build) = &self.build {
            let clean = build.cwd.replace('\\', "/");
            let p = Path::new(&clean);
            let escapes = p.is_absolute()
                || clean.starts_with('/')
                || p.components().any(|c| {
                    matches!(
                        c,
                        std::path::Component::ParentDir
                            | std::path::Component::RootDir
                            | std::path::Component::Prefix(_)
                    )
                });
            if escapes {
                bail!(
                    "[build].cwd 必须是相对项目根的路径且不能包含 ..: {:?}",
                    build.cwd
                );
            }
        }
        Ok(())
    }

    pub fn bin(&self, name: &str) -> Option<&BinSpec> {
        self.bins.iter().find(|b| b.name.eq_ignore_ascii_case(name))
    }

    pub fn build_spec(&self) -> Option<&BuildSpec> {
        self.build.as_ref().filter(|b| !b.cmd.trim().is_empty())
    }

    /// `[extra].requires`：仅作展示/体检提示，my 不自动安装。
    pub fn requires(&self) -> Vec<String> {
        self.extra
            .get("requires")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// 项目目录名/package.name 的基本安全限制（必须是单个目录名）。
pub fn validate_project_dir_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name != name.trim() {
        bail!("[package].name 不能为空或带首尾空白");
    }
    if name == "." || name == ".." {
        bail!("[package].name 不能为 . 或 ..");
    }
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            bail!("[package].name {:?} 含路径分隔符或 Windows 非法字符", name);
        }
    }
    Ok(())
}

pub fn validate_bin_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        bail!("工具名不能为空");
    }
    if name != name.trim() {
        bail!("工具名不能以空白开头或结尾: {:?}", name);
    }
    if name == "." || name == ".." {
        bail!("工具名不能为 . 或 ..");
    }
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            bail!("工具名 {:?} 含 Windows 非法文件名字符或控制字符", name);
        }
    }
    Ok(())
}

pub fn read_project(path: &Path) -> Result<ProjectFile> {
    let project = ProjectFile::load(path)?;
    project.validate_basic()?;
    Ok(project)
}

/// 在目录及其祖先中查找最近的 my.toml。
pub fn find_my_toml_up(start: &Path) -> Option<PathBuf> {
    let mut cur = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start.to_path_buf()
    };
    loop {
        let candidate = cur.join("my.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

fn list_exes(dir: &Path) -> Vec<PathBuf> {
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
    out.sort_by(|a, b| {
        a.file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .cmp(&b.file_name().map(|s| s.to_string_lossy().to_lowercase()))
    });
    out
}

fn rel_forward(dir: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(dir).unwrap_or(path);
    display_path(rel)
}

/// 按 §10.1 规则探测项目目录。
pub fn probe_project(dir: &Path) -> Option<ProbeResult> {
    // 1. target/release/*.exe
    let target_release = dir.join("target").join("release");
    if let Some(exe) = list_exes(&target_release).into_iter().next() {
        let name = exe.file_stem()?.to_string_lossy().to_string();
        return Some(ProbeResult {
            name,
            kind: "exe".into(),
            rel_path: rel_forward(dir, &exe),
        });
    }

    // 2. build/**/*.exe
    let build_dir = dir.join("build");
    if build_dir.is_dir() {
        let mut exes: Vec<PathBuf> = WalkDir::new(&build_dir)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .filter(|p| {
                p.extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("exe"))
                    == Some(true)
            })
            .filter(|p| {
                !p.components().any(|c| {
                    c.as_os_str()
                        .to_string_lossy()
                        .eq_ignore_ascii_case("debug")
                })
            })
            .collect();
        exes.sort_by(|a, b| {
            a.to_string_lossy()
                .to_lowercase()
                .cmp(&b.to_string_lossy().to_lowercase())
        });
        if let Some(exe) = exes.into_iter().next() {
            let name = exe.file_stem()?.to_string_lossy().to_string();
            return Some(ProbeResult {
                name,
                kind: "exe".into(),
                rel_path: rel_forward(dir, &exe),
            });
        }
    }

    // 3. 项目根 *.exe
    if let Some(exe) = list_exes(dir).into_iter().next() {
        let name = exe.file_stem()?.to_string_lossy().to_string();
        return Some(ProbeResult {
            name,
            kind: "exe".into(),
            rel_path: rel_forward(dir, &exe),
        });
    }

    // 4. 项目根 *.py（优先 main.py，其次名称排序第一个）
    let mut pys: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("py"))
                    == Some(true)
            {
                pys.push(p);
            }
        }
    }
    pys.sort_by(|a, b| {
        a.file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .cmp(&b.file_name().map(|s| s.to_string_lossy().to_lowercase()))
    });
    let chosen = pys
        .iter()
        .find(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("main.py"))
                == Some(true)
        })
        .cloned()
        .or_else(|| pys.into_iter().next());
    if let Some(py) = chosen {
        let stem = py.file_stem()?.to_string_lossy().to_string();
        let name = if stem.eq_ignore_ascii_case("main") {
            dir.file_name()
                .map(|s| s.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| stem.clone())
        } else {
            stem
        };
        return Some(ProbeResult {
            name,
            kind: "python".into(),
            rel_path: rel_forward(dir, &py),
        });
    }

    None
}

const CATEGORY_COMMENT: &str = r#"# 分类（从下列类纲选 id，完整定义见 _meta/categories.toml）：
#   lang         编程语言
#     lang.rust  Rust        lang.python  Python
#   media        影音
#     media.audio  音频(mp3)  media.video  视频(mp4)
#   doc          文档
#   gui          图形界面
#   misc         杂项
"#;

/// 生成 my.toml 模板（my init 与 sync 自动生成共用）。
pub fn render_my_toml(
    name: &str,
    kind: &str,
    path: &str,
    auto_generated: bool,
    auto_acronym: bool,
) -> String {
    let mut out = String::new();
    if auto_generated {
        out.push_str("# auto-generated by `my sync` — 可自由编辑补充元数据\n");
    } else {
        out.push_str("# my.toml — 由 `my init` 生成\n");
    }
    let aliases = if auto_acronym {
        crate::resolve::derive_acronym_aliases(name)
    } else {
        Vec::new()
    };
    let aliases_text = if aliases.is_empty() {
        "[]".to_string()
    } else {
        format!(
            "[{}]",
            aliases
                .iter()
                .map(|a| toml_string(a))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    out.push_str("\n[package]\n");
    out.push_str(&format!("name = {}\n", toml_string(name)));
    out.push_str(CATEGORY_COMMENT);
    out.push_str("# category = \"misc\"\n");
    out.push_str("keywords = []\n");
    out.push_str("# aliases: 直接调用用的简写/别名（不参与搜索）；可自由增删，[] 表示禁用\n");
    out.push_str(&format!("aliases = {aliases_text}\n"));
    out.push_str("description = \"\"\n\n");
    out.push_str("[[bin]]\n");
    out.push_str(&format!("name = {}\n", toml_string(name)));
    out.push_str(&format!("kind = {}\n", toml_string(kind)));
    out.push_str(&format!("path = {}\n", toml_string(path)));
    if kind == "python" {
        out.push_str("\n  [bin.python]\n  runner = \"auto\"\n");
    }
    out
}

/// 生成“空模板”（没有探测到可执行文件时），让用户自行填写 path。
pub fn render_empty_toml(dir_name: &str, auto_acronym: bool) -> String {
    render_my_toml(
        dir_name,
        "exe",
        &format!("{dir_name}.exe"),
        false,
        auto_acronym,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_schema() {
        let text = r#"
[package]
name = "tree"
version = "0.1.0"
description = "增强版 tree"
category = "misc"
keywords = ["tree", "目录"]

[[bin]]
name = "tree"
kind = "exe"
path = "target/release/tree.exe"

  [bin.env]
  MY_TREE_COLOR = "auto"

  [bin.args_prefix]
  args_prefix = ["--color=auto"]

  [bin.behavior]
  detach = false
  reserved = false
  shadow = true
  priority = 20
  mode = "shim"

[build]
cmd = "cargo build --release"
cwd = "."
"#;
        let p: ProjectFile = toml::from_str(text).unwrap();
        p.validate_basic().unwrap();
        assert_eq!(p.bins[0].behavior.priority, 20);
        assert_eq!(p.bins[0].env.get("MY_TREE_COLOR").unwrap(), "auto");
        assert_eq!(p.bins[0].args_prefix.args_prefix, vec!["--color=auto"]);
        assert_eq!(p.build.unwrap().cwd, ".");
    }

    #[test]
    fn parses_multi_bin_and_python() {
        let text = r#"
[package]
name = "multi"
[[bin]]
name = "a"
kind = "exe"
path = "a.exe"
[[bin]]
name = "b"
kind = "python"
path = "main.py"
[bin.python]
runner = "uv"
entry = "main"

[extra]
requires = ["requests>=2", "rich"]
note = "free"
"#;
        let p: ProjectFile = toml::from_str(text).unwrap();
        p.validate_basic().unwrap();
        assert_eq!(p.bins.len(), 2);
        assert_eq!(p.bins[1].python.runner.as_deref(), Some("uv"));
        assert_eq!(p.requires(), vec!["requests>=2", "rich"]);
        assert!(p.bin("B").is_some(), "bin 查找应不区分大小写");
    }

    #[test]
    fn rejects_escaping_build_cwd() {
        let text = r#"
[package]
name = "b"
[[bin]]
name = "b"
kind = "exe"
path = "b.exe"
[build]
cmd = "echo ok"
cwd = "../outside"
"#;
        let p: ProjectFile = toml::from_str(text).unwrap();
        assert!(p.validate_basic().is_err());
        let text2 = r#"
[package]
name = "b"
[[bin]]
name = "b"
kind = "exe"
path = "b.exe"
[build]
cmd = "echo ok"
cwd = "sub/dir"
"#;
        let p: ProjectFile = toml::from_str(text2).unwrap();
        assert!(p.validate_basic().is_ok());
    }

    #[test]
    fn rejects_my_and_bad_paths() {
        let mut p: ProjectFile = toml::from_str(
            r#"
[package]
name = "x"
[[bin]]
name = "my"
kind = "exe"
path = "x.exe"
"#,
        )
        .unwrap();
        assert!(p.validate_basic().is_err());
        p.bins[0].name = "x".into();
        p.bins[0].path = "../x.exe".into();
        assert!(p.validate_basic().is_err());
        p.bins[0].path = "C:x.exe".into();
        assert!(p.validate_basic().is_err(), "拒绝 drive-relative 前缀路径");
        p.bins[0].path = "sub/x.exe".into();
        assert!(p.validate_basic().is_ok());
    }

    #[test]
    fn render_roundtrips() {
        let s = render_my_toml("rust_docs", "python", "main.py", true, true);
        assert!(s.starts_with("# auto-generated"));
        assert!(s.contains("aliases = [\"rd\"]"), "{s}");
        let p: ProjectFile = toml::from_str(&s).unwrap();
        p.validate_basic().unwrap();
        assert_eq!(p.bins[0].kind, "python");
        assert_eq!(p.package.aliases.as_deref(), Some(&["rd".to_string()][..]));
        let off = render_my_toml("rust_docs", "exe", "x.exe", false, false);
        assert!(off.contains("aliases = []"), "{off}");
        let parsed: ProjectFile = toml::from_str(&off).unwrap();
        assert_eq!(parsed.package.aliases, Some(vec![]));
    }

    #[test]
    fn package_aliases_parse_leniently() {
        let base = r#"
[package]
name = "x"
[[bin]]
name = "x"
kind = "exe"
path = "x.exe"
"#;
        let missing: ProjectFile = toml::from_str(base).unwrap();
        assert!(missing.package.aliases.is_none());

        let listed: ProjectFile = toml::from_str(
            &base.replace("name = \"x\"\n", "name = \"x\"\naliases = [\"rd\", 123]\n"),
        )
        .unwrap();
        assert_eq!(
            listed.package.aliases,
            Some(vec!["rd".to_string()]),
            "非字符串项静默忽略"
        );
        let in_pkg = base.replace("name = \"x\"\n", "name = \"x\"\naliases = \"oops\"\n");
        let wrong: ProjectFile = toml::from_str(&in_pkg).unwrap();
        assert_eq!(wrong.package.aliases, Some(vec![]));
        let in_pkg2 = base.replace(
            "name = \"x\"\n",
            "name = \"x\"\naliases = [\"rs\", \"docs\"]\n",
        );
        let good: ProjectFile = toml::from_str(&in_pkg2).unwrap();
        assert_eq!(
            good.package.aliases,
            Some(vec!["rs".to_string(), "docs".to_string()])
        );
    }

    #[test]
    fn simplify_defaults_true_and_can_disable() {
        let text = r#"
[package]
name = "danger"
aliases = ["rm"]
[[bin]]
name = "danger"
kind = "exe"
path = "danger.exe"
[bin.behavior]
simplify = false
"#;
        let p: ProjectFile = toml::from_str(text).unwrap();
        assert!(!p.bins[0].behavior.simplify);
        let text2 = text.replace("simplify = false\n", "");
        let p2: ProjectFile = toml::from_str(&text2).unwrap();
        assert!(p2.bins[0].behavior.simplify);
    }
}
