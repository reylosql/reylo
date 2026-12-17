//! `reylo agent` — browse bundled docs and agent skills offline.
//!
//! Both subcommands print to standard output and make no network calls:
//! - `reylo agent docs [--page <path> | --list | --toc]` serves the pre-rendered Markdown docs
//!   for this version of `reylo`, matching `reylo.dev/docs/*.md`.
//! - `reylo agent skill [<name> | --list | --toc]` serves the bundled `reylo` and `reylo-migrate`
//!   agent skills and their reference files.

use flate2::read::ZlibDecoder;
use std::fmt::Write as _;
use std::io::Read as _;
use std::sync::OnceLock;

mod baked {
    include!(concat!(env!("OUT_DIR"), "/agent_docs.rs"));
}

const INDEX_SLUG: &str = "/docs";

pub const USAGE: &str = "Usage: reylo agent <command>

Commands:
  docs     Browse the bundled docs offline
           --page <path>  Print one page's full markdown (e.g. /docs/postgres)
           --list, --toc  Print only the table of contents
  skill    Print bundled agent skills and references offline
           <name>         Print one skill or reference (e.g. reylo)
           --list, --toc  Print only the available skills and references";

pub const DOCS_USAGE: &str = "Usage: reylo agent docs [--page <path> | --list | --toc]

Browse the bundled docs offline for this version of reylo.

Flags:
  --page <path>  Print one page's full markdown (e.g. /docs/postgres)
  --list, --toc  Print only the table of contents
  -h, --help     Print this help";

pub const SKILL_USAGE: &str = "Usage: reylo agent skill [<name> | --list | --toc]

Print bundled agent skills and references offline (e.g. reylo, reylo-migrate,
or reylo/references/running.md).

Flags:
  --list, --toc  Print only the available skills and references
  -h, --help     Print this help";

fn blob() -> &'static str {
    static DECODED: OnceLock<String> = OnceLock::new();
    DECODED.get_or_init(|| {
        let mut out = Vec::with_capacity(baked::BLOB_LEN);
        let mut decoder = ZlibDecoder::new(baked::BLOB_ZLIB);
        decoder.read_to_end(&mut out).expect("decompress bundled agent docs");
        String::from_utf8(out).expect("bundled agent docs are valid UTF-8")
    })
}

fn slice(offset: usize, len: usize) -> &'static str {
    &blob()[offset..offset + len]
}

pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None | Some("-h" | "--help" | "help") => {
            println!("{USAGE}");
            0
        }
        Some("docs") => run_docs(&args[1..]),
        Some("skill") => run_skill(&args[1..]),
        Some(other) => {
            eprintln!("reylo agent: unknown command {other} (reylo agent --help)");
            2
        }
    }
}

fn run_docs(args: &[String]) -> i32 {
    let mut page: Option<&str> = None;
    let mut list_only = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let slug = match arg.as_str() {
            "-h" | "--help" => {
                println!("{DOCS_USAGE}");
                return 0;
            }
            "--list" | "--toc" => {
                list_only = true;
                continue;
            }
            "--page" => match iter.next().map(String::as_str) {
                Some(v) if !v.is_empty() && !v.starts_with('-') => v,
                _ => {
                    eprintln!("reylo agent docs: --page takes a path, e.g. --page /docs/postgres (reylo agent docs --help)");
                    return 2;
                }
            },
            other => match other.strip_prefix("--page=") {
                Some(v) if !v.is_empty() && !v.starts_with('-') => v,
                Some(_) => {
                    eprintln!("reylo agent docs: --page takes a path, e.g. --page /docs/postgres (reylo agent docs --help)");
                    return 2;
                }
                None => {
                    eprintln!("reylo agent docs: unexpected argument {other} (reylo agent docs --help)");
                    return 2;
                }
            },
        };
        if page.is_some() {
            eprintln!("reylo agent docs: pass --page at most once (reylo agent docs --help)");
            return 2;
        }
        page = Some(slug);
    }

    if list_only && page.is_some() {
        eprintln!("reylo agent docs: pass either --page or --list, not both (reylo agent docs --help)");
        return 2;
    }

    if let Some(slug) = page {
        return match resolve_page(slug) {
            Some(found) => {
                print!("{}", slice(found.offset, found.len));
                0
            }
            None => {
                eprint!("reylo agent docs: unknown page {slug}\n\n{}", format_toc("Available pages:"));
                1
            }
        };
    }

    if list_only {
        print!("{}", format_toc("Table of contents:"));
        return 0;
    }

    println!("{DOCS_USAGE}\n");
    print!("{}", format_toc("Table of contents:"));
    0
}

fn run_skill(args: &[String]) -> i32 {
    let mut target: Option<&str> = None;
    let mut list_only = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{SKILL_USAGE}");
                return 0;
            }
            "--list" | "--toc" => list_only = true,
            other if other.starts_with('-') => {
                eprintln!("reylo agent skill: unknown option {other} (reylo agent skill --help)");
                return 2;
            }
            other => {
                if target.is_some() {
                    eprintln!("reylo agent skill: pass one skill or reference name (reylo agent skill --help)");
                    return 2;
                }
                target = Some(other);
            }
        }
    }

    if list_only && target.is_some() {
        eprintln!("reylo agent skill: pass either a name or --list, not both (reylo agent skill --help)");
        return 2;
    }

    if let Some(name) = target {
        return match resolve_skill(name) {
            Ok((offset, len)) => {
                print!("{}", slice(offset, len));
                0
            }
            Err(SkillError::NotFound) => {
                eprint!("reylo agent skill: unknown skill {name}\n\n{}", format_skills("Available skills:"));
                1
            }
            Err(SkillError::Ambiguous(matches)) => {
                eprint!(
                    "reylo agent skill: {name} matches multiple references ({}): name it with its skill prefix\n\n{}",
                    matches.join(", "),
                    format_skills("Available skills:")
                );
                1
            }
        };
    }

    if list_only {
        print!("{}", format_skills("Skills:"));
        return 0;
    }

    println!("{SKILL_USAGE}\n");
    print!("{}", format_skills("Skills:"));
    0
}

/// Strip a `reylo.dev` origin when followed by `/`, `?`, `#`, or end of string.
/// Returns `(had_origin, rest)`.
fn strip_site_origin(s: &str) -> (bool, &str) {
    for prefix in ["https://reylo.dev", "http://reylo.dev", "https://www.reylo.dev", "http://www.reylo.dev"] {
        if let Some(rest) = s.get(..prefix.len()).filter(|p| p.eq_ignore_ascii_case(prefix)).map(|_| &s[prefix.len()..]) {
            if rest.is_empty() || rest.starts_with(['/', '?', '#']) {
                return (true, rest);
            }
        }
    }
    (false, s)
}

/// Resolve a `--page` argument to a bundled page, accepting `/docs/...` paths, bare slugs,
/// `.md`/`.mdx` paths, full `https://reylo.dev/...` URLs (with `#fragments` stripped), and
/// content-file stems like `reylo-cli` or `migrate-usage`.
fn resolve_page(arg: &str) -> Option<&'static baked::Page> {
    let (had_origin, without_origin) = strip_site_origin(arg);
    let path_only = without_origin.split(['#', '?']).next().unwrap();
    if path_only.is_empty() {
        return if had_origin {
            baked::PAGES.iter().find(|p| p.slug == INDEX_SLUG)
        } else {
            None
        };
    }
    if path_only == "/" {
        return baked::PAGES.iter().find(|p| p.slug == INDEX_SLUG);
    }

    let without_ext = path_only.strip_suffix(".mdx").or_else(|| path_only.strip_suffix(".md")).unwrap_or(path_only);
    let trimmed = without_ext.trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }

    if matches!(trimmed, "docs" | "index" | "docs/index") {
        return baked::PAGES.iter().find(|p| p.slug == INDEX_SLUG);
    }

    let rel = trimmed.strip_prefix("docs/").unwrap_or(trimmed);
    let mut candidates = vec![format!("/docs/{rel}")];
    if let Some(rest) = rel.strip_prefix("reylo-") {
        candidates.push(format!("/docs/reylo/{rest}"));
    }
    if let Some(rest) = rel.strip_prefix("migrate-") {
        candidates.push(format!("/docs/migrate/{rest}"));
    }

    baked::PAGES.iter().find(|p| candidates.iter().any(|c| c == p.slug))
}

enum SkillError {
    NotFound,
    Ambiguous(Vec<String>),
}

/// Resolve a skill or reference name (`reylo`, `reylo-migrate`, `reylo/SKILL.md`,
/// `reylo/references/running.md`, or unambiguous `references/running.md`).
fn resolve_skill(arg: &str) -> Result<(usize, usize), SkillError> {
    let path_only = arg.split(['#', '?']).next().unwrap();
    let trimmed = path_only.trim_matches('/');
    let trimmed = trimmed.strip_prefix("skills/").unwrap_or(trimmed);
    if trimmed.is_empty() {
        return Err(SkillError::NotFound);
    }

    for skill in baked::SKILLS {
        if trimmed == skill.name {
            return Ok((skill.offset, skill.len));
        }
        if let Some(rest) = trimmed.strip_prefix(skill.name).and_then(|r| r.strip_prefix('/')) {
            if rest.eq_ignore_ascii_case("SKILL.md") {
                return Ok((skill.offset, skill.len));
            }
            if let Some(r) = skill.references.iter().find(|r| r.path == rest || r.path.strip_suffix(".md") == Some(rest)) {
                return Ok((r.offset, r.len));
            }
        }
    }

    let mut matches: Vec<(&'static baked::Skill, &'static baked::SkillRef)> = Vec::new();
    for skill in baked::SKILLS {
        for r in skill.references {
            if r.path == trimmed || r.path.strip_suffix(".md") == Some(trimmed) {
                matches.push((skill, r));
            }
        }
    }
    match matches.as_slice() {
        [(_, r)] => Ok((r.offset, r.len)),
        [] => Err(SkillError::NotFound),
        many => Err(SkillError::Ambiguous(many.iter().map(|(s, r)| format!("{}/{}", s.name, r.path)).collect())),
    }
}

fn format_toc(heading: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{heading}");
    let mut current_group: Option<&str> = None;
    for page in baked::PAGES {
        if current_group != Some(page.group) {
            let _ = writeln!(out, "  {}:", page.group);
            current_group = Some(page.group);
        }
        let _ = writeln!(out, "    {} — {}", page.slug, page.title);
    }
    out
}

fn format_skills(heading: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{heading}");
    for skill in baked::SKILLS {
        let _ = writeln!(out, "  {}", skill.name);
        for r in skill.references {
            let _ = writeln!(out, "    {}/{}", skill.name, r.path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn every_bundled_page_and_skill_decompresses_cleanly() {
        assert!(!baked::PAGES.is_empty());
        assert!(!baked::SKILLS.is_empty());
        for page in baked::PAGES {
            let body = slice(page.offset, page.len);
            assert!(!body.trim().is_empty(), "{} is empty", page.slug);
            assert!(!body.contains("{{version}}"), "{}: unsubstituted {{{{version}}}}", page.slug);
            assert!(!body.contains("<Rust>"), "{}: leaked <Rust> tag", page.slug);
            assert!(!body.contains("<NoRust>"), "{}: leaked <NoRust> tag", page.slug);
            assert!(!body.contains("<InferenceCard>"), "{}: unexpanded <InferenceCard>", page.slug);
        }
        for skill in baked::SKILLS {
            let body = slice(skill.offset, skill.len);
            assert!(body.starts_with("---\n"), "{}: skill must start with frontmatter", skill.name);
            for r in skill.references {
                let ref_body = slice(r.offset, r.len);
                assert!(!ref_body.trim().is_empty(), "{}/{} is empty", skill.name, r.path);
            }
        }
    }

    #[test]
    fn baked_docs_match_manifest_on_disk() {
        let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into())).join("docs");
        let manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
        let mut expected_pages = Vec::new();
        for group in manifest["groups"].as_array().unwrap() {
            let label = group["label"].as_str().unwrap();
            for page in group["pages"].as_array().unwrap() {
                let slug = page["slug"].as_str().unwrap();
                let title = page["title"].as_str().unwrap();
                let body = std::fs::read_to_string(dir.join(page["file"].as_str().unwrap())).unwrap().replace("\r\n", "\n");
                expected_pages.push((label.to_string(), slug.to_string(), title.to_string(), body));
            }
        }
        assert_eq!(baked::PAGES.len(), expected_pages.len());
        for (baked_page, (group, slug, title, body)) in baked::PAGES.iter().zip(&expected_pages) {
            assert_eq!(baked_page.group, group);
            assert_eq!(baked_page.slug, slug);
            assert_eq!(baked_page.title, title);
            assert_eq!(slice(baked_page.offset, baked_page.len), body);
        }

        let manifest_skills = manifest["skills"].as_array().unwrap();
        assert_eq!(baked::SKILLS.len(), manifest_skills.len());
        for (baked_skill, expected_skill) in baked::SKILLS.iter().zip(manifest_skills) {
            assert_eq!(baked_skill.name, expected_skill["name"].as_str().unwrap());
            let body = std::fs::read_to_string(dir.join(expected_skill["file"].as_str().unwrap())).unwrap().replace("\r\n", "\n");
            assert_eq!(slice(baked_skill.offset, baked_skill.len), body);
            let expected_refs = expected_skill["references"].as_array().unwrap();
            assert_eq!(baked_skill.references.len(), expected_refs.len());
            for (baked_ref, expected_ref) in baked_skill.references.iter().zip(expected_refs) {
                assert_eq!(baked_ref.path, expected_ref["path"].as_str().unwrap());
                let ref_body = std::fs::read_to_string(dir.join(expected_ref["file"].as_str().unwrap())).unwrap().replace("\r\n", "\n");
                assert_eq!(slice(baked_ref.offset, baked_ref.len), ref_body);
            }
        }
    }

    #[test]
    fn page_slug_resolution_accepts_links_and_rejects_foreign_hosts() {
        for root in ["/docs", "docs", "/", "index", "docs/index", "/docs.md", "https://reylo.dev/docs", "https://reylo.dev/docs.md", "https://reylo.dev", "https://reylo.dev/"] {
            assert_eq!(resolve_page(root).map(|p| p.slug), Some("/docs"), "root alias {root:?}");
        }
        for pg in ["/docs/postgres", "postgres", "/postgres", "/docs/postgres.md", "/docs/postgres#arrays", "https://reylo.dev/docs/postgres#dates-and-times", "https://www.reylo.dev/docs/postgres.md"] {
            assert_eq!(resolve_page(pg).map(|p| p.slug), Some("/docs/postgres"), "postgres alias {pg:?}");
        }
        for cli in ["/docs/reylo/cli", "reylo/cli", "reylo-cli", "/docs/reylo-cli", "https://reylo.dev/docs/reylo/cli#reylo-agent"] {
            assert_eq!(resolve_page(cli).map(|p| p.slug), Some("/docs/reylo/cli"), "cli alias {cli:?}");
        }
        for mig in ["/docs/migrate/usage", "migrate/usage", "migrate-usage", "https://reylo.dev/docs/migrate/usage#api"] {
            assert_eq!(resolve_page(mig).map(|p| p.slug), Some("/docs/migrate/usage"), "migrate alias {mig:?}");
        }
        for missing in ["", "#bogus", "?foo=1", ".md", ".mdx", "///", "/missing", "docs/docs/postgres", "https://example.com/docs/postgres", "https://reylo.dev.evil.com/docs/postgres"] {
            assert!(resolve_page(missing).is_none(), "should reject {missing:?}");
        }
    }

    #[test]
    fn skill_resolution_accepts_skills_and_references() {
        let reylo = resolve_skill("reylo").ok().unwrap();
        for alias in ["reylo/SKILL.md", "skills/reylo", "skills/reylo/SKILL.md", "/reylo/"] {
            assert_eq!(resolve_skill(alias).ok(), Some(reylo), "skill alias {alias:?}");
        }
        let running = resolve_skill("reylo/references/running.md").ok().unwrap();
        for alias in ["reylo/references/running", "references/running.md", "references/running", "skills/reylo/references/running.md"] {
            assert_eq!(resolve_skill(alias).ok(), Some(running), "ref alias {alias:?}");
        }
        assert!(resolve_skill("reylo-migrate").is_ok());
        assert!(resolve_skill("missing").is_err());
        assert!(resolve_skill("").is_err());
    }
}
