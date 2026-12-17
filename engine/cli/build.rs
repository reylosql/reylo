//! Compresses and embeds the pre-rendered docs and agent skills snapshot (`docs/manifest.json` and
//! the Markdown files beside it, written by `nub run export-cli-docs` in `site/`) into `OUT_DIR`
//! so `reylo agent docs` and `reylo agent skill` work offline with no network call and `reylo-cli`
//! builds standalone from its crates.io tarball.

use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::Deserialize;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

#[derive(Deserialize)]
struct Manifest {
    version: String,
    groups: Vec<Group>,
    skills: Vec<Skill>,
}

#[derive(Deserialize)]
struct Group {
    label: String,
    pages: Vec<Page>,
}

#[derive(Deserialize)]
struct Page {
    slug: String,
    title: String,
    file: String,
}

#[derive(Deserialize)]
struct Skill {
    name: String,
    file: String,
    references: Vec<SkillRef>,
}

#[derive(Deserialize)]
struct SkillRef {
    path: String,
    file: String,
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
}

fn safe_rel_path(rel: &str, context: &str) -> PathBuf {
    assert!(!rel.is_empty() && !rel.contains('\\') && !rel.contains('\0'), "{context}: invalid relative path {rel:?}");
    let p = Path::new(rel);
    for c in p.components() {
        assert!(matches!(c, Component::Normal(_)), "{context}: non-normal component in {rel:?}");
    }
    p.to_path_buf()
}

fn read_doc(docs_dir: &Path, rel: &str, context: &str, blob: &mut Vec<u8>) -> (usize, usize) {
    let sub = safe_rel_path(rel, context);
    println!("cargo:rerun-if-changed=docs/{rel}");
    let full = docs_dir.join(&sub);
    let raw = fs::read_to_string(&full).unwrap_or_else(|e| panic!("{context}: failed to read {}: {e}", full.display()));
    let body = raw.replace("\r\n", "\n");
    assert!(!body.trim().is_empty(), "{context}: {} is empty", full.display());
    let offset = blob.len();
    blob.extend_from_slice(body.as_bytes());
    (offset, body.len())
}

fn main() {
    let manifest_dir = manifest_dir();
    let docs_dir = manifest_dir.join("docs");
    let manifest_path = docs_dir.join("manifest.json");
    println!("cargo:rerun-if-changed=docs/manifest.json");

    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", manifest_path.display()));
    let manifest: Manifest = serde_json::from_str(&manifest_text)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", manifest_path.display()));

    let pkg_version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        manifest.version, pkg_version,
        "docs/manifest.json is at {}, expected {} (run `nub run export-cli-docs` in site/)",
        manifest.version, pkg_version
    );
    assert!(!manifest.groups.is_empty(), "docs/manifest.json: no doc groups");
    assert!(!manifest.skills.is_empty(), "docs/manifest.json: no skills");

    let mut blob = Vec::new();
    let mut seen_slugs = HashSet::new();
    let mut pages_rs = String::new();

    for group in &manifest.groups {
        assert!(!group.label.trim().is_empty(), "docs/manifest.json: empty group label");
        assert!(!group.pages.is_empty(), "docs/manifest.json: group {:?} has no pages", group.label);
        for page in &group.pages {
            assert!(page.slug.starts_with("/docs"), "docs/manifest.json: page slug {:?} must start with /docs", page.slug);
            assert!(!page.title.trim().is_empty(), "docs/manifest.json: page {:?} has empty title", page.slug);
            assert!(seen_slugs.insert(page.slug.as_str()), "docs/manifest.json: duplicate page slug {:?}", page.slug);
            let (offset, len) = read_doc(&docs_dir, &page.file, &page.slug, &mut blob);
            let _ = writeln!(
                pages_rs,
                "    Page {{ group: {:?}, slug: {:?}, title: {:?}, offset: {offset}, len: {len} }},",
                group.label, page.slug, page.title
            );
        }
    }
    assert!(seen_slugs.contains("/docs"), "docs/manifest.json: missing root /docs page");

    let mut seen_skills = HashSet::new();
    let mut skills_rs = String::new();
    for skill in &manifest.skills {
        assert!(!skill.name.trim().is_empty(), "docs/manifest.json: empty skill name");
        assert!(seen_skills.insert(skill.name.as_str()), "docs/manifest.json: duplicate skill {:?}", skill.name);
        let (offset, len) = read_doc(&docs_dir, &skill.file, &skill.name, &mut blob);
        let mut seen_refs = HashSet::new();
        let mut refs_rs = String::new();
        for r in &skill.references {
            let _ = safe_rel_path(&r.path, &skill.name);
            assert!(seen_refs.insert(r.path.as_str()), "docs/manifest.json: duplicate reference {:?} in skill {:?}", r.path, skill.name);
            let (ref_offset, ref_len) = read_doc(&docs_dir, &r.file, &format!("{}/{}", skill.name, r.path), &mut blob);
            let _ = writeln!(
                refs_rs,
                "            SkillRef {{ path: {:?}, offset: {ref_offset}, len: {ref_len} }},",
                r.path
            );
        }
        let _ = writeln!(
            skills_rs,
            "    Skill {{\n        name: {:?},\n        offset: {offset},\n        len: {len},\n        references: &[\n{refs_rs}        ],\n    }},",
            skill.name
        );
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(&blob).expect("compress bundled docs");
    let compressed = encoder.finish().expect("finish bundled docs compression");

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("agent_docs.zlib"), &compressed).expect("write agent_docs.zlib");

    let generated = format!(
        "// @generated by engine/cli/build.rs from docs/manifest.json. Do not edit.\n\
         pub const BLOB_ZLIB: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/agent_docs.zlib\"));\n\
         pub const BLOB_LEN: usize = {};\n\n\
         pub struct Page {{\n\
             pub group: &'static str,\n\
             pub slug: &'static str,\n\
             pub title: &'static str,\n\
             pub offset: usize,\n\
             pub len: usize,\n\
         }}\n\n\
         pub struct SkillRef {{\n\
             pub path: &'static str,\n\
             pub offset: usize,\n\
             pub len: usize,\n\
         }}\n\n\
         pub struct Skill {{\n\
             pub name: &'static str,\n\
             pub offset: usize,\n\
             pub len: usize,\n\
             pub references: &'static [SkillRef],\n\
         }}\n\n\
         pub const PAGES: &[Page] = &[\n\
         {pages_rs}\
         ];\n\n\
         pub const SKILLS: &[Skill] = &[\n\
         {skills_rs}\
         ];\n",
        blob.len()
    );
    fs::write(out_dir.join("agent_docs.rs"), generated).expect("write agent_docs.rs");
}
