# Plan — BiteFoundry CAD v0.10 Track 1 (6-Platform Release, CI, npm, MCP Registry & Glama)

> **Goal:** Equip `BiteFoundry/cad` with BiteFoundry's standard 6-platform Rust release pipeline, GitHub CI + Security Audit workflows, `@bitefoundry/cad` npm packaging (`npx @bitefoundry/cad`), MCP Registry (`server.json`) + Glama (`glama.json`) metadata, and verified 3-way (`cad` ↔ `xlsx` ↔ `docx`) MCP recipes in `README.md` — ready for a clean `v0.10.0` public release after Track 2 (`tables`) and Track 4 (`sanitize`/Diff) merge.
> **Size:** Core about **420 lines** of new/adapted config, launcher, and workflow files (stop line `3 × N = 1,260 lines`; verbatim sibling copies `scripts/verify-glibc.mjs` and `scripts/sync-version.mjs` noted separately).
> **Don't:** No `scripts/postinstall.mjs` or `tests/npm-launcher.test.mjs` (use clean `bin/cad.js` alone, matching `preview` and `google`); no `[package.metadata.binstall]` (`cad` has git dependencies and is not on crates.io); no `[workspace.package]` refactor or `sync-version.mjs` edits for `crates/cad-wasm` (hand-bump `crates/cad-wasm/Cargo.toml` to `0.10.0` once when refreshing `Cargo.lock`); no separate `docs/MCP.md` (`xlsx`/`docx`/`preview` ship without one — keep concise MCP setup + 3-way recipes in `README.md`); no `THIRD_PARTY_NOTICES` mirror file (rename `.txt` → `.md` and keep the `/THIRD_PARTY_NOTICES.txt` served URL unchanged); no `cliff.toml`, `deny.toml` allowance cleanup, container font install, or `--disallow-code-generation-from-strings` extra CI step; **never mint a `v*` tag, push a release tag, flip repo visibility to PUBLIC, or publish to npm/MCP Registry without explicit owner approval after Track 2 + Track 4 land.**
> **Done when:** All files in Section 2 exist, `node scripts/sync-version.mjs --check`, `node scripts/verify-glibc.mjs --self-test`, `node --test web/*.test.mjs` (50/50 with zero `MODULE_TYPELESS_PACKAGE_JSON` warning), `cargo fmt --all -- --check`, `cargo check --profile ci --workspace --locked --no-default-features --all-targets`, `cargo clippy --profile ci --workspace --locked --no-default-features --all-targets -- -D warnings`, `cargo nextest run --cargo-profile ci --workspace --all-targets`, `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`, `cargo deny --workspace check`, and `cargo machete` all pass cleanly; Phase B owner release checklist is explicit and verified.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Verified Grounding (Audited by Pi + Fable 5.2)

1. **Dependencies & Cross-Compilation (0 native C blockers)**:
   - `BiteFoundry/bitefoundry-kit`, `BiteFoundry/bitefoundry-ooxml`, and `BiteFoundry/.github` are all **PUBLIC** already (`BiteFoundry/cad` is currently **PRIVATE**).
   - All 252 locked crates (`Cargo.lock`) have **zero** `cc`/`cmake`/`pkg-config`/`bindgen`/`ring`/`openssl-sys`/`libz-sys`/`zstd-sys`/`yeslogic-fontconfig-sys` native C dependencies (`fontdb` uses pure-Rust `fontconfig-parser`; `flate2` uses `miniz_oxide`/`zlib-rs`).
   - Verified on real Linux (WSL2 Ubuntu, Rust 1.99.1): `reusable-rust-ci.yml@9af0722` with `workspace: true` + `check-no-default-features: true` + `profile: ci` passes 100% (`223/223` tests including `crates/cad-wasm/tests/contract.rs`, doctests pass).
   - `src/serve.rs:56-69` embeds all web assets via `include_str!`/`include_bytes!`; `cad` binary runs self-contained from any empty working directory (`--version`, `--help`, `mcp`, `serve`).
2. **Exact Workflow SHAs & Preconditions Verified**:
   - `reusable-rust-ci.yml@9af072262b5b4b2683aeaaaa3f873f559e02584a # v1.0.0` (note: defaults `post-check: none`, so set `post-check: sync-version` explicitly in `ci.yml`).
   - `reusable-security-audit.yml@9af072262b5b4b2683aeaaaa3f873f559e02584a # v1.0.0` (`check-workflows: true` runs `actionlint`, `pinact`, `zizmor`).
   - `reusable-rust-release.yml@c10dbd1503d4dc9961c52408789ee04d0dc128ae # v1.2.3` (exact commit SHA matching `preview/.github/workflows/release.yml:21`, NOT the annotated tag object `7c498fe5…`; v1.2.3 automatically copies `THIRD_PARTY_NOTICES.md` into release archives and root npm!).
   - `mcp-registry.yml`: copied verbatim from `xlsx/.github/workflows/mcp-registry.yml` (`mcp-publisher v1.8.41` + cosign verification + GitHub OIDC).
   - Root `package.json` with `"type": "module"` verified 50/50 pass on `node --test web/*.test.mjs` (eliminating Node's typeless-module warning while leaving classic browser worker `web/step-worker.js` unaffected).

---

## 1. Frozen Contract & File Blueprint

### 1.1 Cargo & Notices Updates
- **`Cargo.toml`** (coordinated in Wave 2 with Tracks 2 & 4 so `Cargo.toml` has a single owner):
  - Set `version = "0.10.0"`, add `repository = "https://github.com/BiteFoundry/cad"`.
  - Add `[profile.ci]` (`inherits = "dev"`, `opt-level = 0`, `debug = 0`).
- **`crates/cad-wasm/Cargo.toml`**: hand-bump `version = "0.10.0"` and refresh `Cargo.lock` once in the same commit.
- **`THIRD_PARTY_NOTICES.txt` → `THIRD_PARTY_NOTICES.md`** (`git mv`):
  - Update the 3 compile/doc sites: `src/serve.rs:67` (`include_str!("../THIRD_PARTY_NOTICES.md")`), `scripts/build-web.mjs:31` (`["THIRD_PARTY_NOTICES.md", "THIRD_PARTY_NOTICES.txt"]`), and `README.md:69`.
  - Keep the served HTTP route `/THIRD_PARTY_NOTICES.txt` (`src/serve.rs:229`) and `<a href="./THIRD_PARTY_NOTICES.txt">` (`web/index.html:291`) **unchanged** so live URLs and `cadlint.pages.dev` stay compatible.
  - Add `"Copyright 2015 The Public Sans Project Authors (OFL-1.1)"` notice line to `THIRD_PARTY_NOTICES.md` and `web/fonts/OFL.txt`.

### 1.2 GitHub Workflows (`.github/workflows/`)
- **`.github/workflows/ci.yml`**:
  - Top-level `permissions: {}`.
  - Job `check`: `uses: BiteFoundry/.github/.github/workflows/reusable-rust-ci.yml@9af072262b5b4b2683aeaaaa3f873f559e02584a # v1.0.0` with `workspace: true`, `check-no-default-features: true`, `profile: ci`, `post-check: sync-version`.
  - Job `wasm-and-web`: `runs-on: ubuntu-latest`, `permissions: { contents: read }`, pinned `actions/checkout` (`persist-credentials: false`) + `actions/setup-node` (Node 24), runs **exactly 2 checks**:
    1. `rustup toolchain install --no-self-update && rustup target add wasm32-unknown-unknown && cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
    2. `node --test web/*.test.mjs`
- **`.github/workflows/audit.yml`**: copy `xlsx/.github/workflows/audit.yml` verbatim (`reusable-security-audit.yml@9af072262b5b4b2683aeaaaa3f873f559e02584a # v1.0.0`, `check-workflows: true`).
- **`.github/workflows/release.yml`**:
  - `uses: BiteFoundry/.github/.github/workflows/reusable-rust-release.yml@c10dbd1503d4dc9961c52408789ee04d0dc128ae # v1.2.3`
  - `permissions: { contents: write, id-token: write, attestations: write }` (with inline comments matching `workflow-security.yml`).
  - Inputs: `binary: cad`, `workspace: true`, `check-no-default-features: true`, `ci-profile: ci`, `post-check: sync-version`, `glibc-version: "2.28"`, `macos-deployment-target: "11.0"`, single-quoted `release-summary` without escaped backticks.
- **`.github/workflows/mcp-registry.yml`**: copy `xlsx/.github/workflows/mcp-registry.yml` verbatim (`workflow_dispatch`, `MCP_PUBLISHER_VERSION: v1.8.41`, cosign verification, `mcp-publisher validate/login/publish server.json`).

### 1.3 npm 6-Platform Package & Scripts
- **`package.json`** (`@bitefoundry/cad`, `"version": "0.10.0"`, `"mcpName": "io.github.BiteFoundry/cad"`, `"type": "module"`, `"license": "MIT"`, `"bin": { "cad": "bin/cad.js" }`, `"files": ["bin/cad.js", "README.md", "LICENSE", "THIRD_PARTY_NOTICES.md"]`, `"engines": { "node": ">=18" }`, `"scripts": { "build:npm": "node scripts/build-npm.mjs", "sync-version": "node scripts/sync-version.mjs" }`, `"optionalDependencies"` pinning all 6 `@bitefoundry/cad-{win32,darwin,linux}-{x64,arm64}` at `"0.10.0"`).
- **`bin/cad.js`**: adapted from `xlsx/bin/xlsx.js` (`CAD_BIN_PATH`, `@bitefoundry/cad-${platform}-${arch}`, `cad` / `cad.exe`, local repo fallbacks `npm/cad-*`, `target/release`, `target/debug`).
- **`npm/cad-{win32-x64,win32-arm64,darwin-x64,darwin-arm64,linux-x64,linux-arm64}/package.json`**: 6 platform manifests matching `xlsx/npm/*` (`"libc": ["glibc"]` on Linux targets only, `"files": ["bin"]`).
- **`scripts/sync-version.mjs`**: copied verbatim from `xlsx/scripts/sync-version.mjs`.
- **`scripts/verify-glibc.mjs`**: copied verbatim from `xlsx/scripts/verify-glibc.mjs`.
- **`scripts/build-npm.mjs`**: adapted from `xlsx/scripts/build-npm.mjs` (`TARGETS` mapped to `cad-*` / `cad` / `cad.exe`, AND fix line 163 hardcoded `'xlsx.exe'` → `'cad.exe'`!).

### 1.4 MCP Registry, Glama, & README 3-Way Cross-Check Recipes
- **`server.json`** (`$schema: 2025-12-11`, `name: "io.github.BiteFoundry/cad"`, `version: "0.10.0"`, `description`: `"Pure-Rust DWG/DXF viewer, diff, takeoff, tables, lint, sanitize, and MCP server."` — **80 chars ≤ 100 `maxLength`**, stdio `npm` package `@bitefoundry/cad` with positional `"mcp"`, formatted with `node scripts/sync-version.mjs` so `--check` passes byte-for-byte).
- **`glama.json`**: copied verbatim from `xlsx/glama.json` (`maintainers: ["Shinick-Han"]`).
- **`README.md`** (updated in Wave 2 after Tracks 2 & 4 wire in so tool counts match exactly):
  - Quickstart `npx @bitefoundry/cad`, `npx @bitefoundry/cad serve drawing.dwg --open`, `npx @bitefoundry/cad mcp --root .` (clearly noting Claude Code / Codex config).
  - Concise **3-Way Cross-Check MCP Workflow (`cad` ↔ `xlsx` ↔ `docx`)** section using ONLY verified tool names & parameters:
    1. **Drawing vs BOQ (`cad` + `xlsx`)**: `cad_sheets` → `cad_takeoff` (`blocks[]`/`layers[]`) + `cad_tables` → `xlsx_list_sheets` + `xlsx_get` (`mode: "formulas"`) + `xlsx_find` + `xlsx_trace` + `xlsx_errors` → `xlsx_set` / `xlsx_comment` (with explicit `output_path` so original BOQ is never overwritten). *(Note: never pass `"entity_type": "INSERT"` to `cad_query` — use `cad_takeoff` `blocks[]` for block counts.)*
    2. **Rebar/Member Callout vs Structural Spec (`cad` + `docx`)**: `cad_grep` + `cad_query` (`entity_type: "MTEXT"`) + `cad_measure` + `cad_render_png` → `docx_outline` + `docx_get` + `docx_search` → `docx_comments_edit` (with `output_path`; never misuse concrete bridge defect code `RE` for spec discrepancies).
    3. **Revision Diff vs Change-Order Estimate & Spec Addendum (`cad` + `xlsx` + `docx`)**: `cad_diff` + `cad_export` (`diff_xlsx`/`diff_pdf`/`diff_docx`) → `xlsx_get`/`xlsx_find`/`xlsx_set` (`output_path`) → `docx_diff` + `docx_compare` + `docx_sanitize` (**with `"accept_revisions": false` and `"remove_comments": false`** so redlines are preserved before external sharing!).

---

## 2. File Ownership for Parallel Execution

- **Wave 1 (`W1-Release` — 100% disjoint from `W1-Tables`, `W1-Sanitize`, `W1-Diff`)**:
  - Creates `.github/workflows/{ci,audit,release,mcp-registry}.yml`, `package.json`, `bin/cad.js`, `npm/cad-*/package.json`, `scripts/{sync-version,build-npm,verify-glibc}.mjs`, `server.json`, `glama.json`, updates `web/fonts/OFL.txt`.
  - Runs `node scripts/verify-glibc.mjs --self-test` and `node --test web/*.test.mjs`. (Note: `sync-version.mjs --check` passes once Wave 2 bumps `Cargo.toml` to `0.10.0`.)
- **Wave 2 (`W2-CoreWire` — shared repo files)**:
  - Bumps `Cargo.toml` + `crates/cad-wasm/Cargo.toml` to `0.10.0`, adds `[profile.ci]` + `repository`, refreshes `Cargo.lock`, renames `THIRD_PARTY_NOTICES.txt` → `THIRD_PARTY_NOTICES.md` (+ 3 sites: `src/serve.rs:67`, `scripts/build-web.mjs:31`, `README.md:69`), adds Public Sans copyright line, updates `README.md` with `npx` & 3-way MCP recipes, runs `node scripts/sync-version.mjs --check`.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `permissions: {}` + 40-char SHA pins + `persist-credentials: false` | Every GitHub Actions run (`audit.yml` `zizmor`/`pinact`/`actionlint`) | Workflows pass BiteFoundry security policy with 0 findings |
| `sync-version.mjs --check` in `ci.yml` and `release.yml` | Bumping `Cargo.toml` without syncing `package.json`/`server.json`/`npm/*` | Clear mismatch error before tagging |
| `verify-glibc.mjs --max 2.28` in `release.yml` | Linux release build | Confirms Ubuntu 20.04 / AlmaLinux 8 GLIBC compatibility |
| `server.json` description ≤ 100 chars | Running `mcp-publisher validate server.json` | Clean schema validation without `maxLength` failure |
| Keep `/THIRD_PARTY_NOTICES.txt` HTTP URL while renaming source to `.md` | Browser clicking `Licenses` link or `reusable-rust-release.yml@v1.2.3` packaging | Both live web links and release archive notices work |
| Explicit `output_path` & `accept_revisions: false` in README 3-way MCP recipes | Copy-pasting cross-check examples into Claude Code / Codex | Original BOQ is never overwritten and redline markup stays intact |

---

## 4. Left Out, and the Result

- **`scripts/postinstall.mjs` & `tests/npm-launcher.test.mjs`**: skipped for v0.10; `bin/cad.js` spawns the native binary cleanly on all 6 platforms (same as `preview` and `google`), adding only a one-shot Node launch cost (~20ms) and zero Windows shim rewrite risk.
- **`[package.metadata.binstall]`**: skipped because `cad` has git dependencies and is not published on crates.io.
- **Separate `docs/MCP.md`**: skipped; concise setup + 3-way cross-check recipes live directly in `README.md` so there is one doc to maintain.
- **Public WASM `npx @bitefoundry/cad serve` copy button**: withheld until `@bitefoundry/cad` is actually published on npm (never advertise an unlaunched package in public UI).
- **Scrubbing historical `docs/PLAN*.md` or `.impeccable/`**: left as owner's optional cosmetic decision before flipping visibility to PUBLIC.

---

## 5. Verification & Phase B Owner Release Checklist

### Phase A — Pre-Release Verification (Automated, No Public Side Effects)
1. `node scripts/sync-version.mjs --check` (all manifests + `server.json` at `0.10.0`)
2. `node scripts/verify-glibc.mjs --self-test`
3. `node --test web/*.test.mjs` (50/50 pass, zero `MODULE_TYPELESS_PACKAGE_JSON` warning)
4. `node --check bin/cad.js`, `node --check scripts/sync-version.mjs`, `node --check scripts/build-npm.mjs`, `node --check scripts/verify-glibc.mjs`
5. `node bin/cad.js --version` (resolves local `target/debug/cad.exe` and prints `cad 0.10.0`)
6. Full workspace CI parity: `cargo fmt --all -- --check`, `cargo check --profile ci --workspace --locked --no-default-features --all-targets`, `cargo clippy --profile ci --workspace --locked --no-default-features --all-targets -- -D warnings`, `cargo nextest run --cargo-profile ci --workspace --all-targets`, `cargo test --locked --doc`, `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`, `cargo deny --workspace check`, `cargo machete`.

### Phase B — Public Release Sequence (Explicit Owner Approval Required)
1. Confirm Track 2 (`tables`) and Track 4 (`sanitize`/Diff) are merged on `main`.
2. Flip `BiteFoundry/cad` visibility from `PRIVATE` → `PUBLIC` **before** tagging (required by npm `--provenance` and GitHub `attest-build-provenance` on Free plan).
3. Bootstrap the 7 `@bitefoundry/cad*` packages on npmjs.com and configure Trusted Publishing referencing `release.yml`.
4. Run `workflow_dispatch` branch dry run of `release.yml` (verifies all 6 targets, GLIBC 2.28, AlmaLinux 8 smoke, macOS Rosetta smoke; if macOS x64 cancels, re-run or switch to `macos-x64-runner: macos-15-intel`) and verify `ci.yml` + `audit.yml` green on `main`.
5. Tag **`v0.10.0`** (exact semver match to `0.10.0`) and push tag → triggers GitHub Release + npm publish.
6. Wait ~3–5 minutes for npm registry propagation, then dispatch `.github/workflows/mcp-registry.yml`.
