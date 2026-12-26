use crate::util::{now_rfc3339, write_text};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at: Option<String>,
    #[serde(default)]
    pub tools: BTreeMap<String, ToolEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shadowed: Vec<ToolEntry>,
}

fn default_version() -> u32 {
    1
}

fn default_shim_mode() -> String {
    "shim".to_string()
}

fn default_priority() -> u32 {
    10
}

fn default_true() -> bool {
    true
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            version: 1,
            generated_at: None,
            tools: BTreeMap::new(),
            shadowed: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolEntry {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shim: Option<String>,
    #[serde(default = "default_shim_mode")]
    pub shim_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// 显式别名（my.toml [package].aliases 归一化后的结果）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// true 表示 my.toml 未写 aliases 字段，按 [resolve].auto_acronym 动态推导缩写。
    #[serde(default = "default_true")]
    pub aliases_auto: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub detach: bool,
    #[serde(default)]
    pub reserved: bool,
    #[serde(default = "default_priority")]
    pub priority: u32,
    /// false: 高危工具禁用前缀/别名简化，只能全名调用。
    #[serde(default = "default_true")]
    pub simplify: bool,
    #[serde(default)]
    pub shadow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadowed_by: Option<String>,
}

impl ToolEntry {
    pub fn is_external(&self) -> bool {
        self.external.unwrap_or(false)
    }

    pub fn kind_str(&self) -> &str {
        self.kind.as_deref().unwrap_or("exe")
    }

    /// shim_cache 的目标路径：外部引用为绝对路径，否则为 root 相对路径。
    pub fn target_path(&self) -> Option<&str> {
        if self.is_external() {
            self.external_path.as_deref()
        } else {
            self.exe.as_deref()
        }
    }

    /// 稳定身份键，用于 add 去重。
    pub fn identity(&self) -> String {
        if self.is_external() {
            format!(
                "ext|{}|{}",
                self.external_path.as_deref().unwrap_or("").to_lowercase(),
                self.name.to_lowercase()
            )
        } else {
            format!(
                "proj|{}|{}",
                self.project.as_deref().unwrap_or("").to_lowercase(),
                self.name.to_lowercase()
            )
        }
    }

    pub fn sort_key(&self) -> String {
        if self.is_external() {
            format!(
                "z:{}:{}",
                self.external_path.as_deref().unwrap_or("").to_lowercase(),
                self.name.to_lowercase()
            )
        } else {
            format!(
                "{}:{}",
                self.project.as_deref().unwrap_or("").to_lowercase(),
                self.name.to_lowercase()
            )
        }
    }
}

impl Manifest {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("无法读取 {}", path.display()))?;
        let manifest: Manifest = serde_json::from_str(&text)
            .with_context(|| format!("解析 manifest 失败 {}", path.display()))?;
        Ok(manifest)
    }

    pub fn load_or_empty(path: &Path) -> Result<Self> {
        if path.is_file() {
            Self::load(path)
        } else {
            Ok(Self::empty())
        }
    }

    pub fn to_json_string(&mut self) -> Result<String> {
        self.version = 1;
        self.generated_at = Some(now_rfc3339());
        let mut s = serde_json::to_string_pretty(&self).context("序列化 manifest 失败")?;
        s.push('\n');
        Ok(s)
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        let s = self.to_json_string()?;
        write_text(path, &s)
    }

    pub fn find_active(&self, name: &str) -> Option<&ToolEntry> {
        if let Some(entry) = self.tools.get(name) {
            return Some(entry);
        }
        self.tools
            .iter()
            .find(|(key, entry)| {
                key.eq_ignore_ascii_case(name) || entry.name.eq_ignore_ascii_case(name)
            })
            .map(|(_, entry)| entry)
    }

    /// 所有外部引用候选（包括落败项），供 sync 保留。
    pub fn external_candidates(&self) -> Vec<ToolEntry> {
        let mut out: Vec<ToolEntry> = self
            .tools
            .values()
            .filter(|e| e.is_external())
            .cloned()
            .collect();
        out.extend(self.shadowed.iter().filter(|e| e.is_external()).cloned());
        out
    }

    /// 移除某个工具名对应的生效项及所有落败项，返回被移除的生效项（工具名不区分大小写）。
    pub fn remove_name(&mut self, name: &str) -> Option<ToolEntry> {
        let key = self
            .tools
            .keys()
            .find(|k| k.eq_ignore_ascii_case(name))
            .cloned();
        let removed = key.and_then(|k| self.tools.remove(&k));
        self.shadowed.retain(|e| !e.name.eq_ignore_ascii_case(name));
        removed
    }

    pub fn active_paths(&self) -> Vec<String> {
        self.tools.values().filter_map(|e| e.shim.clone()).collect()
    }

    /// 将落败项记录为无 shim 且带 shadowed_by。
    pub fn push_shadowed(&mut self, mut loser: ToolEntry, winner: &str) {
        loser.shim = None;
        loser.shadowed_by = Some(winner.to_string());
        self.shadowed.push(loser);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_manifest_matches_contract() {
        let mut m = Manifest::empty();
        let s = m.to_json_string().unwrap();
        assert!(s.contains("\"version\": 1"));
        assert!(s.contains("\"tools\": {}"));
        let parsed: Manifest = serde_json::from_str(&s).unwrap();
        assert!(parsed.tools.is_empty());
    }

    #[test]
    fn shadowed_entries_have_no_shim() {
        let mut m = Manifest::empty();
        let loser = ToolEntry {
            name: "x".into(),
            project: Some("projects/b".into()),
            kind: Some("exe".into()),
            exe: Some("projects/b/x.exe".into()),
            external: None,
            external_path: None,
            portable: None,
            shim: Some("bin/x.exe".into()),
            shim_mode: "shim".into(),
            category: None,
            keywords: vec![],
            aliases: vec![],
            aliases_auto: true,
            description: String::new(),
            detach: false,
            reserved: false,
            priority: 1,
            simplify: true,
            shadow: false,
            shadowed_by: None,
        };
        m.push_shadowed(loser, "x");
        assert!(m.shadowed[0].shim.is_none());
        assert_eq!(m.shadowed[0].shadowed_by.as_deref(), Some("x"));
    }
}
