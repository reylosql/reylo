'use client';

import { useMemo, useState } from 'react';
import {
  DESLOP_CLI_COMMAND,
  DESLOP_CORE_GUIDES,
  DESLOP_INSTALL_TABS,
  DESLOP_PACK_GROUP_LABELS,
  DESLOP_PACK_GROUP_ORDER,
  DESLOP_PACKS,
  DESLOP_REPO_URL,
  DESLOP_USAGE_PROMPTS,
  type DeslopCategory,
  type HighlightedExample,
} from '@/lib/deslop-content';
import { BlogToc, BlogTocMobile, type BlogTocItem } from './blog-toc';
import {
  CopyIcon,
  copyText,
  DeslopFooter,
  ExternalArrow,
  HighlightedLines,
  RichText,
  RightArrow,
  ThemeToggle,
} from './deslop-shared';
import './deslop-page.css';

function RuleDiff({ example }: { example: HighlightedExample }) {
  return (
    <div className="ds-diff" data-lang={example.lang}>
      <div className="ds-diff-pane ds-diff-bad">
        <div className="ds-diff-head">
          <span className="ds-diff-badge ds-diff-badge-bad">Bad</span>
          <span className="ds-diff-caption">
            <RichText text={example.badLabel.replace(/^Bad\s*—\s*/, '')} />
          </span>
        </div>
        <HighlightedLines lines={example.bad} />
      </div>
      <div className="ds-diff-pane ds-diff-good">
        <div className="ds-diff-head">
          <span className="ds-diff-badge ds-diff-badge-good">Good</span>
          <span className="ds-diff-caption">
            <RichText text={example.goodLabel.replace(/^Good\s*(?:`[^`]+`\s*)?—\s*/, '')} />
          </span>
        </div>
        <HighlightedLines lines={example.good} />
      </div>
    </div>
  );
}

export type DeslopPageProps = {
  version: string;
  categories: DeslopCategory[];
  skillMarkdown: string;
  examples: Record<number, HighlightedExample>;
};

export function DeslopPage({ version, categories, skillMarkdown, examples }: DeslopPageProps) {
  const [copiedSkill, setCopiedSkill] = useState(false);
  const [copiedCli, setCopiedCli] = useState(false);
  const [activeInstallId, setActiveInstallId] = useState(DESLOP_INSTALL_TABS[0]!.id);
  const [copiedInstall, setCopiedInstall] = useState(false);
  const [copiedUsage, setCopiedUsage] = useState(false);

  const activeInstall = DESLOP_INSTALL_TABS.find((t) => t.id === activeInstallId) ?? DESLOP_INSTALL_TABS[0]!;

  const tocItems = useMemo<BlogTocItem[]>(
    () => [
      ...categories.map((cat) => ({
        title: cat.shortTitle,
        url: `#${cat.id}`,
        depth: 2,
      })),
      { title: 'Stack packs', url: '#stack-packs', depth: 2, appendix: true },
      { title: 'Install', url: '#install', depth: 2, appendix: true },
    ],
    [categories],
  );

  const handleCopySkill = () => {
    void copyText(skillMarkdown);
    setCopiedSkill(true);
    setTimeout(() => setCopiedSkill(false), 1800);
  };

  const handleCopyCli = () => {
    void copyText(DESLOP_CLI_COMMAND);
    setCopiedCli(true);
    setTimeout(() => setCopiedCli(false), 1800);
  };

  const handleCopyInstall = () => {
    void copyText(activeInstall.command);
    setCopiedInstall(true);
    setTimeout(() => setCopiedInstall(false), 1800);
  };

  const handleCopyUsage = () => {
    void copyText(DESLOP_USAGE_PROMPTS);
    setCopiedUsage(true);
    setTimeout(() => setCopiedUsage(false), 1800);
  };

  return (
    <div className="ds-root">
      <header className="ds-bar">
        <div className="ds-bar-inner">
          <a className="ds-mark" href="/deslop">
            <span className="ds-mark-sigil" aria-hidden="true">§</span>
            <span>Database Deslop</span>
          </a>
          <div className="ds-bar-right">
            <a className="ds-bar-link" href={DESLOP_REPO_URL} rel="noreferrer noopener" target="_blank">
              GitHub
            </a>
            <a className="ds-bar-link ds-bar-link-mono" href="/deslop.md">
              <span className="ds-bar-mono-label">Raw .md</span>
            </a>
            <ThemeToggle />
          </div>
        </div>
      </header>

      <div className="ds-shell">
        <main className="ds-main">
          <article className="ds-article">
            <header className="ds-header">
              <h1>Database Deslop</h1>
              <p className="ds-subtitle">
                33 rules that keep coding agents from writing broken schemas, unsafe migrations, and ORM slop — across
                Postgres, MySQL, and SQLite. 100% pure Markdown, zero runtime code.
              </p>

              <div className="ds-actions">
                <button
                  type="button"
                  className="ds-btn-primary"
                  onClick={handleCopySkill}
                  data-copy-skill=""
                >
                  <CopyIcon done={copiedSkill} className="ds-btn-icon" />
                  <span className="ds-btn-swap">
                    <span data-shown={!copiedSkill || undefined}>Copy for your agent</span>
                    <span data-shown={copiedSkill || undefined} aria-live="polite">
                      Copied ✓
                    </span>
                  </span>
                </button>

                <button
                  type="button"
                  className="ds-cli-chip"
                  onClick={handleCopyCli}
                  aria-label="Copy CLI install command"
                  data-copy-cli=""
                >
                  <span className="ds-cli-prompt" aria-hidden="true">$</span>
                  <span className="ds-cli-text">{DESLOP_CLI_COMMAND}</span>
                  <CopyIcon done={copiedCli} className="ds-cli-icon" />
                </button>
              </div>

              <div className="ds-meta-links">
                <a className="ds-meta-link" href={DESLOP_REPO_URL} rel="noreferrer noopener" target="_blank">
                  <span>View on GitHub</span>
                  <ExternalArrow className="ds-ext-icon" />
                </a>
                <span className="ds-meta-sep" aria-hidden="true">·</span>
                <a className="ds-meta-link" href="/deslop.md">
                  Raw Markdown
                </a>
                <span className="ds-meta-sep" aria-hidden="true">·</span>
                <span className="ds-meta-note">v{version} · Postgres 14–18, MySQL 8+, SQLite</span>
              </div>

              <nav className="ds-jump" aria-label="Rule categories">
                {categories.map((cat) => (
                  <a key={cat.id} className="ds-jump-item" href={`#${cat.id}`}>
                    <span className="ds-jump-range">{cat.range}</span>
                    <span className="ds-jump-name">{cat.shortTitle}</span>
                  </a>
                ))}
              </nav>

              <p className="ds-mode-note">
                <strong>Audit mode</strong> checks <code>[audit]</code> rules, tags findings{' '}
                <code>(confirmed)</code> or <code>(lead)</code> with the smallest native in-stack fix, and ends with a
                Coverage ledger. <strong>Design mode</strong> also applies <code>[design]</code> defaults and pairs each
                invariant with accept/reject SQL fixtures on a prod-parity scratch database.
              </p>
            </header>

            <BlogTocMobile items={tocItems} />

            {categories.map((category) => (
              <section key={category.id} className="ds-section" aria-labelledby={category.id}>
                <div className="ds-section-head">
                  <h2 id={category.id}>
                    <a className="ds-heading-link" href={`#${category.id}`}>
                      {category.title}
                    </a>
                  </h2>
                  <span className="ds-section-range">{category.range}</span>
                </div>

                <ol className="ds-rule-list">
                  {category.rules.map((rule) => {
                    const num = String(rule.number).padStart(2, '0');
                    const example = examples[rule.number];
                    return (
                      <li key={rule.number} id={`rule-${rule.number}`} className="ds-rule">
                        <div className="ds-rule-top">
                          <span className="ds-rule-title-group">
                            <a
                              className="ds-rule-num"
                              href={`#rule-${rule.number}`}
                              aria-label={`Rule ${rule.number}`}
                            >
                              {num}
                            </a>
                            <span className="ds-rule-title">
                              <RichText text={rule.title} />
                            </span>
                          </span>
                          <span
                            className={
                              rule.tag === 'design' ? 'ds-tag ds-tag-design' : 'ds-tag ds-tag-audit'
                            }
                          >
                            [{rule.tag}]
                          </span>
                        </div>
                        <p className="ds-rule-text">
                          <RichText text={rule.body} />
                        </p>
                        {example ? <RuleDiff example={example} /> : null}
                      </li>
                    );
                  })}
                </ol>
              </section>
            ))}

            <section className="ds-section" aria-labelledby="stack-packs">
              <div className="ds-section-head">
                <h2 id="stack-packs">
                  <a className="ds-heading-link" href="#stack-packs">
                    Stack packs
                  </a>
                </h2>
                <span className="ds-section-range">{DESLOP_PACKS.length} packs</span>
              </div>

              <p className="ds-section-intro">
                Each ORM, driver, and runtime pack lives on its own page and <code>.md</code> endpoint so agents load
                only the checklists matching the repository’s dependencies.
              </p>

              <div className="ds-dir" data-pack-directory="">
                {DESLOP_PACK_GROUP_ORDER.map((group) => {
                  const packs = DESLOP_PACKS.filter((p) => p.group === group);
                  return (
                    <div key={group} className="ds-dir-group">
                      <div className="ds-dir-group-head">
                        <span className="ds-dir-group-label">{DESLOP_PACK_GROUP_LABELS[group].title}</span>
                        <span className="ds-dir-group-count">{packs.length}</span>
                      </div>
                      <ul className="ds-dir-list">
                        {packs.map((pack) => (
                          <li key={pack.slug} className="ds-dir-item">
                            <a className="ds-dir-row" href={`/deslop/${pack.slug}`}>
                              <span
                                className={
                                  pack.monoLabel ? 'ds-dir-name ds-dir-name-mono' : 'ds-dir-name'
                                }
                              >
                                {pack.label}
                              </span>
                              <span className="ds-dir-scope">{pack.scope}</span>
                              <RightArrow className="ds-dir-arrow" />
                            </a>
                          </li>
                        ))}
                      </ul>
                    </div>
                  );
                })}
              </div>

              <p className="ds-core-guides">
                <span className="ds-core-guides-label">Core SQL reference guides on GitHub:</span>{' '}
                {DESLOP_CORE_GUIDES.map((guide, idx) => (
                  <span key={guide.file}>
                    {idx > 0 ? <span className="ds-meta-sep" aria-hidden="true"> · </span> : null}
                    <a
                      className="ds-core-guide-link"
                      href={guide.url}
                      rel="noreferrer noopener"
                      target="_blank"
                    >
                      {guide.label}
                    </a>
                  </span>
                ))}
              </p>
            </section>

            <section className="ds-section" aria-labelledby="install">
              <div className="ds-section-head">
                <h2 id="install">
                  <a className="ds-heading-link" href="#install">
                    Install
                  </a>
                </h2>
                <span className="ds-section-range">Pure Markdown</span>
              </div>

              <p className="ds-section-intro">
                Install as a skill for Claude Code, Codex, Cursor, or any agent that reads <code>SKILL.md</code> — or
                curl the standalone memo directly.
              </p>

              <div className="ds-install-box">
                <div className="ds-install-tabs" role="tablist" aria-label="Install methods">
                  {DESLOP_INSTALL_TABS.map((tab) => {
                    const selected = tab.id === activeInstall.id;
                    return (
                      <button
                        key={tab.id}
                        type="button"
                        role="tab"
                        aria-selected={selected}
                        className={selected ? 'ds-install-tab ds-install-tab-active' : 'ds-install-tab'}
                        onClick={() => {
                          setActiveInstallId(tab.id);
                          setCopiedInstall(false);
                        }}
                      >
                        {tab.label}
                      </button>
                    );
                  })}
                </div>
                <div className="ds-install-cmd-row">
                  <code className="ds-install-cmd">{activeInstall.command}</code>
                  <button
                    type="button"
                    className="ds-install-copy"
                    onClick={handleCopyInstall}
                    aria-label="Copy install command"
                  >
                    <CopyIcon done={copiedInstall} className="ds-pack-icon" />
                    <span>{copiedInstall ? 'Copied' : 'Copy'}</span>
                  </button>
                </div>
                <p className="ds-install-note">{activeInstall.note}</p>
              </div>

              <div className="ds-usage">
                <div className="ds-usage-head">
                  <span className="ds-usage-label">Example prompts</span>
                  <button
                    type="button"
                    className="ds-usage-copy"
                    onClick={handleCopyUsage}
                  >
                    <CopyIcon done={copiedUsage} className="ds-pack-icon" />
                    <span>{copiedUsage ? 'Copied' : 'Copy'}</span>
                  </button>
                </div>
                <pre className="ds-usage-pre">
                  <code>{DESLOP_USAGE_PROMPTS}</code>
                </pre>
              </div>
            </section>

            <DeslopFooter />
          </article>
        </main>

        <BlogToc items={tocItems} />
      </div>
    </div>
  );
}
