use crate::util::{ensure_dir, write_text};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// 唯一契约模板：仓库根目录的 CONTRACT.md 在编译期嵌入。
pub const CONTRACT_MD: &str = include_str!("../CONTRACT.md");

pub fn contract_text() -> &'static str {
    CONTRACT_MD
}

/// 等价 `my contract --write <dir>`：写入 `<dir>/CONTRACT.md`。
pub fn write_contract_to_dir(dir: &Path) -> Result<PathBuf> {
    ensure_dir(dir).with_context(|| format!("无法创建输出目录 {}", dir.display()))?;
    let path = dir.join("CONTRACT.md");
    write_text(&path, CONTRACT_MD).with_context(|| format!("写入 {} 失败", path.display()))?;
    Ok(path)
}

/// 确保 root/CONTRACT.md 与当前模板一致；返回是否发生写入。
pub fn sync_contract_file(path: &Path) -> Result<bool> {
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == CONTRACT_MD {
            return Ok(false);
        }
    }
    write_text(path, CONTRACT_MD).with_context(|| format!("写入 {} 失败", path.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_contract_has_key_sections() {
        assert!(CONTRACT_MD.contains("## 3. 资源定位（最重要）"));
        assert!(CONTRACT_MD.contains("init-root"));
    }
}
