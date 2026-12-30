//! End-to-end tests for `reylo agent docs` and `reylo agent skill` on the compiled `reylo` binary.

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("reylo-agent-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&str]) -> Output {
    let dir = TempDir::new();
    Command::new(env!("CARGO_BIN_EXE_reylo"))
        .args(args)
        .current_dir(&dir.0)
        .env_remove("DATABASE_URL")
        .env_remove("REYLO_CONFIG")
        .output()
        .expect("run reylo")
}

fn stdout(args: &[&str]) -> String {
    let output = run(args);
    assert!(output.status.success(), "reylo {}: {output:?}", args.join(" "));
    assert!(output.stderr.is_empty(), "reylo {}: {output:?}", args.join(" "));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn agent_help_and_unknown_verb() {
    for args in [&["agent"][..], &["agent", "--help"], &["agent", "-h"], &["agent", "help"]] {
        let out = stdout(args);
        assert!(out.starts_with("Usage: reylo agent <command>"), "{out}");
        assert!(out.contains("docs") && out.contains("skill"), "{out}");
    }
    let bad = run(&["agent", "bogus"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert_eq!(stderr.lines().count(), 1, "usage error must be one line: {stderr}");
    assert!(stderr.contains("unknown command bogus"));
}

#[test]
fn agent_docs_default_is_help_and_grouped_toc_without_page_content() {
    let output = stdout(&["agent", "docs"]);
    assert!(output.starts_with("Usage: reylo agent docs"));
    for heading in ["Usage:", "Flags:", "Table of contents:"] {
        assert!(output.contains(heading), "missing {heading}: {output}");
    }
    let list = stdout(&["agent", "docs", "--list"]);
    assert_eq!(list, stdout(&["agent", "docs", "--toc"]));
    let (help, toc) = output.split_once("Table of contents:").unwrap();
    assert_eq!(format!("Table of contents:{toc}"), list);
    assert!(help.lines().count() <= 14, "help should remain concise:\n{help}");
    assert!(!output.contains("```"), "default output must not dump page bodies");
    for group in ["  Reylo:", "  Reylo Migrate:"] {
        assert!(list.contains(group), "missing group {group}:\n{list}");
    }
    assert!(list.contains("    /docs — Intro"));
    assert!(list.contains("    /docs/linting — Linting"));
    assert!(list.contains("    /docs/codegen — Generators"));
    assert!(list.contains("    /docs/postgres — Postgres"));
    assert!(list.contains("    /docs/migrate/cli — CLI"));
}

#[test]
fn agent_docs_page_prints_rendered_markdown_and_accepts_link_targets() {
    let intro = stdout(&["agent", "docs", "--page", "/docs"]);
    assert!(intro.starts_with("# Reylo\n"));
    for alias in ["/", "docs", "/docs.md", "https://reylo.dev/docs", "https://reylo.dev/docs.md#intro"] {
        assert_eq!(intro, stdout(&["agent", "docs", "--page", alias]), "alias {alias}");
    }
    assert_eq!(intro, stdout(&["agent", "docs", "--page=/docs"]));

    let ts = stdout(&["agent", "docs", "--page", "/docs/typescript"]);
    assert!(ts.contains("contentMappers"), "sections/01-setup.mdx must be expanded into /docs/typescript");
    assert!(ts.contains("^? "), "Twoslash ^? query types must be preserved in /docs/typescript");
    assert_eq!(ts, stdout(&["agent", "docs", "--page", "typescript"]));

    let postgres = stdout(&["agent", "docs", "--page", "/docs/postgres"]);
    assert!(postgres.contains("^? "), "Twoslash ^? query types must be preserved in /docs/postgres");

    assert!(intro.contains("Nullability & joins"), "Intro must carry expanded InferenceExplorer summary");

    let linting = stdout(&["agent", "docs", "--page", "/docs/linting"]);
    assert!(linting.contains("reylo lint") && linting.contains("Custom lint rules"));

    let codegen = stdout(&["agent", "docs", "--page", "/docs/codegen"]);
    assert!(codegen.contains("reylo generate:typescript"));

    let compare = stdout(&["agent", "docs", "--page", "/docs/compare"]);
    assert!(compare.contains("| Live database | yes |"), "CompareTable must be expanded to Markdown");

    let cli = stdout(&["agent", "docs", "--page", "https://reylo.dev/docs/reylo/cli#reylo-agent"]);
    assert!(cli.contains("## `reylo agent`"));
    assert_eq!(cli, stdout(&["agent", "docs", "--page", "reylo-cli"]));
}

#[test]
fn agent_docs_help_and_errors() {
    for flag in ["--help", "-h"] {
        let out = stdout(&["agent", "docs", flag]);
        assert!(out.contains("Usage: reylo agent docs"));
        assert!(!out.contains("Table of contents:"));
    }
    for (args, code) in [
        (vec!["agent", "docs", "--page"], 2),
        (vec!["agent", "docs", "--page", ""], 2),
        (vec!["agent", "docs", "--page="], 2),
        (vec!["agent", "docs", "--page", "--list"], 2),
        (vec!["agent", "docs", "--page=--list"], 2),
        (vec!["agent", "docs", "--bogus"], 2),
        (vec!["agent", "docs", "--list", "--page", "/docs"], 2),
        (vec!["agent", "docs", "--page", "/docs", "--page", "/docs/postgres"], 2),
        (vec!["agent", "docs", "--page", "/missing"], 1),
        (vec!["agent", "docs", "--page", "#bogus"], 1),
        (vec!["agent", "docs", "--page", ".md"], 1),
        (vec!["agent", "docs", "--page", "///"], 1),
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.is_empty(), "{args:?}: {out:?}");
        if code == 2 {
            assert_eq!(stderr.lines().count(), 1, "usage error for {args:?} must be one line: {stderr}");
        }
    }
}

#[test]
fn agent_skill_lists_and_prints_skills_and_references() {
    let default = stdout(&["agent", "skill"]);
    assert!(default.starts_with("Usage: reylo agent skill"));
    let list = stdout(&["agent", "skill", "--list"]);
    assert_eq!(list, stdout(&["agent", "skill", "--toc"]));
    let (_, skills_part) = default.split_once("Skills:").unwrap();
    assert_eq!(format!("Skills:{skills_part}"), list);
    assert!(list.contains("  reylo\n"));
    assert!(list.contains("    reylo/references/running.md\n"));
    assert!(list.contains("  reylo-migrate\n"));

    let reylo = stdout(&["agent", "skill", "reylo"]);
    assert!(reylo.contains("name: reylo") && reylo.contains("reylo agent docs"));
    assert_eq!(reylo, stdout(&["agent", "skill", "reylo/SKILL.md"]));

    let migrate = stdout(&["agent", "skill", "reylo-migrate"]);
    assert!(migrate.contains("name: reylo-migrate") && migrate.contains("reylo agent docs"));

    let running = stdout(&["agent", "skill", "reylo/references/running.md"]);
    assert_eq!(running, stdout(&["agent", "skill", "references/running.md"]));
    assert_eq!(running, stdout(&["agent", "skill", "references/running"]));

    for flag in ["--help", "-h"] {
        let out = stdout(&["agent", "skill", flag]);
        assert!(out.contains("Usage: reylo agent skill"));
        assert!(!out.contains("\nSkills:\n"));
    }

    for (args, code) in [
        (vec!["agent", "skill", "--bogus"], 2),
        (vec!["agent", "skill", "--list", "reylo"], 2),
        (vec!["agent", "skill", "reylo", "reylo-migrate"], 2),
        (vec!["agent", "skill", "missing"], 1),
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.is_empty(), "{args:?}: {out:?}");
        if code == 2 {
            assert_eq!(stderr.lines().count(), 1, "usage error for {args:?} must be one line: {stderr}");
        }
    }
}

#[test]
fn agent_runs_offline_without_version_matching_dispatch() {
    let dir = TempDir::new();
    // Simulate a project locking an older `reylo` version in both Cargo.lock and node_modules.
    // `reylo agent` must serve its bundled docs offline without attempting any download or erroring.
    std::fs::write(
        dir.0.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"reylo\"\nversion = \"0.11.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.0.join("node_modules/reylo")).unwrap();
    std::fs::write(dir.0.join("node_modules/reylo/package.json"), r#"{"name":"reylo","version":"0.11.0"}"#).unwrap();

    for args in [&["agent", "docs", "--list"][..], &["agent", "skill", "reylo"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_reylo"))
            .args(args)
            .current_dir(&dir.0)
            .env_remove("REYLO_VERSION_MATCHED")
            .env_remove("DATABASE_URL")
            .env_remove("REYLO_CONFIG")
            .output()
            .expect("run reylo agent offline");
        assert!(out.status.success(), "reylo {}: {out:?}", args.join(" "));
        assert!(out.stderr.is_empty(), "reylo {}: {out:?}", args.join(" "));
        assert!(!out.stdout.is_empty());
    }
}
