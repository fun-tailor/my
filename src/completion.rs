use crate::manifest::Manifest;
use crate::project::is_reserved;
use std::io::Write;

/// PowerShell 全名补全脚本（仅补全 `my <Tab>` 的第一个参数位置）。
/// 候选来自 `my list --names-only`：只含工具全名，不含别名/缩写/保留字；cmd 不提供补全。
pub const POWERSHELL_COMPLETION: &str = r#"# my PowerShell 补全：只补全工具全名（不补全别名/缩写/保留字）；cmd 不提供补全
# 用法：my completion powershell | Invoke-Expression
Register-ArgumentCompleter -Native -CommandName my -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)

    # 仅 `my <Tab>` / `my <前缀><Tab>` 的第一个参数位置补全；后续工具参数位置不补全。
    # 注意：$commandAst.Extent.Text 会丢掉尾部空白，且 $cursorPosition 相对整行，故用 AST 元素数量判断。
    $count = $commandAst.CommandElements.Count
    $isFirstArg = ($count -eq 1 -and $cursorPosition -gt $commandAst.Extent.EndOffset) -or
                  ($count -eq 2 -and $wordToComplete.Length -gt 0)
    if (-not $isFirstArg) { return }

    my list --names-only 2>$null | Where-Object {
        $_ -and $_.StartsWith($wordToComplete, [System.StringComparison]::OrdinalIgnoreCase)
    } | ForEach-Object {
        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
    }
}
"#;

pub fn powershell_script() -> &'static str {
    POWERSHELL_COMPLETION
}

/// 补全候选：生效工具的全名（排除保留字；保留字必须走 my 子命令，不能直接 `my <保留字>` 调工具）。
pub fn completion_names(manifest: &Manifest) -> Vec<String> {
    let mut names: Vec<String> = manifest
        .tools
        .values()
        .filter(|e| !is_reserved(&e.name))
        .map(|e| e.name.clone())
        .collect();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
    names
}

pub fn print_names(manifest: &Manifest, out: &mut dyn Write) -> std::io::Result<()> {
    for name in completion_names(manifest) {
        writeln!(out, "{name}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ToolEntry;

    fn entry(name: &str) -> ToolEntry {
        ToolEntry {
            name: name.into(),
            project: Some(format!("projects/{name}")),
            kind: Some("exe".into()),
            exe: Some(format!("projects/{name}/{name}.exe")),
            external: None,
            external_path: None,
            portable: None,
            shim: Some(format!("bin/{name}.exe")),
            shim_mode: "shim".into(),
            category: None,
            keywords: vec![],
            aliases: vec!["rd".into()],
            aliases_auto: false,
            description: String::new(),
            detach: false,
            reserved: false,
            priority: 10,
            simplify: true,
            shadow: false,
            shadowed_by: None,
        }
    }

    #[test]
    fn powershell_script_registers_full_name_completion() {
        let s = powershell_script();
        assert!(s.contains("Register-ArgumentCompleter"));
        assert!(s.contains("-CommandName my"));
        assert!(s.contains("my list --names-only"));
        assert!(s.contains("CompletionResult"));
        // 只补全第一个参数位置：空首参（my 后空格）或正在输入首参；后续参数不补全。
        assert!(s.contains("$commandAst.CommandElements.Count"), "{s}");
        assert!(s.contains("$count -eq 1"), "{s}");
        assert!(s.contains("$count -eq 2"), "{s}");
        assert!(
            s.contains("$cursorPosition -gt $commandAst.Extent.EndOffset"),
            "{s}"
        );
    }

    #[test]
    fn completion_names_only_full_names_and_not_reserved() {
        let mut m = Manifest::empty();
        for n in ["tree", "rs_docs", "list", "文档工具"] {
            m.tools.insert(n.into(), entry(n));
        }
        let names = completion_names(&m);
        assert_eq!(names, vec!["rs_docs", "tree", "文档工具"]);
        let mut buf = Vec::new();
        print_names(&m, &mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            vec!["rs_docs", "tree", "文档工具"]
        );
        assert!(!text.contains("rd"));
        assert!(!text.lines().any(|l| l == "list"));
    }
}
