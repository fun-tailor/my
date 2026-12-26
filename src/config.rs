use crate::root::Root;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub const VALID_MODES: [&str; 3] = ["shim", "symlink", "copy"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub root: RootConfig,
    #[serde(default)]
    pub python: PythonConfig,
    #[serde(default)]
    pub shim: ShimConfig,
    #[serde(default)]
    pub behavior: BehaviorConfig,
    #[serde(default)]
    pub resolve: ResolveConfig,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RootConfig {
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub root_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PythonConfig {
    #[serde(default = "default_runner")]
    pub runner: String,
}

impl Default for PythonConfig {
    fn default() -> Self {
        Self {
            runner: default_runner(),
        }
    }
}

fn default_runner() -> String {
    "auto".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShimConfig {
    #[serde(default = "default_mode")]
    pub default_mode: String,
}

impl Default for ShimConfig {
    fn default() -> Self {
        Self {
            default_mode: default_mode(),
        }
    }
}

fn default_mode() -> String {
    "shim".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BehaviorConfig {
    #[serde(default = "default_timeout")]
    pub shim_timeout_ms: u64,
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            shim_timeout_ms: default_timeout(),
        }
    }
}

fn default_timeout() -> u64 {
    30_000
}

fn default_true() -> bool {
    true
}

/// `[resolve]`：调用简化解析配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveConfig {
    /// 工具 my.toml 未写 `aliases` 字段时，是否从全英文工具名自动推导缩写。
    #[serde(default = "default_true")]
    pub auto_acronym: bool,
}

impl Default for ResolveConfig {
    fn default() -> Self {
        Self { auto_acronym: true }
    }
}

impl Config {
    pub fn fresh(root: &Root) -> Self {
        Self {
            root: RootConfig {
                root: root.display().to_string(),
                root_hash: root.hash().to_string(),
            },
            python: PythonConfig::default(),
            shim: ShimConfig::default(),
            behavior: BehaviorConfig::default(),
            resolve: ResolveConfig::default(),
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("无法读取配置 {}", path.display()))?;
        let cfg: Config =
            toml::from_str(&text).with_context(|| format!("解析配置失败 {}", path.display()))?;
        cfg.validate()
            .with_context(|| format!("配置无效 {}", path.display()))?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if !VALID_MODES.contains(&self.shim.default_mode.as_str()) {
            bail!(
                "[shim].default_mode = {:?} 无效，可选: {}",
                self.shim.default_mode,
                VALID_MODES.join(" | ")
            );
        }
        if self.python.runner.trim().is_empty() {
            bail!("[python].runner 不能为空");
        }
        Ok(())
    }

    pub fn to_toml_string(&self) -> Result<String> {
        let mut out = String::new();
        out.push_str("# my 全局配置（由 my init-root / backup relocate 维护）\n\n");
        out.push_str(&toml::to_string_pretty(self).context("序列化 config.toml 失败")?);
        Ok(out)
    }

    pub fn root_matches(&self, root: &Root) -> bool {
        self.root.root_hash == root.hash()
            || (!self.root.root.is_empty()
                && crate::util::path_key_str(&self.root.root) == crate::util::path_key(root.path()))
    }

    pub fn root_is_consistent(&self, root: &Root) -> bool {
        !self.root.root_hash.is_empty() && self.root.root_hash == root.hash()
    }

    pub fn mode_for<'a>(&'a self, bin_mode: Option<&'a str>) -> &'a str {
        bin_mode.unwrap_or(&self.shim.default_mode)
    }
}

/// 默认生成、也可被 `my init-categories` 重置的类纲。
pub const DEFAULT_CATEGORIES_TOML: &str = r#"# my 分类类纲（全局唯一定义）
# 每项: id, name, aliases(搜索用), children

[[category]]
id = "lang"
name = "编程语言"
aliases = ["language", "dev"]

  [[category.children]]
  id = "lang.rust"
  name = "Rust"
  aliases = ["rs", "cargo"]

  [[category.children]]
  id = "lang.python"
  name = "Python"
  aliases = ["py", "uv"]

[[category]]
id = "media"
name = "影音"
aliases = ["av"]

  [[category.children]]
  id = "media.audio"
  name = "音频"
  aliases = ["mp3", "music"]

  [[category.children]]
  id = "media.video"
  name = "视频"
  aliases = ["mp4", "ffmpeg"]

[[category]]
id = "doc"
name = "文档"
aliases = ["docs", "readme"]

[[category]]
id = "gui"
name = "图形界面"
aliases = ["window"]

[[category]]
id = "misc"
name = "杂项"
aliases = ["other"]
"#;

/// 写入新配置（init-root / --force / relocate 使用）。
pub fn write_config(path: &Path, cfg: &Config) -> Result<()> {
    crate::util::write_text(path, &cfg.to_toml_string()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_config_serializes_and_parses() {
        let root = Root::from_existing(std::path::Path::new(".")).unwrap();
        let cfg = Config::fresh(&root);
        let text = cfg.to_toml_string().unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.root.root, root.display());
        assert_eq!(parsed.root.root_hash, root.hash());
        assert_eq!(parsed.shim.default_mode, "shim");
        assert_eq!(parsed.python.runner, "auto");
        assert!(parsed.resolve.auto_acronym);
        let old: Config = toml::from_str(&format!(
            "[root]\nroot = \"{}\"\nroot_hash = \"{}\"\n",
            root.display(),
            root.hash()
        ))
        .unwrap();
        assert!(old.resolve.auto_acronym, "旧配置缺少 [resolve] 默认开启");
    }

    #[test]
    fn default_categories_parse() {
        let cats: crate::categories::Categories = toml::from_str(DEFAULT_CATEGORIES_TOML).unwrap();
        assert!(cats.exists("lang.rust"));
    }
}
