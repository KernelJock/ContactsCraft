# Antigravity Local-First Hybrid Architecture & Runbook

This repository is configured with a 3-tier hybrid AI architecture for Antigravity, optimized for Apple Silicon (24GB memory) to balance local privacy, zero-quota loops, and cloud architectural reasoning.

## 3-Tier Execution Routing

### Tier 1: Local-First Runner (Zero-Quota)
- **Use Case:** Single-file edits, quick compiler loops, borrow-checker fixes, and unit tests.
- **Tools:**
  - `agy-local --dir <target_dir> "<prompt>"`: Invokes `gemma4:26b-a4b-it-qat` locally by default (pass `--model qwen3.5:9b` for ultra-fast sub-5-second speed turns). Hard-capped at 8 turns with aggressive 12,000 token compaction.
  - `agy-cargo-fix <target_dir>`: Wrapper that runs `cargo check --message-format=short`, limits diagnostic output to 40 lines, and pipes directly to `agy-local` to prevent local context bloat.
- **Backend:** Ollama running at `http://127.0.0.1:11434`.

### Tier 2: Workspace Subagent (Fast Cloud)
- **Use Case:** Bounded multi-file Rust compile/test repairs across a single crate or module.
- **Routing:** Mention `@rust-fixer` in the Antigravity Desktop app.
- **Configuration:** Pinned to the `flash` model. Operates via the prompt and strict scoping rules defined in `.agents/agents/rust-fixer.md`.

### Tier 3: Primary Cloud Session (Deep Architecture)
- **Use Case:** Cross-repo architecture, schema migrations, and deep repository discovery spanning >3 files.
- **Routing:** Standard Antigravity session using default cloud models.
- **Protocol:** Takes over when Tier 1 or Tier 2 hit blockers or require broad context.

## Context Hygiene & Memory Management

To preserve the 24GB unified memory and prevent AI context window flooding:
- **Ollama Optimization:** macOS `launchctl` and `~/.zshrc` are configured to enforce 8-bit quantized KV cache (`OLLAMA_KV_CACHE_TYPE=q8_0`), Flash Attention (`OLLAMA_FLASH_ATTENTION=1`), and strict model eviction (`OLLAMA_MAX_LOADED_MODELS=1`, `OLLAMA_KEEP_ALIVE=15m`).
- **Ignore Rules:** Build directories (`target/`, `node_modules/`), binaries, and lockfiles are hard-blocked from AI indexing via `.geminiignore` and `.antigravityignore`.
- **Best Practices:** Always run `/compact` in the main session after large multi-file discovery phases before writing implementation code.

## Troubleshooting
- If `agy-local` fails to resolve a Rust compiler or borrow-checker issue after 2 attempts, do not force it. Inspect `git diff --stat` and escalate the exact blocker directly to Tier 2 (`@rust-fixer`) or Tier 3.
