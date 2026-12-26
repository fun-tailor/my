use anyhow::{Context, Result};
use sha1::{Digest, Sha1};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 把路径文本统一为正斜杠（只处理展示/落盘格式，不改变语义）。
pub fn forward_slashes(s: &str) -> String {
    s.replace('\\', "/")
}

/// 去掉 Windows canonicalize 产生的 `\\?\` 前缀。
pub fn strip_verbatim(s: &str) -> String {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.to_string()
    }
}

/// 规范展示：绝对路径、正斜杠、去掉 `\\?\`、去掉末尾斜杠（盘符根除外）。
pub fn display_path(path: &Path) -> String {
    let raw = strip_verbatim(&path.to_string_lossy());
    let mut s = forward_slashes(&raw);
    while s.len() > 1 && s.ends_with('/') && !is_drive_root(&s) {
        s.pop();
    }
    s
}

/// 本机环境变量（如用户 PATH）中使用的路径格式：Windows 用反斜杠，其它平台用正斜杠。
/// Windows 的 PATH 不识别 `C:/my/bin` 这种正斜杠写法，因此写 PATH 必须用本函数。
pub fn env_display_path(path: &Path) -> String {
    let displayed = display_path(path);
    if cfg!(windows) {
        displayed.replace('/', "\\")
    } else {
        displayed
    }
}

pub fn is_drive_root(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/')
        || (b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        || s == "/"
}

/// 用于 Windows 路径比较的键：正斜杠、小写、无末尾斜杠。
pub fn path_key(path: &Path) -> String {
    let s = display_path(path).to_lowercase();
    if is_drive_root(&s) {
        s
    } else {
        s.trim_end_matches('/').to_string()
    }
}

pub fn path_key_str(s: &str) -> String {
    let p = Path::new(s);
    path_key(p)
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// 目标所在目录若不存在则创建。
pub fn ensure_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).with_context(|| format!("无法创建目录 {}", path.display()))
}

/// 同目录临时文件 + rename。用于 manifest/config 等关键 JSON/TOML。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let tmp = path.with_file_name(format!(".{file_name}.tmp.{pid}.{n}"));
    fs::write(&tmp, bytes).with_context(|| format!("无法写入临时文件 {}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, path) {
        // Windows 上极少数情况下 rename 不能覆盖；退化为 remove + rename。
        if path.exists() {
            if let Err(remove_err) = fs::remove_file(path) {
                let _ = fs::remove_file(&tmp);
                return Err(err).with_context(|| {
                    format!(
                        "无法替换 {}（尝试删除旧文件也失败: {}）",
                        path.display(),
                        remove_err
                    )
                });
            }
            fs::rename(&tmp, path).with_context(|| format!("无法替换 {}", path.display()))?;
        } else {
            let _ = fs::remove_file(&tmp);
            return Err(err).with_context(|| format!("无法替换 {}", path.display()));
        }
    }
    Ok(())
}

pub fn write_text(path: &Path, text: &str) -> Result<()> {
    write_atomic(path, text.as_bytes())
}

/// 尺寸足够小的文件直接读入内存比较内容。
pub fn files_equal(a: &Path, b: &Path) -> bool {
    match (fs::read(a), fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// SHA-1 摘要（十六进制），用于校验 `bin/my.exe` 是否被替换。
pub fn sha1_file(path: &Path) -> Result<String> {
    let mut file =
        fs::File::open(path).with_context(|| format!("无法读取文件 {}", path.display()))?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("读取文件失败 {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn now_compact() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// 生成可安全写入 TOML 基本字符串的值。
pub fn toml_string(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

pub fn root_has_risky_chars(root_display: &str) -> bool {
    !root_display.is_ascii() || root_display.chars().any(|c| c.is_whitespace())
}

/// 读取子目录（仅 directory）并按文件名排序。
pub fn sorted_subdirs(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("无法读取目录 {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            out.push(path);
        }
    }
    out.sort_by(|a, b| {
        let an = a.file_name().map(|s| s.to_string_lossy().to_lowercase());
        let bn = b.file_name().map(|s| s.to_string_lossy().to_lowercase());
        an.cmp(&bn)
    });
    Ok(out)
}

/// 去掉 Windows 常见 verbatim 前缀后的 native 路径，便于展示。
pub fn native_display(path: &Path) -> String {
    strip_verbatim(&path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_verbatim_and_slashes() {
        assert_eq!(display_path(Path::new(r"\\?\C:\my\")), "C:/my");
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\srv\share\x")),
            "//srv/share/x"
        );
        assert!(is_drive_root("c:/"));
        assert!(!is_drive_root("c:/my"));
        let env_bin = env_display_path(Path::new("C:/my/bin"));
        if cfg!(windows) {
            assert_eq!(env_bin, r"C:\my\bin");
        } else {
            assert_eq!(env_bin, "C:/my/bin");
        }
    }

    #[test]
    fn toml_strings_are_valid() {
        let s = toml_string("a\"b");
        let wrapped = format!("x = {s}\n");
        let parsed: toml::Value = toml::from_str(&wrapped).unwrap();
        assert_eq!(parsed["x"].as_str(), Some("a\"b"));
        assert_eq!(toml_string("目录"), "\"目录\"");
        assert_eq!(toml_string("plain"), "\"plain\"");
    }
}
