use crate::util::{env_display_path, path_key_str};
use anyhow::{Context, Result};
use std::path::Path;
#[cfg(windows)]
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_SZ};
#[cfg(windows)]
use winreg::RegKey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathValue {
    pub value: String,
    /// true 表示注册表类型 REG_EXPAND_SZ（保留 %VAR% 展开语义）。
    pub expand: bool,
}

pub trait UserPathStore {
    fn read(&self) -> Result<Option<PathValue>>;
    fn write(&self, value: &PathValue) -> Result<()>;
    /// 通知系统环境块刷新（真实注册表实现广播 WM_SETTINGCHANGE；测试 store 默认无操作）。
    fn refresh_environment(&self) -> Result<()> {
        Ok(())
    }
}

/// 真实用户 PATH：HKCU\Environment\Path。
#[derive(Debug, Default, Clone, Copy)]
pub struct RegistryPathStore;

impl UserPathStore for RegistryPathStore {
    fn read(&self) -> Result<Option<PathValue>> {
        read_registry_path().context("读取 HKCU\\Environment\\Path 失败")
    }

    fn write(&self, value: &PathValue) -> Result<()> {
        write_registry_path(value).context("写入 HKCU\\Environment\\Path 失败")?;
        self.refresh_environment().context(
            "PATH 已写入注册表，但广播 WM_SETTINGCHANGE 失败；新终端可能仍读取旧 PATH，请重试或注销/重启",
        )?;
        Ok(())
    }

    fn refresh_environment(&self) -> Result<()> {
        broadcast_environment_change()
    }
}

#[cfg(windows)]
fn read_registry_path() -> Result<Option<PathValue>> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = match hkcu.open_subkey_with_flags("Environment", KEY_READ) {
        Ok(k) => k,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let raw = match key.get_raw_value("Path") {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let words: Vec<u16> = raw
        .bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let s = String::from_utf16_lossy(&words)
        .trim_end_matches('\0')
        .to_string();
    let expand = raw.vtype == REG_EXPAND_SZ;
    Ok(Some(PathValue { value: s, expand }))
}

#[cfg(windows)]
fn write_registry_path(value: &PathValue) -> Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = match hkcu.open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE) {
        Ok(k) => k,
        Err(_) => {
            let (k, _) = hkcu.create_subkey("Environment")?;
            k
        }
    };
    let mut bytes = Vec::with_capacity((value.value.len() + 1) * 2);
    for u in value.value.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    let vtype = if value.expand { REG_EXPAND_SZ } else { REG_SZ };
    let raw = winreg::RegValue { bytes, vtype };
    key.set_raw_value("Path", &raw)?;
    Ok(())
}

#[cfg(windows)]
fn broadcast_environment_change() -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    // lParam 必须指向以 NUL 结尾的 UTF-16 字符串 "Environment"。
    let env: Vec<u16> = std::ffi::OsStr::new("Environment")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut result: usize = 0;
    let ret = unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            env.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1000,
            &mut result,
        )
    };
    if ret == 0 {
        let err = std::io::Error::last_os_error();
        anyhow::bail!("SendMessageTimeoutW(WM_SETTINGCHANGE) 返回 0: {err}");
    }
    Ok(())
}

#[cfg(not(windows))]
fn broadcast_environment_change() -> Result<()> {
    Ok(())
}

#[cfg(not(windows))]
fn read_registry_path() -> Result<Option<PathValue>> {
    anyhow::bail!("仅 Windows 支持 HKCU PATH")
}

#[cfg(not(windows))]
fn write_registry_path(_value: &PathValue) -> Result<()> {
    anyhow::bail!("仅 Windows 支持 HKCU PATH")
}

fn clean_entry(entry: &str) -> &str {
    entry.trim().trim_matches('"').trim()
}

pub fn path_entries(value: &str) -> impl Iterator<Item = &str> {
    value.split(';').map(clean_entry).filter(|s| !s.is_empty())
}

/// 仅用于路径比较的环境变量展开（`%VAR%`）；不改变落盘的 PATH 原文。
/// 未定义的变量或没有闭合 `%` 的部分原样保留。
fn expand_percent_with<F>(entry: &str, lookup: F) -> String
where
    F: Fn(&str) -> Option<String>,
{
    let mut out = String::with_capacity(entry.len());
    let mut rest = entry;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        if !name.is_empty() {
            if let Some(value) = lookup(name) {
                out.push_str(&value);
                rest = &after[end + 1..];
                continue;
            }
        }
        out.push('%');
        out.push_str(name);
        out.push('%');
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn entry_matches(entry: &str, target: &Path) -> bool {
    let entry = clean_entry(entry);
    if entry.is_empty() {
        return false;
    }
    // 带 %VAR% 的项按当前进程环境展开后再比较（与 Windows PATH 语义一致）。
    let expanded = expand_percent_with(entry, |name| std::env::var(name).ok());
    path_key_str(&expanded) == path_key_str(&target.to_string_lossy())
}

/// Windows 的 PATH 搜索不识别正斜杠项（如 `C:/my/bin`），只有本机分隔符算有效。
fn entry_uses_native_separators(entry: &str) -> bool {
    !cfg!(windows) || !entry.contains('/')
}

pub fn path_contains_bin(value: Option<&str>, bin: &Path) -> bool {
    match value {
        Some(v) => {
            path_entries(v).any(|e| entry_matches(e, bin) && entry_uses_native_separators(e))
        }
        None => false,
    }
}

/// 若 PATH 中存在等价但格式不规范的 bin 项（旧版本写入的正斜杠），
/// 将其替换为本机路径格式并去重；没有等价项时返回 None。
fn repair_equivalent_bin_entry(value: &str, bin: &Path, native: &str) -> Option<String> {
    let mut replaced = false;
    let mut out: Vec<String> = Vec::new();
    for raw in value.split(';') {
        let cleaned = clean_entry(raw);
        if cleaned.is_empty() {
            continue;
        }
        if entry_matches(cleaned, bin) {
            if !replaced {
                out.push(native.to_string());
                replaced = true;
            }
        } else {
            out.push(raw.trim().to_string());
        }
    }
    replaced.then(|| out.join(";"))
}

/// 幂等追加：PATH 已含规范的 bin 项时原样返回 changed=false。
/// 若只有旧版本写入的正斜杠等价项，则原地修复成本机路径格式。
pub fn ensure_bin_in_path(value: Option<&str>, bin: &Path) -> (String, bool) {
    let bin_str = env_display_path(bin);
    let current = value.unwrap_or("");
    if path_contains_bin(Some(current), bin) {
        return (current.to_string(), false);
    }
    if let Some(repaired) = repair_equivalent_bin_entry(current, bin, &bin_str) {
        let changed = repaired != current;
        return (repaired, changed);
    }
    let trimmed = current.trim_end_matches(';');
    let new_value = if trimmed.trim().is_empty() {
        bin_str
    } else {
        format!("{trimmed};{bin_str}")
    };
    (new_value, true)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceOutcome {
    pub value: String,
    pub old_present: bool,
    pub changed: bool,
}

/// 把 PATH 中的 old_bin 替换为 new_bin；old_bin 不存在时不追加。
/// 只替换与 old_bin 等价的项；替换后对 new_bin 去重。
pub fn replace_bin_in_path(value: &str, old_bin: &Path, new_bin: &Path) -> ReplaceOutcome {
    if path_key_str(&crate::util::display_path(old_bin))
        == path_key_str(&crate::util::display_path(new_bin))
    {
        return ReplaceOutcome {
            value: value.to_string(),
            old_present: path_contains_bin(Some(value), old_bin),
            changed: false,
        };
    }
    let new_display = env_display_path(new_bin);
    let mut out: Vec<String> = Vec::new();
    let mut old_present = false;
    let mut changed = false;

    for raw in value.split(';') {
        let cleaned = clean_entry(raw);
        if cleaned.is_empty() {
            continue;
        }
        let is_old = entry_matches(cleaned, old_bin);
        let is_new = entry_matches(cleaned, new_bin);
        if is_old {
            old_present = true;
            changed = true;
            // 已有同值 new_bin（含 %VAR% 等价项）时不再添加重复项。
            if !out.iter().any(|e| entry_matches(e, new_bin)) {
                out.push(new_display.clone());
            }
            continue;
        }
        if is_new && out.iter().any(|e| entry_matches(e, new_bin)) {
            continue;
        }
        out.push(raw.trim().to_string());
    }
    let new_value = out.join(";");
    if !old_present {
        // 不修改任何内容（旧值原样返回，避免无意中规范化用户 PATH）。
        return ReplaceOutcome {
            value: value.to_string(),
            old_present: false,
            changed: false,
        };
    }
    if new_value == value {
        changed = false;
    }
    ReplaceOutcome {
        value: new_value,
        old_present,
        changed,
    }
}

/// 实际把 <root>\bin 加入当前用户 PATH。
pub fn add_bin_to_user_path<S: UserPathStore + ?Sized>(store: &S, bin: &Path) -> Result<bool> {
    let current = store.read()?;
    let (new_value, changed) = ensure_bin_in_path(current.as_ref().map(|v| v.value.as_str()), bin);
    if !changed {
        // PATH 已包含时也广播一次：修复“条目已存在但 explorer 尚未刷新环境块”的情况。
        store.refresh_environment()?;
        return Ok(false);
    }
    let expand = current.as_ref().map(|v| v.expand).unwrap_or(true);
    store.write(&PathValue {
        value: new_value,
        expand,
    })?;
    Ok(true)
}

/// 移动后修复用户 PATH：仅当旧 bin 存在时替换，不主动新增。
pub fn relocate_user_path<S: UserPathStore + ?Sized>(
    store: &S,
    old_bin: &Path,
    new_bin: &Path,
) -> Result<bool> {
    let Some(current) = store.read()? else {
        return Ok(false);
    };
    let outcome = replace_bin_in_path(&current.value, old_bin, new_bin);
    if !outcome.changed {
        return Ok(false);
    }
    store.write(&PathValue {
        value: outcome.value,
        expand: current.expand,
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemoryStore(std::cell::RefCell<Option<PathValue>>);
    impl UserPathStore for MemoryStore {
        fn read(&self) -> Result<Option<PathValue>> {
            Ok(self.0.borrow().clone())
        }
        fn write(&self, value: &PathValue) -> Result<()> {
            *self.0.borrow_mut() = Some(value.clone());
            Ok(())
        }
    }

    #[test]
    fn ensure_is_idempotent_and_case_insensitive() {
        let bin = Path::new(r"C:\My\bin");
        let (v, changed) = ensure_bin_in_path(Some(r"C:\Windows;c:\my\BIN\"), bin);
        assert!(!changed);
        assert_eq!(v, r"C:\Windows;c:\my\BIN\");

        let (v, changed) = ensure_bin_in_path(Some(r"C:\Windows;"), bin);
        assert!(changed);
        assert_eq!(
            v,
            format!(r"C:\Windows;{}", env_display_path(Path::new("C:/My/bin")))
        );
        assert!(!v.replacen(r"C:\Windows;", "", 1).contains('/'));
        let (v2, changed2) = ensure_bin_in_path(Some(&v), bin);
        assert!(!changed2);
        assert_eq!(v, v2);
    }

    #[test]
    fn ensure_repairs_legacy_forward_slash_entry() {
        let bin = Path::new(r"C:\my\bin");
        if !cfg!(windows) {
            return;
        }
        // 旧版本写入的 C:/my/bin 在 Windows PATH 中无效，应原地修复而不是重复追加。
        let legacy = r"C:\Windows;C:/my/bin";
        assert!(!path_contains_bin(Some(legacy), bin));
        let (v, changed) = ensure_bin_in_path(Some(legacy), bin);
        assert!(changed);
        assert_eq!(v, r"C:\Windows;C:\my\bin");
        assert!(path_contains_bin(Some(&v), bin));
        let (v2, changed2) = ensure_bin_in_path(Some(&v), bin);
        assert!(!changed2);
        assert_eq!(v, v2);
    }

    #[test]
    fn ensure_handles_empty() {
        let (v, changed) = ensure_bin_in_path(None, Path::new(r"D:\box\bin"));
        assert!(changed);
        assert_eq!(v, env_display_path(Path::new(r"D:\box\bin")));
    }

    #[test]
    fn replace_only_when_old_present() {
        let old = Path::new(r"C:\old\bin");
        let new = Path::new(r"D:\new\bin");
        let o = replace_bin_in_path(r"C:\Windows;C:\old\bin;%USERPROFILE%\x", old, new);
        assert!(o.old_present && o.changed);
        assert_eq!(
            o.value,
            format!(
                r"C:\Windows;{};%USERPROFILE%\x",
                env_display_path(Path::new(r"D:\new\bin"))
            )
        );

        let o = replace_bin_in_path(r"C:\Windows;%USERPROFILE%\x", old, new);
        assert!(!o.old_present);
        assert!(!o.changed);
        assert_eq!(o.value, r"C:\Windows;%USERPROFILE%\x");
    }

    #[test]
    fn replace_same_path_is_noop() {
        let p = r"C:\Windows;C:\My\bin;%USERPROFILE%\x";
        let o = replace_bin_in_path(p, Path::new(r"c:\my\BIN"), Path::new(r"C:/My/bin"));
        assert!(o.old_present);
        assert!(!o.changed);
        assert_eq!(o.value, p);
    }

    #[test]
    fn replace_removes_duplicate_new_entries() {
        let old = Path::new(r"C:\old\bin");
        let new = Path::new(r"C:\new\bin");
        let o = replace_bin_in_path(r"C:\new\bin;C:\old\bin;c:\NEW\bin", old, new);
        assert_eq!(o.value, env_display_path(Path::new(r"C:\new\bin")));
        assert!(o.changed);
    }

    #[test]
    fn expands_percent_vars_for_comparison() {
        let lookup = |name: &str| match name.to_ascii_uppercase().as_str() {
            "TOOLS" => Some(r"D:\Tools".to_string()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        assert_eq!(
            expand_percent_with(r"%TOOLS%\my\bin", lookup),
            r"D:\Tools\my\bin"
        );
        assert_eq!(
            expand_percent_with(r"%UNKNOWN%\x%TOOLS%", lookup),
            r"%UNKNOWN%\xD:\Tools"
        );
        assert_eq!(
            expand_percent_with(r"%UNKNOWN%\x%EMPTY%", lookup),
            r"%UNKNOWN%\x"
        );
        assert_eq!(expand_percent_with("a%%b", lookup), "a%%b");
        assert_eq!(
            expand_percent_with("a%unterminated", lookup),
            "a%unterminated"
        );
    }

    #[test]
    fn memory_store_add_preserves_registry_value_type() {
        let store = MemoryStore(std::cell::RefCell::new(Some(PathValue {
            value: r"C:\Windows".into(),
            expand: false,
        })));
        assert!(add_bin_to_user_path(&store, Path::new(r"C:\tools\bin")).unwrap());
        let written = store.read().unwrap().unwrap();
        assert!(!written.expand);
        assert!(written
            .value
            .contains(&env_display_path(Path::new(r"C:\tools\bin"))));
    }

    #[test]
    fn memory_store_add_relocate() {
        let store = MemoryStore(std::cell::RefCell::new(Some(PathValue {
            value: r"C:\Windows;C:\old\bin".into(),
            expand: true,
        })));
        assert!(!add_bin_to_user_path(&store, Path::new(r"C:\old\bin")).unwrap());
        assert!(add_bin_to_user_path(&store, Path::new(r"C:\new\bin")).unwrap());
        assert!(!add_bin_to_user_path(&store, Path::new(r"C:\new\bin")).unwrap());
        let relocated =
            relocate_user_path(&store, Path::new(r"C:\old\bin"), Path::new(r"C:\moved\bin"))
                .unwrap();
        assert!(relocated);
        let v = store.read().unwrap().unwrap().value;
        assert!(v.contains(&env_display_path(Path::new(r"C:\moved\bin"))));
        assert!(v.contains(&env_display_path(Path::new(r"C:\new\bin"))));
        assert!(!v.contains("old"));
    }
}
