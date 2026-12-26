# legalis-diff

Statute diffing and change detection for Legalis-RS.

## Overview

`legalis-diff` provides tools for comparing statute versions, detecting changes, and assessing the impact of legislative amendments.

## Features

- **Structural diff** over every field of a statute; preconditions are aligned, so an inserted one does not make the rest look changed
- **Impact assessment**: severity, and whether eligibility, outcome or discretion change
- **Three-way merge** with a conflict per field
- **Signing and encryption** of diffs, with post-quantum hybrid signatures checked against a trust store
- **Anchoring** of diff hashes on Ethereum, at an RFC 3161 time-stamp authority, or in Bitcoin through OpenTimestamps
- **Storage** of diffs in S3, Azure Blob Storage or Google Cloud Storage, with optional compression and encryption on the client (the keys are the caller's)
- **Git repositories of statutes**, in memory or on disk and then readable by every Git tool: branches, three-way merges, blame for each part of a statute, Git LFS; no fetch, push or commit signatures
- **Export** as a Word document with tracked changes, PDF, HTML, LaTeX and changelog
- **CI/CD triggers**: conditions on a diff, and actions that the operator allows (commands, signed webhooks, mail, commits, pull requests); comments on GitHub and GitLab
- **Editing together**: sessions that carry out submitted changes, find conflicts and merge; updates over server-sent events and WebSocket
- **Batches on several machines**: `distributed::DiffWorker` computes for a coordinator over mutually authenticated TLS
- **Single sign-on** with OpenID Connect and SAML 2.0 identity providers
- **Git hooks** that refuse a commit with a breaking change of a statute and write a report on each commit
- **Similarity** of statutes by content, exact or estimated from short fingerprints
- **Comparison across jurisdictions**: terminology tables, sentence alignment of language versions by length (Gale-Church), coverage of treaty articles
- **Legal-domain analysis**: citations, defined terms and their uses, references to a changed statute
- **Change history statistics**: velocity, drift, trend and seasonality
- **Learning from diffs**: a logistic classifier of breaking and major changes with versioning, retraining and A/B tests, all figures measured
- **Line-up algorithms** for preconditions: Myers, Patience and Histogram (`algorithms`), chosen by `adaptive::AdaptiveDiffer`
- **Machine-readable forms**: JSON Patch and JSON Merge Patch over the JSON of a statute, with functions that apply them; Protocol Buffers (`proto/statute_diff.proto`)
- **Breaking changes and backward compatibility**: whether a changed requirement shuts somebody out is decided on the values; what cannot be decided counts as possibly breaking; regulatory frameworks only as rules the caller gives
- **Amendment patterns** and anti-patterns (retroactive restriction, benefit cliff, vague wording from an English word list)
- **Statements of purpose** quoted from the legislative history (English cue phrases, TextRank)
- **Rules** of your own in a small text format (`dsl`)
- **Scripting** with Rhai, under limits on time, operations and memory

What is not finished is listed in [TODO.md](TODO.md).

## Usage

```rust
use legalis_core::{Effect, EffectType, Statute};
use legalis_diff::{ChangeType, Severity, diff, summarize};

fn main() -> Result<(), legalis_diff::DiffError> {
    let old = Statute::new("law-1", "Old title", Effect::new(EffectType::Grant, "Benefit"));
    let mut new = old.clone();
    new.title = "New title".to_string();

    let result = diff(&old, &new)?;
    for change in &result.changes {
        let sign = match change.change_type {
            ChangeType::Added => "+",
            ChangeType::Removed => "-",
            ChangeType::Modified => "~",
            ChangeType::Reordered => "^",
        };
        println!("{sign} {}", change.description);
    }
    if result.impact.severity >= Severity::Major {
        println!("review required");
    }
    println!("{}", summarize(&result));
    Ok(())
}
```

## Cargo features

| Feature | Default | Content |
|---------|---------|---------|
| `cloud-storage` | yes | `cloud`: diffs in S3, Azure Blob Storage and Google Cloud Storage |
| `redis-cache` | yes | `advanced_cache`: diffs in Redis (memcached needs no feature) |
| `event-server` | yes | `realtime::EventServer`: server-sent events and WebSocket over HTTPS |
| `saml` | yes | `governance::sso::SamlSignIn`: SAML 2.0 (OpenID Connect needs no feature) |
| `git` | yes | `vcs_integration`: Git repositories on disk, through gitoxide |
| `docx` | yes | `export::generate_docx`: Word documents with tracked changes |
| `pdf` | no | `export::generate_pdf`: PDF files |
| `opentimestamps` | no | anchoring in Bitcoin |
| `ipfs` | no | content identifiers and storage on IPFS |

## Git hooks

`vcs::git::install_hooks` installs a pre-commit and a post-commit hook into a
repository with statutes in files that end with `.statute.json`. They call the
program `legalis-diff-hook`:

```bash
cargo install legalis-diff
```

Without it, or without the path to it in `LEGALIS_DIFF_HOOK`, the pre-commit hook
refuses every commit. `git commit --no-verify` goes past it.

## Language models

`llm::LlmAnalyzer` asks a language model about a diff: OpenAI, Anthropic, an own
server with the chat API of OpenAI (vLLM, llama.cpp, Ollama), or any
`LlmBackend` of legalis-core. Without a configured model it returns a
"not configured" error. `llm::rules` describes a diff by fixed rules and needs no
model.

## CLI Integration

```bash
# Compare two statute files
legalis diff --old old.legalis --new new.legalis

# Output as JSON
legalis diff --old old.legalis --new new.legalis --diff-format json
```

## License

Apache-2.0
