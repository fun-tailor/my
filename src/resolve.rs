use crate::config::Config;
use crate::manifest::{Manifest, ToolEntry};
use crate::project::is_reserved;
use std::collections::{BTreeMap, BTreeSet};

/// 是否属于可简化（前缀 / 自动缩写）的全英文工具名。
/// 含中文等非 ASCII 字符的工具名只能全名调用。
pub fn is_english_name(name: &str) -> bool {
    name.is_ascii() && name.chars().any(|c| c.is_ascii_alphabetic())
}

/// 规范化单个别名；非法值返回 None（调用方静默忽略）。
pub fn normalize_alias(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let low = trimmed.to_lowercase();
    if low.starts_with('-')
        || low == "my"
        || is_reserved(&low)
        || low.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#'
                )
        })
    {
        return None;
    }
    Some(low)
}

pub fn normalize_aliases(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for s in raw {
        if let Some(a) = normalize_alias(s) {
            if seen.insert(a.clone()) {
                out.push(a);
            }
        }
    }
    out
}

/// 全英文名按 `_`、`-`、空白、大写字母边界拆词，每词取首字母并转小写。
/// 例：`rs_docs` / `RustDocs` → `rd`，`rsdocs` → `r`；非全英文返回 None。
pub fn derive_acronym(name: &str) -> Option<String> {
    if !is_english_name(name) {
        return None;
    }
    let chars: Vec<char> = name.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();

    let flush = |cur: &mut String, words: &mut Vec<String>| {
        if !cur.is_empty() {
            words.push(std::mem::take(cur));
        }
    };

    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || c == '-' || c.is_whitespace() {
            flush(&mut cur, &mut words);
            continue;
        }
        if c.is_ascii_uppercase() && !cur.is_empty() {
            let prev = chars[i - 1];
            let next_lower = chars
                .get(i + 1)
                .map(|n| n.is_ascii_lowercase())
                .unwrap_or(false);
            let boundary = prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_lower);
            if boundary {
                flush(&mut cur, &mut words);
            }
        }
        cur.push(c);
    }
    flush(&mut cur, &mut words);

    let mut acr = String::new();
    for word in words {
        if let Some(ch) = word.chars().find(|c| c.is_ascii_alphabetic()) {
            acr.push(ch.to_ascii_lowercase());
        }
    }
    if acr.is_empty() {
        None
    } else {
        Some(acr)
    }
}

pub fn derive_acronym_aliases(name: &str) -> Vec<String> {
    derive_acronym(name).into_iter().collect()
}

/// 从项目 `[package]` 提取 manifest 用的别名元数据：
/// `(aliases, aliases_auto)`；字段缺失时 aliases_auto=true，由 `[resolve].auto_acronym` 决定动态缩写。
pub fn aliases_from_package(pkg: &crate::project::Package) -> (Vec<String>, bool) {
    match &pkg.aliases {
        Some(raw) => (normalize_aliases(raw), false),
        None => (Vec::new(), true),
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    tool: String,
    single_auto: bool,
    priority: u32,
    sort_key: String,
}

/// 返回 (归一化别名, 是否为自动派生的单字母缩写)。
fn alias_candidates(entry: &ToolEntry, cfg: &Config) -> Vec<(String, bool)> {
    if !entry.simplify || !is_english_name(&entry.name) {
        return Vec::new();
    }
    if entry.aliases_auto {
        if !cfg.resolve.auto_acronym {
            return Vec::new();
        }
        return derive_acronym(&entry.name)
            .and_then(|raw| normalize_alias(&raw))
            .map(|a| {
                let single = a.chars().count() == 1;
                vec![(a, single)]
            })
            .unwrap_or_default();
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in &entry.aliases {
        if let Some(a) = normalize_alias(raw) {
            if a == entry.name.to_lowercase() {
                continue;
            }
            if seen.insert(a.clone()) {
                out.push((a, false));
            }
        }
    }
    out
}

#[derive(Debug, Default, Clone)]
pub struct AliasResolution {
    /// alias（小写）→ 生效工具全名。
    pub by_alias: BTreeMap<String, String>,
    /// 工具名（小写）→ 该工具当前生效的别名（保持用户书写顺序）。
    pub aliases_for: BTreeMap<String, Vec<String>>,
    /// 冲突告警（供 `my sync` 输出；不阻断）。
    pub warnings: Vec<String>,
}

/// 汇总所有生效工具的别名并处理冲突。
pub fn resolve_aliases<'a, I>(entries: I, cfg: &Config) -> AliasResolution
where
    I: IntoIterator<Item = &'a ToolEntry>,
{
    let entries: Vec<&ToolEntry> = entries.into_iter().collect();
    let active_names: BTreeSet<String> = entries.iter().map(|e| e.name.to_lowercase()).collect();

    let mut candidates_by_tool: Vec<(&ToolEntry, Vec<(String, bool)>)> = Vec::new();
    let mut groups: BTreeMap<String, Vec<Candidate>> = BTreeMap::new();

    for entry in &entries {
        let cands = alias_candidates(entry, cfg);
        for (alias, single_auto) in &cands {
            // 别名不得占用任何工具全名（全名优先，保留字必须全名调用）。
            if active_names.contains(alias) {
                continue;
            }
            groups.entry(alias.clone()).or_default().push(Candidate {
                tool: entry.name.clone(),
                single_auto: *single_auto,
                priority: entry.priority,
                sort_key: entry.sort_key(),
            });
        }
        candidates_by_tool.push((entry, cands));
    }

    let mut res = AliasResolution::default();
    let mut winner_by_alias: BTreeMap<String, String> = BTreeMap::new();

    for (alias, mut group) in groups {
        if group.is_empty() {
            continue;
        }
        if group.len() == 1 {
            let winner = group.remove(0);
            res.by_alias.insert(alias.clone(), winner.tool.clone());
            winner_by_alias.insert(alias, winner.tool);
            continue;
        }

        // 单字母自动缩写只在唯一时自动生效；发生冲突时不自动选中。
        let all_tools: Vec<String> = {
            let mut names: Vec<String> = group.iter().map(|c| c.tool.clone()).collect();
            names.sort();
            names.dedup();
            names
        };
        let had_single_auto = group.iter().any(|c| c.single_auto);
        if had_single_auto {
            group.retain(|c| !c.single_auto);
        }
        if group.is_empty() {
            res.warnings.push(format!(
                "单字母自动缩写 \"{alias}\" 冲突（{}），未自动注册；可在 my.toml 手写 aliases = [\"{alias}\"] 显式指定",
                all_tools.join(", ")
            ));
            continue;
        }
        if group.len() == 1 {
            let winner = group.remove(0);
            res.warnings.push(format!(
                "单字母自动缩写 \"{alias}\" 冲突（{}），未自动生效；由 {} 的显式别名生效",
                all_tools.join(", "),
                winner.tool
            ));
            res.by_alias.insert(alias.clone(), winner.tool.clone());
            winner_by_alias.insert(alias, winner.tool);
            continue;
        }
        // 与同名工具冲突一致：按 priority 高者胜；同优先级按稳定 sort_key。
        group.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
        let mut winner_idx = 0usize;
        for (i, c) in group.iter().enumerate().skip(1) {
            if c.priority > group[winner_idx].priority {
                winner_idx = i;
            }
        }
        let winner = group.remove(winner_idx);
        res.warnings.push(format!(
            "别名 \"{alias}\" 冲突（{}）；按 priority 由 {} 生效",
            all_tools.join(", "),
            winner.tool
        ));
        res.by_alias.insert(alias.clone(), winner.tool.clone());
        winner_by_alias.insert(alias, winner.tool);
    }

    // 按原书写顺序记录每个工具的生效别名。
    for (entry, cands) in candidates_by_tool {
        let mut list = Vec::new();
        let mut seen = BTreeSet::new();
        for (alias, _) in cands {
            if winner_by_alias.get(&alias).map(String::as_str) == Some(entry.name.as_str())
                && seen.insert(alias.clone())
            {
                list.push(alias);
            }
        }
        if !list.is_empty() {
            res.aliases_for.insert(entry.name.to_lowercase(), list);
        }
    }
    res
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveSource {
    Exact,
    Prefix,
    Alias,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveOutcome {
    Resolved { name: String, source: ResolveSource },
    Ambiguous { candidates: Vec<String> },
    NotFound,
}

/// `argv[1]` / `my run <input>` 的工具名解析（保留字与 `--` 由调用方先处理）。
pub fn resolve_tool(manifest: &Manifest, cfg: &Config, input: &str) -> ResolveOutcome {
    // 3. 精确工具全名（大小写不敏感）。
    if let Some(e) = manifest.find_active(input) {
        return ResolveOutcome::Resolved {
            name: e.name.clone(),
            source: ResolveSource::Exact,
        };
    }
    if input.is_empty() || input.starts_with('-') {
        return ResolveOutcome::NotFound;
    }

    // 4. 前缀匹配（仅全英文 + simplify = true + 非保留字工具）。
    let lower = input.to_lowercase();
    let mut prefix: Vec<String> = manifest
        .tools
        .values()
        .filter(|e| {
            e.simplify
                && is_english_name(&e.name)
                && !is_reserved(&e.name)
                && e.name.to_lowercase().starts_with(&lower)
        })
        .map(|e| e.name.clone())
        .collect();
    prefix.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
    prefix.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    if prefix.len() == 1 {
        return ResolveOutcome::Resolved {
            name: prefix.remove(0),
            source: ResolveSource::Prefix,
        };
    }
    if prefix.len() > 1 {
        return ResolveOutcome::Ambiguous { candidates: prefix };
    }

    // 5. alias / 自动缩写精确匹配。
    let aliases = resolve_aliases(manifest.tools.values(), cfg);
    if let Some(name) = aliases.by_alias.get(&lower) {
        return ResolveOutcome::Resolved {
            name: name.clone(),
            source: ResolveSource::Alias,
        };
    }
    ResolveOutcome::NotFound
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, priority: u32, aliases: Vec<&str>, aliases_auto: bool) -> ToolEntry {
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
            aliases: aliases.into_iter().map(ToString::to_string).collect(),
            aliases_auto,
            description: String::new(),
            detach: false,
            reserved: false,
            priority,
            shadow: false,
            simplify: true,
            shadowed_by: None,
        }
    }

    fn manifest(entries: Vec<ToolEntry>) -> Manifest {
        let mut m = Manifest::empty();
        for e in entries {
            m.tools.insert(e.name.clone(), e);
        }
        m
    }

    #[test]
    fn acronym_splitting_rules() {
        assert_eq!(derive_acronym("rsdocs").as_deref(), Some("r"));
        assert_eq!(derive_acronym("rs_docs").as_deref(), Some("rd"));
        assert_eq!(derive_acronym("rs-docs").as_deref(), Some("rd"));
        assert_eq!(derive_acronym("rs docs").as_deref(), Some("rd"));
        assert_eq!(derive_acronym("RustDocs").as_deref(), Some("rd"));
        assert_eq!(derive_acronym("RSDocs").as_deref(), Some("rd"));
        assert_eq!(derive_acronym("mp3_tag").as_deref(), Some("mt"));
        assert_eq!(derive_acronym("文档工具"), None);
        assert_eq!(derive_acronym("文档docs"), None);
        assert!(!is_english_name("中文"));
        assert!(!is_english_name("tree工具"));
        assert!(is_english_name("tree"));
    }

    #[test]
    fn aliases_are_sanitized_leniently() {
        assert_eq!(normalize_alias("  RD ").as_deref(), Some("rd"));
        assert_eq!(normalize_alias("list"), None, "保留字不可作别名");
        assert_eq!(normalize_alias("my"), None);
        assert_eq!(normalize_alias("--force"), None);
        assert_eq!(normalize_alias("#doc"), None);
        assert_eq!(normalize_alias("a/b"), None);
        assert_eq!(normalize_alias("a b"), None);
        assert_eq!(normalize_alias(""), None);
        assert_eq!(normalize_alias("文档").as_deref(), Some("文档"));
        assert_eq!(
            normalize_aliases(&["rd".into(), "RD".into(), "bad/name".into()]),
            vec!["rd"]
        );
    }

    #[test]
    fn exact_then_unique_prefix_then_alias() {
        let cfg = Config::default();
        let m = manifest(vec![
            entry("rust_docs", 10, vec!["rd", "doc"], false),
            entry("tree", 10, vec![], true),
            entry("red", 10, vec![], false),
            entry("render", 10, vec![], false),
        ]);
        assert_eq!(
            resolve_tool(&m, &cfg, "TREE"),
            ResolveOutcome::Resolved {
                name: "tree".into(),
                source: ResolveSource::Exact
            }
        );
        assert_eq!(
            resolve_tool(&m, &cfg, "ru"),
            ResolveOutcome::Resolved {
                name: "rust_docs".into(),
                source: ResolveSource::Prefix
            }
        );
        assert_eq!(
            resolve_tool(&m, &cfg, "rd"),
            ResolveOutcome::Resolved {
                name: "rust_docs".into(),
                source: ResolveSource::Alias
            }
        );
        match resolve_tool(&m, &cfg, "re") {
            ResolveOutcome::Ambiguous { candidates } => {
                assert_eq!(candidates, vec!["red", "render"])
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
        assert_eq!(resolve_tool(&m, &cfg, "zzz"), ResolveOutcome::NotFound);
    }

    #[test]
    fn auto_acronym_switch_and_english_only() {
        let mut cfg = Config::default();
        let m = manifest(vec![
            // 以下划线开头的全英文名：首字母缩写 r 不是名字前缀，能验证 alias 级解析。
            entry("_rsdocs", 10, vec![], true),
            entry("文档docs", 10, vec!["wd"], false),
        ]);
        assert_eq!(
            resolve_tool(&m, &cfg, "r"),
            ResolveOutcome::Resolved {
                name: "_rsdocs".into(),
                source: ResolveSource::Alias
            }
        );
        cfg.resolve.auto_acronym = false;
        assert_eq!(resolve_tool(&m, &cfg, "r"), ResolveOutcome::NotFound);
        // 非全英文只能全名（前缀、手动 alias 均不参与）。
        assert_eq!(
            resolve_tool(&m, &cfg, "文档docs"),
            ResolveOutcome::Resolved {
                name: "文档docs".into(),
                source: ResolveSource::Exact
            }
        );
        assert_eq!(resolve_tool(&m, &cfg, "文档"), ResolveOutcome::NotFound);
        assert_eq!(resolve_tool(&m, &cfg, "wd"), ResolveOutcome::NotFound);
    }

    #[test]
    fn simplify_false_is_full_name_only() {
        let cfg = Config::default();
        let mut risky = entry("rmrf", 10, vec!["rm"], false);
        risky.simplify = false;
        let m = manifest(vec![risky]);
        assert_eq!(
            resolve_tool(&m, &cfg, "rmrf"),
            ResolveOutcome::Resolved {
                name: "rmrf".into(),
                source: ResolveSource::Exact
            }
        );
        assert_eq!(resolve_tool(&m, &cfg, "rm"), ResolveOutcome::NotFound);
        assert_eq!(resolve_tool(&m, &cfg, "rf"), ResolveOutcome::NotFound);
    }

    #[test]
    fn alias_conflict_priority_and_single_auto_not_selected_on_conflict() {
        let cfg = Config::default();
        let m = manifest(vec![
            entry("a_tool", 10, vec!["rd"], false),
            entry("b_tool", 30, vec!["rd"], false),
            entry("tree", 10, vec![], true),
            entry("todo", 20, vec![], true),
        ]);
        let res = resolve_aliases(m.tools.values(), &cfg);
        assert_eq!(res.by_alias.get("rd").map(String::as_str), Some("b_tool"));
        assert_eq!(res.by_alias.get("t"), None, "单字母自动缩写冲突不自动选");
        assert!(res
            .warnings
            .iter()
            .any(|w| w.contains("\"rd\"") && w.contains("b_tool")));
        assert!(res.warnings.iter().any(|w| w.contains("\"t\"")));
        assert_eq!(res.aliases_for.get("b_tool"), Some(&vec!["rd".to_string()]));
        assert_eq!(res.aliases_for.get("a_tool"), None);
    }

    #[test]
    fn single_auto_conflict_with_explicit_keeps_explicit() {
        let cfg = Config::default();
        let m = manifest(vec![
            // 手写显式单字母别名视为显式，胜过动态推导出的单字母自动缩写。
            entry("_tree", 10, vec!["t"], false),
            entry("todo", 10, vec![], true),
        ]);
        let res = resolve_aliases(m.tools.values(), &cfg);
        assert_eq!(res.by_alias.get("t").map(String::as_str), Some("_tree"));
        assert_eq!(res.aliases_for.get("_tree"), Some(&vec!["t".to_string()]));
        assert_eq!(res.aliases_for.get("todo"), None);
        assert!(res
            .warnings
            .iter()
            .any(|w| w.contains("\"t\"") && w.contains("_tree") && w.contains("todo")));
    }

    #[test]
    fn explicit_single_letter_aliases_follow_priority_like_generated_toml() {
        let cfg = Config::default();
        let m = manifest(vec![
            // 自动生成的 my.toml 会把单字母结果写入 aliases，冲突时按显式别名 + priority。
            entry("tree", 10, vec!["t"], false),
            entry("todo", 30, vec!["t"], false),
        ]);
        let res = resolve_aliases(m.tools.values(), &cfg);
        assert_eq!(res.by_alias.get("t").map(String::as_str), Some("todo"));
        assert_eq!(res.aliases_for.get("todo"), Some(&vec!["t".to_string()]));
        assert_eq!(res.aliases_for.get("tree"), None);
        assert!(res
            .warnings
            .iter()
            .any(|w| w.contains("\"t\"") && w.contains("todo")));
    }

    #[test]
    fn multi_letter_auto_conflicts_use_priority() {
        let cfg = Config::default();
        let m = manifest(vec![
            entry("rs_docs", 10, vec![], true),
            entry("rust_docs", 30, vec![], true),
        ]);
        let res = resolve_aliases(m.tools.values(), &cfg);
        assert_eq!(
            res.by_alias.get("rd").map(String::as_str),
            Some("rust_docs")
        );
        assert_eq!(res.aliases_for.get("rs_docs"), None);
        assert!(res.warnings.iter().any(|w| w.contains("\"rd\"")));
    }

    #[test]
    fn alias_cannot_take_full_tool_name_and_reserved_not_prefixed() {
        let cfg = Config::default();
        let mut listed = entry("list", 10, vec![], false);
        listed.reserved = true;
        let m = manifest(vec![
            entry("rd", 10, vec![], false),
            entry("rs_docs", 10, vec!["rd"], false),
            listed,
        ]);
        let res = resolve_aliases(m.tools.values(), &cfg);
        assert_eq!(res.by_alias.get("rd"), None, "别名不得占用工具全名");
        assert_eq!(res.aliases_for.get("rs_docs"), None);
        assert_eq!(
            resolve_tool(&m, &cfg, "li"),
            ResolveOutcome::NotFound,
            "保留字工具不参与前缀匹配"
        );
        assert_eq!(
            resolve_tool(&m, &cfg, "rs"),
            ResolveOutcome::Resolved {
                name: "rs_docs".into(),
                source: ResolveSource::Prefix
            }
        );
        assert_eq!(
            resolve_tool(&m, &cfg, "rd"),
            ResolveOutcome::Resolved {
                name: "rd".into(),
                source: ResolveSource::Exact
            }
        );
    }
}
