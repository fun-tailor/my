use crate::config::VALID_MODES;
use crate::util::ensure_dir;
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::Path;

/// `_meta/shim_cache/<name>` 的一行四列记录：kind / mode / target_path / detach。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShimCacheEntry {
    pub kind: String,
    pub mode: String,
    pub target_path: String,
    pub detach: bool,
}

impl ShimCacheEntry {
    pub fn encode(&self) -> Result<String> {
        if !VALID_MODES.contains(&self.mode.as_str()) {
            bail!("无效的 mode: {}", self.mode);
        }
        if self.target_path.contains(['\t', '\n', '\r']) {
            bail!(
                "目标路径含制表符或换行，无法写入 shim_cache: {:?}",
                self.target_path
            );
        }
        Ok(format!(
            "{}\t{}\t{}\t{}",
            self.kind,
            self.mode,
            self.target_path,
            if self.detach { 1 } else { 0 }
        ))
    }

    pub fn decode(line: &str) -> Result<Self> {
        let line = line.trim_end_matches(['\r', '\n']);
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 4 {
            bail!("shim_cache 记录应为 4 列，实际 {} 列", parts.len());
        }
        if parts[0] != "exe" && parts[0] != "python" {
            bail!("shim_cache 中未知 kind: {:?}", parts[0]);
        }
        if !VALID_MODES.contains(&parts[1]) {
            bail!("shim_cache 中未知 mode: {:?}", parts[1]);
        }
        let detach = match parts[3] {
            "0" => false,
            "1" => true,
            other => bail!("shim_cache 中 detach 应为 0/1，实际 {:?}", other),
        };
        Ok(Self {
            kind: parts[0].to_string(),
            mode: parts[1].to_string(),
            target_path: parts[2].to_string(),
            detach,
        })
    }
}

pub fn cache_file(dir: &Path, name: &str) -> std::path::PathBuf {
    dir.join(name)
}

pub fn write_entry(dir: &Path, name: &str, entry: &ShimCacheEntry) -> Result<()> {
    ensure_dir(dir)?;
    let line = entry.encode()?;
    crate::util::write_text(&cache_file(dir, name), &(line + "\n"))
}

pub fn read_entry(dir: &Path, name: &str) -> Result<ShimCacheEntry> {
    let path = cache_file(dir, name);
    let text = fs::read_to_string(&path)
        .with_context(|| format!("无法读取 shim_cache {}", path.display()))?;
    let first = text.lines().next().unwrap_or("");
    ShimCacheEntry::decode(first).with_context(|| format!("shim_cache 格式错误 {}", path.display()))
}

/// 清空并重写整个 shim_cache 目录（该目录完全由 my 管理）。
pub fn replace_all<'a, I>(dir: &Path, entries: I) -> Result<()>
where
    I: IntoIterator<Item = (&'a str, &'a ShimCacheEntry)>,
{
    ensure_dir(dir)?;
    for entry in fs::read_dir(dir).with_context(|| format!("无法读取 {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            fs::remove_file(&path)
                .with_context(|| format!("无法清理旧 shim_cache {}", path.display()))?;
        }
    }
    for (name, entry) in entries {
        write_entry(dir, name, entry)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let e = ShimCacheEntry {
            kind: "exe".into(),
            mode: "shim".into(),
            target_path: "projects/tree/tree.exe".into(),
            detach: true,
        };
        let s = e.encode().unwrap();
        assert_eq!(s, "exe\tshim\tprojects/tree/tree.exe\t1");
        assert_eq!(ShimCacheEntry::decode(&s).unwrap(), e);
    }

    #[test]
    fn rejects_bad_columns() {
        assert!(ShimCacheEntry::decode("exe\tshim\tx").is_err());
        assert!(ShimCacheEntry::decode("exe\tshim\tx\t2").is_err());
        assert!(ShimCacheEntry::decode("foo\tshim\tx\t0").is_err());
    }
}
