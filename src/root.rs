use crate::util::{display_path, is_drive_root, path_key, strip_verbatim};
use anyhow::{bail, Context, Result};
use sha1::{Digest, Sha1};
use std::fs;
use std::path::{Path, PathBuf};

/// 已确定并规范化的工具箱 root。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    path: PathBuf,
    display: String,
    hash: String,
}

impl Root {
    /// 从已存在的目录构造 root（canonicalize）。
    pub fn from_existing(path: &Path) -> Result<Self> {
        let canonical = fs::canonicalize(path)
            .with_context(|| format!("无法定位 root 目录 {}", path.display()))?;
        let cleaned = PathBuf::from(strip_verbatim(&canonical.to_string_lossy()));
        let display = display_path(&cleaned);
        if is_drive_root(&display) {
            bail!(
                "拒绝把盘符根目录 {} 作为工具箱 root，请选择专用目录（如 C:/my）",
                display
            );
        }
        let hash = hash_root_display(&display);
        Ok(Self {
            path: cleaned,
            display,
            hash,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn display(&self) -> &str {
        &self.display
    }

    pub fn hash(&self) -> &str {
        &self.hash
    }

    pub fn meta_dir(&self) -> PathBuf {
        self.path.join("_meta")
    }

    pub fn config_path(&self) -> PathBuf {
        self.meta_dir().join("config.toml")
    }

    pub fn categories_path(&self) -> PathBuf {
        self.meta_dir().join("categories.toml")
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.meta_dir().join("manifest.json")
    }

    pub fn shim_cache_dir(&self) -> PathBuf {
        self.meta_dir().join("shim_cache")
    }

    pub fn projects_dir(&self) -> PathBuf {
        self.path.join("projects")
    }

    pub fn bin_dir(&self) -> PathBuf {
        self.path.join("bin")
    }

    pub fn my_exe(&self) -> PathBuf {
        self.bin_dir().join("my.exe")
    }

    pub fn contract_path(&self) -> PathBuf {
        self.path.join("CONTRACT.md")
    }

    pub fn readme_path(&self) -> PathBuf {
        self.path.join("README.md")
    }

    /// 在 root 内解析相对（正斜杠）路径；忽略空段、`.` 与 `..`，防止逃出 root。
    pub fn join_relative(&self, rel: &str) -> PathBuf {
        let mut p = self.path.clone();
        for part in rel.split('/') {
            if !part.is_empty() && part != "." && part != ".." {
                p.push(part);
            }
        }
        p
    }

    /// 把 root 内路径转成相对（正斜杠），不在 root 内则返回 None。
    pub fn relative_forward(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.path).ok()?;
        let s = display_path(rel);
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

impl std::fmt::Display for Root {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display)
    }
}

/// root 字符串的 hash（大小写/斜杠已归一，Windows 不区分大小写）。
pub fn hash_root_display(display: &str) -> String {
    let mut normalized = display.replace('\\', "/").to_lowercase();
    while normalized.len() > 1 && normalized.ends_with('/') && !is_drive_root(&normalized) {
        normalized.pop();
    }
    let mut hasher = Sha1::new();
    hasher.update(normalized.as_bytes());
    format!("sha1:{:x}", hasher.finalize())
}

/// 仅当 exe 位于名为 `bin` 的目录中时，推断 `<root>`。
pub fn root_from_exe(exe: &Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    let name = parent.file_name()?.to_str()?;
    if !name.eq_ignore_ascii_case("bin") {
        return None;
    }
    let root = parent.parent()?;
    if root.as_os_str().is_empty() {
        return None;
    }
    Some(root.to_path_buf())
}

/// 由 current_exe 推断并规范化 root；失败返回 None（由调用方给用户友好错误）。
pub fn infer_root_from_exe(exe: &Path) -> Option<Root> {
    let raw = root_from_exe(exe)?;
    Root::from_existing(&raw).ok()
}

/// 把用户传入的 root 目录解析为绝对路径并创建，然后规范化。
pub fn prepare_explicit_root(dir: &Path, cwd: &Path) -> Result<Root> {
    let abs = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        cwd.join(dir)
    };
    fs::create_dir_all(&abs).with_context(|| format!("无法创建 root 目录 {}", abs.display()))?;
    Root::from_existing(&abs)
}

/// 计算某个已存在路径的 key，方便测试/比较。
pub fn root_key(root: &Root) -> String {
    path_key(root.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_ignores_case_and_slashes() {
        assert_eq!(hash_root_display("C:/My"), hash_root_display("c:\\my\\"));
        assert_ne!(hash_root_display("C:/my"), hash_root_display("D:/my"));
    }

    #[test]
    fn root_requires_bin_parent() {
        assert_eq!(
            root_from_exe(Path::new(r"C:\my\bin\my.exe")),
            Some(PathBuf::from(r"C:\my"))
        );
        assert_eq!(root_from_exe(Path::new(r"C:\my\tools\my.exe")), None);
        // 盘符根目录作为 root 会在 Root::from_existing 中被拒绝。
        assert_eq!(
            root_from_exe(Path::new(r"C:\bin\my.exe")),
            Some(PathBuf::from(r"C:\"))
        );
    }

    #[test]
    fn relative_forward_uses_slashes() {
        let cwd = std::env::current_dir().unwrap();
        let r = Root::from_existing(&cwd).unwrap();
        let abs = r.path().join("projects").join("tree").join("tree.exe");
        assert_eq!(
            r.relative_forward(&abs),
            Some("projects/tree/tree.exe".into())
        );
        assert_eq!(
            r.join_relative("projects/tree/tree.exe"),
            r.path().join("projects").join("tree").join("tree.exe")
        );
    }
}
