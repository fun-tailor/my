use crate::config::DEFAULT_CATEGORIES_TOML;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Categories {
    #[serde(default, rename = "category")]
    pub roots: Vec<Category>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Category>,
}

/// 扁平化后的类目信息。
#[derive(Debug, Clone)]
pub struct FlatCategory {
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
}

impl Default for Categories {
    fn default() -> Self {
        toml::from_str(DEFAULT_CATEGORIES_TOML).expect("内置 categories.toml 必须可解析")
    }
}

impl Categories {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("无法读取类纲 {}", path.display()))?;
        let cats: Categories =
            toml::from_str(&text).with_context(|| format!("解析类纲失败 {}", path.display()))?;
        cats.validate()?;
        Ok(cats)
    }

    pub fn load_lenient(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("无法读取类纲 {}", path.display()))?;
        let cats: Categories =
            toml::from_str(&text).with_context(|| format!("解析类纲失败 {}", path.display()))?;
        Ok(cats)
    }

    pub fn validate(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        fn walk(c: &Category, seen: &mut BTreeSet<String>, parent: Option<&str>) -> Result<()> {
            if c.id.trim().is_empty() {
                bail!("categories.toml 存在空 id");
            }
            if let Some(p) = parent {
                if !c.id.starts_with(&format!("{p}.")) {
                    bail!("子类 id {:?} 必须以父类 id {:?} + '.' 开头", c.id, p);
                }
            }
            if !seen.insert(c.id.clone()) {
                bail!("categories.toml 中 id {:?} 重复", c.id);
            }
            for child in &c.children {
                walk(child, seen, Some(&c.id))?;
            }
            Ok(())
        }
        for root in &self.roots {
            walk(root, &mut seen, None)?;
        }
        Ok(())
    }

    pub fn flatten(&self) -> Vec<FlatCategory> {
        fn walk(c: &Category, out: &mut Vec<FlatCategory>) {
            out.push(FlatCategory {
                id: c.id.clone(),
                name: c.name.clone(),
                aliases: c.aliases.clone(),
            });
            for child in &c.children {
                walk(child, out);
            }
        }
        let mut out = Vec::new();
        for root in &self.roots {
            walk(root, &mut out);
        }
        out
    }

    pub fn exists(&self, id: &str) -> bool {
        self.flatten().iter().any(|c| c.id == id)
    }

    /// 类纲的搜索文本：id 的所有祖先、各级 name、aliases。
    pub fn search_tokens(&self, id: &str) -> Vec<String> {
        let flat = self.flatten();
        let mut out = vec![id.to_string()];
        let mut parts: Vec<&str> = id.split('.').collect();
        while !parts.is_empty() {
            let prefix = parts.join(".");
            out.push(prefix.clone());
            if let Some(c) = flat.iter().find(|c| c.id == prefix) {
                out.push(c.name.clone());
                out.extend(c.aliases.iter().cloned());
            }
            parts.pop();
        }
        out
    }
}

/// 默认类纲文本（供 init-root / init-categories 使用）。
pub fn default_categories_text() -> &'static str {
    DEFAULT_CATEGORIES_TOML
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatten_and_search_tokens_include_ancestors() {
        let cats = Categories::default();
        cats.validate().unwrap();
        assert!(cats.exists("media.audio"));
        assert!(!cats.exists("nope"));
        let tokens = cats.search_tokens("lang.rust");
        assert!(tokens.iter().any(|t| t == "lang"));
        assert!(tokens.iter().any(|t| t == "Rust"));
        assert!(tokens.iter().any(|t| t == "rs"));
    }

    #[test]
    fn rejects_bad_child_prefix() {
        let bad: Categories = toml::from_str(
            r#"
[[category]]
id = "a"
name = "A"
[[category.children]]
id = "b"
name = "B"
"#,
        )
        .unwrap();
        assert!(bad.validate().is_err());
    }
}
