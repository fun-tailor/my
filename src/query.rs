use crate::categories::Categories;
use crate::config::Config;
use crate::manifest::{Manifest, ToolEntry};
use crate::resolve::resolve_aliases;
use std::collections::BTreeMap;
use std::io::Write;

#[derive(Debug, Default, Clone)]
pub struct Query {
    pub terms: Vec<String>,
    pub excludes: Vec<String>,
    /// `#xxx` 条件：既按分类（含祖先）过滤，也按 name/keywords/category/description 文本匹配。
    pub categories: Vec<String>,
}

pub fn parse_query(tokens: &[String]) -> Query {
    let mut q = Query::default();
    for raw in tokens {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(rest) = t.strip_prefix('#') {
            if !rest.is_empty() {
                q.categories.push(rest.to_lowercase());
            }
        } else if let Some(rest) = t.strip_prefix('-') {
            if !rest.is_empty() {
                q.excludes.push(rest.to_lowercase());
            }
        } else {
            q.terms.push(t.to_lowercase());
        }
    }
    q
}

fn category_matches(entry: &ToolEntry, cat: &str) -> bool {
    let Some(entry_cat) = entry.category.as_deref() else {
        return false;
    };
    let e = entry_cat.to_lowercase();
    let c = cat.to_lowercase();
    e == c || e.starts_with(&format!("{c}."))
}

fn searchable_texts(entry: &ToolEntry, cats: &Categories) -> Vec<String> {
    let mut out = Vec::new();
    out.push(entry.name.to_lowercase());
    out.push(entry.description.to_lowercase());
    for k in &entry.keywords {
        out.push(k.to_lowercase());
    }
    if let Some(c) = &entry.category {
        out.push(c.to_lowercase());
        for t in cats.search_tokens(c) {
            out.push(t.to_lowercase());
        }
    }
    out
}

pub fn entry_matches(entry: &ToolEntry, cats: &Categories, q: &Query) -> bool {
    let texts = searchable_texts(entry, cats);
    // `#xxx` 约束：命中分类（含祖先过滤）或搜索结果文本（keywords/name/category/description）。
    for c in &q.categories {
        if !category_matches(entry, c) && !texts.iter().any(|t| t.contains(c)) {
            return false;
        }
    }
    for term in &q.terms {
        if !texts.iter().any(|t| t.contains(term)) {
            return false;
        }
    }
    for ex in &q.excludes {
        if texts.iter().any(|t| t.contains(ex)) {
            return false;
        }
    }
    true
}

fn target_display(entry: &ToolEntry) -> String {
    entry.target_path().unwrap_or("-").to_string()
}

fn display_name(entry: &ToolEntry, aliases: Option<&BTreeMap<String, Vec<String>>>) -> String {
    if let Some(map) = aliases {
        if let Some(list) = map.get(&entry.name.to_lowercase()) {
            if !list.is_empty() {
                return format!("{} ({})", entry.name, list.join(", "));
            }
        }
    }
    entry.name.clone()
}

fn print_entries_impl<'a, I>(
    entries: I,
    aliases: Option<&BTreeMap<String, Vec<String>>>,
    verbose: bool,
    out: &mut dyn Write,
) -> std::io::Result<()>
where
    I: IntoIterator<Item = &'a ToolEntry>,
{
    let entries: Vec<&ToolEntry> = entries.into_iter().collect();
    if entries.is_empty() {
        return Ok(());
    }
    let shown: Vec<(String, &ToolEntry)> = entries
        .iter()
        .map(|e| (display_name(e, aliases), *e))
        .collect();
    let name_w = shown
        .iter()
        .map(|(n, _)| n.chars().count())
        .max()
        .unwrap_or(4)
        .max(4);
    let cat_w = shown
        .iter()
        .map(|(_, e)| e.category.as_deref().unwrap_or("-").chars().count())
        .max()
        .unwrap_or(8)
        .max(8);

    writeln!(
        out,
        "{:<name_w$}  {:<cat_w$}  DESCRIPTION",
        "NAME", "CATEGORY"
    )?;
    for (name, e) in &shown {
        let cat = e.category.as_deref().unwrap_or("-");
        writeln!(out, "{:<name_w$}  {:<cat_w$}  {}", name, cat, e.description)?;
        if verbose {
            writeln!(
                out,
                "{:<name_w$}  kind={} mode={} priority={} detach={} reserved={} shadow={} target={}",
                "",
                e.kind_str(),
                e.shim_mode,
                e.priority,
                e.detach,
                e.reserved,
                e.shadow,
                target_display(e)
            )?;
        }
    }
    Ok(())
}

pub fn print_entries<'a, I>(entries: I, verbose: bool, out: &mut dyn Write) -> std::io::Result<()>
where
    I: IntoIterator<Item = &'a ToolEntry>,
{
    print_entries_impl(entries, None, verbose, out)
}

pub fn print_list(
    manifest: &Manifest,
    category: Option<&str>,
    verbose: bool,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    print_list_with_cfg(manifest, &Config::default(), category, verbose, out)
}

pub fn print_list_with_cfg(
    manifest: &Manifest,
    cfg: &Config,
    category: Option<&str>,
    verbose: bool,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let alias_res = resolve_aliases(manifest.tools.values(), cfg);
    let entries: Vec<&ToolEntry> = manifest
        .tools
        .values()
        .filter(|e| match category {
            Some(c) => category_matches(e, c),
            None => true,
        })
        .collect();
    if entries.is_empty() {
        writeln!(out, "（没有工具）")?;
        return Ok(());
    }
    print_entries_impl(entries, Some(&alias_res.aliases_for), verbose, out)
}

pub fn print_search(
    manifest: &Manifest,
    cats: &Categories,
    tokens: &[String],
    verbose: bool,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let q = parse_query(tokens);
    let entries: Vec<&ToolEntry> = manifest
        .tools
        .values()
        .filter(|e| entry_matches(e, cats, &q))
        .collect();
    if entries.is_empty() {
        writeln!(out, "没有匹配的工具。试试 `my list` 查看全部。")?;
        return Ok(());
    }
    print_entries(entries, verbose, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(name: &str, cat: Option<&str>, kw: &[&str], desc: &str) -> ToolEntry {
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
            category: cat.map(|s| s.into()),
            keywords: kw.iter().map(|s| s.to_string()).collect(),
            aliases: vec![],
            aliases_auto: false,
            description: desc.into(),
            detach: false,
            reserved: false,
            priority: 10,
            simplify: true,
            shadow: false,
            shadowed_by: None,
        }
    }

    #[test]
    fn search_terms_excludes_and_categories() {
        let cats = Categories::default();
        let tree = make("tree", Some("misc"), &["dir", "目录"], "增强版 tree");
        let audio = make("mp3tag", Some("media.audio"), &["mp3", "music"], "音乐标签");
        let rust = make("rsdocs", Some("lang.rust"), &["doc"], "Rust 文档搜索");

        let q = parse_query(&["rust".into()]);
        assert!(entry_matches(&rust, &cats, &q));
        assert!(!entry_matches(&tree, &cats, &q));

        let q = parse_query(&["#lang".into()]);
        assert!(entry_matches(&rust, &cats, &q));
        assert!(!entry_matches(&audio, &cats, &q));

        let q = parse_query(&["#media.audio".into()]);
        assert!(entry_matches(&audio, &cats, &q));

        let q = parse_query(&["mp3".into(), "-audio".into()]);
        assert!(!entry_matches(&audio, &cats, &q));

        let q = parse_query(&["目录".into(), "tree".into()]);
        assert!(entry_matches(&tree, &cats, &q));

        let q = parse_query(&["#media".into()]);
        assert!(entry_matches(&audio, &cats, &q));
        assert!(!entry_matches(&rust, &cats, &q));
    }

    #[test]
    fn hash_query_matches_keywords_and_description_too() {
        let cats = Categories::default();
        let tree = make("tree", Some("misc"), &["dir", "目录"], "增强版 tree");
        let audio = make("mp3tag", Some("media.audio"), &["mp3", "music"], "音乐标签");
        let q = parse_query(&["#music".into()]);
        assert!(entry_matches(&audio, &cats, &q));
        assert!(!entry_matches(&tree, &cats, &q));
        let q = parse_query(&["#目录".into()]);
        assert!(entry_matches(&tree, &cats, &q));
        assert!(!entry_matches(&audio, &cats, &q));
        let q = parse_query(&["#tag".into()]);
        assert!(entry_matches(&audio, &cats, &q), "name 子串也可被 # 命中");
        // 仍兼容分类前缀：media 命中 media.audio 下的工具。
        let q = parse_query(&["#media".into()]);
        assert!(entry_matches(&audio, &cats, &q));
    }

    #[test]
    fn search_only_uses_documented_fields() {
        let cats = Categories::default();
        let tree = make("tree", Some("misc"), &["dir", "目录"], "增强版 tree");
        let q = parse_query(&["projects".into()]);
        assert!(
            !entry_matches(&tree, &cats, &q),
            "project 路径不属于 SPEC §6.1 的搜索字段"
        );
    }

    #[test]
    fn list_category_includes_children() {
        let mut m = Manifest::empty();
        m.tools
            .insert("a".into(), make("a", Some("lang.rust"), &[], ""));
        m.tools.insert("b".into(), make("b", Some("doc"), &[], ""));
        let mut buf = Vec::new();
        print_list(&m, Some("lang"), false, &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("a"));
        assert!(!s.contains("b"));
    }

    #[test]
    fn list_shows_effective_aliases() {
        let mut m = Manifest::empty();
        let mut e = make("rs_docs", Some("doc"), &[], "Rust docs");
        e.aliases = vec!["rd".into(), "doc".into()];
        e.aliases_auto = false;
        m.tools.insert("rs_docs".into(), e);
        let mut buf = Vec::new();
        print_list(&m, None, false, &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("rs_docs (rd, doc)"), "{s}");
    }
}
