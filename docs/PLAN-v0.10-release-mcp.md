# Plan — BiteFoundry CAD v0.10 Track 1 (6-Platform Release, CI, npm, MCP Registry & Glama)

> **Goal:** Equip `BiteFoundry/cad` with BiteFoundry's standard 6-platform Rust release pipeline, GitHub CI + Security Audit workflows, `@bitefoundry/cad` npm packaging (`npx @bitefoundry/cad`), MCP Registry (`server.json`) + Glama (`glama.json`) metadata, and verified 3-way (`cad` ↔ `xlsx` ↔ `docx`) MCP recipes in `README.md` — ready for a clean `v0.10.0` public release after Track 2 (`tables`) and Track 4 (`sanitize`/Diff) merge.
> **Size:** Core about **440 lines** of new/adapted config, launcher, and workflow files (stop line `3 × N = 1,320 lines`; verbatim sibling copies `scripts/verify-glibc.mjs` and `scripts/sync-version.mjs` noted separately).
> **Don't:** No `scripts/postinstall.mjs` or `tests/npm-launcher.test.mjs` (use clean `bin/cad.js` alone, matching `preview` and `google`); no `[package.metadata.binstall]` (`cad` has git dependencies and is not on crates.io); no `[workspace.package]` refactor or `sync-version.mjs` edits for `crates/cad-wasm` (hand-bump `crates/cad-wasm/Cargo.toml` to `0.10.0` once when refreshing `Cargo.lock`); no separate `docs/MCP.md` (`xlsx`/`docx`/`preview` ship without one — keep concise MCP setup + 3-way recipes in `README.md`); no `THIRD_PARTY_NOTICES` mirror file (rename `.txt` → `.md` and keep the `/THIRD_PARTY_NOTICES.txt` served URL unchanged); no `cliff.toml`, `deny.toml` allowance cleanup, container font install, or `--disallow-code-generation-from-strings` extra CI step; **never push W1 results to `origin/main` before Wave 2 completes (`[profile.ci]` must land with `ci.yml`), and never mint a `v*` tag, flip repo visibility to PUBLIC, or publish to npm/MCP Registry without explicit owner approval.**
> **Done when:** All files in Section 1 exist, `node scripts/sync-version.mjs --check`, `node scripts/verify-glibc.mjs --self-test`, `node --test web/*.test.mjs` (all tests pass with zero `MODULE_TYPELESS_PACKAGE_JSON` warning), `CAD_BIN_PATH=target/debug/cad.exe node bin/cad.js --version` prints `cad 0.10.0`, all 7 npm `package.json` manifests declare `repository.url == "git+https://github.com/BiteFoundry/cad.git"`, and all CI commands (`cargo fmt --all -- --check`, `cargo machete --with-metadata`, `cargo check/clippy --profile ci --workspace --locked --no-default-features --all-targets`, `cargo nextest run --cargo-profile ci --workspace --all-targets`, `cargo test --workspace --profile ci --doc`, `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`, `cargo deny --workspace check`) pass cleanly.
> **Objections:** One section per worker report with `file:line` evidence.

---

## 0. Search-First & Verified Grounding (Audited by Pi + Fable 5.2)

1. **Dependencies & Cross-Compilation (0 native C blockers)**:
   - `BiteFoundry/bitefoundry-kit`, `BiteFoundry/bitefoundry-ooxml`, and `BiteFoundry/.github` are all **PUBLIC** already (`BiteFoundry/cad` is currently **PRIVATE**).
   - All 252 locked crates (`Cargo.lock`) have **zero** `cc`/`cmake`/`pkg-config`/`bindgen`/`ring`/`openssl-sys`/`libz-sys`/`zstd-sys`/`yeslogic-fontconfig-sys` native C dependencies (`fontdb` uses pure-Rust `fontconfig-parser`; `flate2` uses `miniz_oxide`/`zlib-rs`).
   - `src/serve.rs:56-69` embeds all web assets via `include_str!`/`include_bytes!`; `cad` binary runs self-contained from any empty working directory (`--version`, `--help`, `mcp`, `serve`).
2. **Exact Workflow SHAs & Preconditions Verified**:
   - `reusable-rust-ci.yml@9af072262b5b4b2683aeaaaa3f873f559e02584a # v1.0.0` (defaults `post-check: none`, so `ci.yml` sets `post-check: sync-version` explicitly).
   - `reusable-security-audit.yml@9af072262b5b4b2683aeaaaa3f873f559e02584a # v1.0.0` (`check-workflows: true` runs `actionlint`, `pinact`, `zizmor`).
   - `reusable-rust-release.yml@c10dbd1503d4dc9961c52408789ee04d0dc128ae # v1.2.3` (exact commit SHA matching `preview/.github/workflows/release.yml:21`, NOT tag object `7c498fe5…`; v1.2.3 copies `THIRD_PARTY_NOTICES.md` into archives).
   - `mcp-registry.yml`: copied verbatim from `xlsx/.github/workflows/mcp-registry.yml` (`mcp-publisher v1.8.41` + cosign verification + GitHub OIDC).
   - Root `package.json` with `"type": "module"` verified pass on `node --test web/*.test.mjs` with zero typeless-module warning while leaving classic browser worker `web/step-worker.js` unaffected.
   - Windows `core.autocrlf=true` causes CRLF mismatches in `sync-version.mjs --check` byte comparisons; `.gitattributes` pins `*.json text eol=lf` so `--check` passes cleanly on both Windows and Linux.

---

## 1. Frozen Contract & File Blueprint

### 1.1 Cargo, Git & Notices Updates
- **`.gitattributes`** (`W1-Release`): add `*.json text eol=lf` so JSON manifests and `server.json` stay LF on Windows `core.autocrlf=true` checkouts (`sync-version.mjs --check` byte equality).
- **`.gitignore`** (`W1-Release`): add `node_modules/`, `*.tgz`, `npm/cad-*/bin/`, `npm/*/LICENSE` (matching `xlsx/.gitignore:3-8`).
- **`Cargo.toml`** (`W2-CoreWire`):
  - Set `version = "0.10.0"`, add `repository = "https://github.com/BiteFoundry/cad"`.
  - Add `[profile.ci]` (`inherits = "dev"`, `opt-level = 0`, `debug = 0`).
- **`crates/cad-wasm/Cargo.toml`** (`W2-CoreWire`): hand-bump `version = "0.10.0"` and refresh `Cargo.lock` in the same commit.
- **`THIRD_PARTY_NOTICES.txt` → `THIRD_PARTY_NOTICES.md`** (`W2-CoreWire`, `git mv`):
  - Update the 3 compile/doc sites: `src/serve.rs:67` (`include_str!("../THIRD_PARTY_NOTICES.md")`), `scripts/build-web.mjs:31` (`["THIRD_PARTY_NOTICES.md", "THIRD_PARTY_NOTICES.txt"]`), and `README.md:69`.
  - Keep the served HTTP route `/THIRD_PARTY_NOTICES.txt` (`src/serve.rs:229`) and `<a href="./THIRD_PARTY_NOTICES.txt">` (`web/index.html:291`) **unchanged**.
  - Add upstream notice `Copyright 2015 The Public Sans Project Authors (https://github.com/uswds/public-sans)` to `THIRD_PARTY_NOTICES.md` and `web/fonts/OFL.txt`.

### 1.2 GitHub Workflows (`.github/workflows/`)
- **`.github/workflows/ci.yml`** (based on `preview/.github/workflows/ci.yml:1-41`):
  - `on: push (main), pull_request, workflow_dispatch`; `concurrency` with `cancel-in-progress: true`; top-level `permissions: {}`.
  - Job `check`: `permissions: { contents: read }`, `uses: BiteFoundry/.github/.github/workflows/reusable-rust-ci.yml@9af072262b5b4b2683aeaaaa3f873f559e02584a # v1.0.0` with `workspace: true`, `check-no-default-features: true`, `profile: ci`, `post-check: sync-version`.
  - Job `wasm-and-web`: `runs-on: ubuntu-latest`, `permissions: { contents: read }`, `actions/checkout@fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09 # v5` (`persist-credentials: false`), `actions/setup-node@249970729cb0ef3589644e2896645e5dc5ba9c38 # v6` (Node 24), runs **exactly 2 checks**:
    1. `rustup toolchain install --no-self-update && rustup target add wasm32-unknown-unknown && cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`
    2. `node --test web/*.test.mjs`
- **`.github/workflows/audit.yml`**: copy `preview/.github/workflows/audit.yml` verbatim (`reusable-security-audit.yml@9af072262b5b4b2683aeaaaa3f873f559e02584a # v1.0.0`, `check-workflows: true`, includes `crates/*/Cargo.toml` path filter).
- **`.github/workflows/release.yml`**:
  - `uses: BiteFoundry/.github/.github/workflows/reusable-rust-release.yml@c10dbd1503d4dc9961c52408789ee04d0dc128ae # v1.2.3`
  - `permissions: { contents: write, id-token: write, attestations: write }` (with inline comments matching `preview/.github/workflows/release.yml:17-20`).
  - Inputs: `binary: cad`, `workspace: true`, `check-no-default-features: true`, `ci-profile: ci`, `post-check: sync-version`, `glibc-version: "2.28"`, `macos-deployment-target: "11.0"`, single-quoted `release-summary` without escaped backticks.
- **`.github/workflows/mcp-registry.yml`**: copy `xlsx/.github/workflows/mcp-registry.yml` verbatim (`workflow_dispatch`, `MCP_PUBLISHER_VERSION: v1.8.41`, cosign verification, `mcp-publisher validate/login/publish server.json`).

### 1.3 npm 6-Platform Package & Scripts
- **`package.json`** (`2-space indent, LF, trailing newline`):
  - `"name": "@bitefoundry/cad"`, `"version": "0.10.0"`, `"mcpName": "io.github.BiteFoundry/cad"`, `"description": "Pure-Rust DWG/DXF viewer, diff, takeoff, tables, lint, sanitize, and MCP server."`, `"repository": { "type": "git", "url": "git+https://github.com/BiteFoundry/cad.git" }` *(required case-sensitively by `npm publish --provenance`)*, `"license": "MIT"`, `"type": "module"`, `"bin": { "cad": "bin/cad.js" }`, `"files": ["bin/cad.js", "README.md", "LICENSE", "THIRD_PARTY_NOTICES.md"]`, `"engines": { "node": ">=18" }`, `"scripts": { "build:npm": "node scripts/build-npm.mjs", "sync-version": "node scripts/sync-version.mjs" }`, `"optionalDependencies"` pinning all 6 `@bitefoundry/cad-{win32,darwin,linux}-{x64,arm64}` at `"0.10.0"`.
- **`bin/cad.js`**: adapted from `xlsx/bin/xlsx.js` (`CAD_BIN_PATH`, `@bitefoundry/cad-${platform}-${arch}`, `cad` / `cad.exe`, local repo fallbacks `npm/cad-*`, `target/release`, `target/debug`).
- **`npm/cad-{win32-x64,win32-arm64,darwin-x64,darwin-arm64,linux-x64,linux-arm64}/package.json`** (`2-space indent, LF, trailing newline`): 6 platform manifests matching `xlsx/npm/*`, each with `"repository": { "type": "git", "url": "git+https://github.com/BiteFoundry/cad.git", "directory": "npm/cad-<plat>" }`, `"libc": ["glibc"]` on Linux targets only, `"files": ["bin"]`.
- **`scripts/sync-version.mjs`**: copied verbatim from `xlsx/scripts/sync-version.mjs`.
- **`scripts/verify-glibc.mjs`**: copied verbatim from `xlsx/scripts/verify-glibc.mjs`.
- **`scripts/build-npm.mjs`**: adapted from `xlsx/scripts/build-npm.mjs` (`TARGETS` mapped to `cad-*` / `cad` / `cad.exe`, AND fix line 163 hardcoded `'xlsx.exe'` → `'cad.exe'`).

### 1.4 MCP Registry, Glama, & README 3-Way Cross-Check Recipes
- **`server.json`** (`2-space indent, LF, trailing newline`, written manually in W1 — W1 MUST NOT run `sync-version.mjs` in write mode while `Cargo.toml` is still `0.1.0`):
  - `$schema: "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json"`
  - `"name": "io.github.BiteFoundry/cad"`
  - `"title": "cad 2D CAD Engine, Diff, Takeoff & Tables (CLI, Viewer & MCP)"`
  - `"description": "Pure-Rust DWG/DXF viewer, diff, takeoff, tables, lint, sanitize, and MCP server."` (**80 chars ≤ 100 `maxLength`**)
  - `"version": "0.10.0"`
  - `"repository": { "url": "https://github.com/BiteFoundry/cad", "source": "github" }`
  - `"packages": [{ "registryType": "npm", "identifier": "@bitefoundry/cad", "version": "0.10.0", "transport": { "type": "stdio" }, "packageArguments": [{ "type": "positional", "value": "mcp" }] }]`
- **`glama.json`**: copied verbatim from `xlsx/glama.json` (`maintainers: ["Shinick-Han"]`).
- **`README.md` & `AGENTS.md`** (`W2-CoreWire` — single shared Wave 2 owner across all 3 tracks so tool counts and commands match the final integrated build: 11 read + 3 write tools + live-only `cad_focus`; updates `README.md:12-13,52,58-65,69` and `AGENTS.md:26`):
  - Quickstart `npx @bitefoundry/cad`, `npx @bitefoundry/cad serve drawing.dwg --open`, `npx @bitefoundry/cad mcp --root .`.
  - Concise **3-Way Cross-Check MCP Workflow (`cad` ↔ `xlsx` ↔ `docx`)** section (explicitly noting parameter naming: `cad_export` / `cad_sanitize` use `output`, `xlsx`/`docx` use `output_path`, `cad_sheets`/`cad_grep` use `path`):
    1. **Drawing vs BOQ (`cad` + `xlsx`)**: `cad_sheets` (`path`) → `cad_takeoff` (`blocks[]`/`layers[]`) + `cad_tables` (summary, then `table: i` for `grid`) → `xlsx_list_sheets` + `xlsx_get` (`mode: "formulas"`) + `xlsx_find` + `xlsx_trace` + `xlsx_errors` → `xlsx_set` (with explicit `output_path: "BOQ_checked.xlsx"`) and optional follow-up `xlsx_comment` using `path: "BOQ_checked.xlsx"` (so it builds on the edited copy without overwriting the original BOQ).
    2. **Rebar/Member Callout vs Structural Spec (`cad` + `docx`)**: `cad_grep` (`path`) + `cad_query` (`text_contains` — catches both `TEXT` and `MTEXT`) + `cad_measure` + `cad_render_png` → `docx_outline` + `docx_get` (`format: "annotated_md"`, `target`) → `docx_comments_edit` (`action: "add"`, `target`, `text`, `output_path`). *(If locating which spec file in a folder contains a term first, run CLI `docx index <dir>` once before calling `docx_search`.)*
    3. **Revision Diff vs Change-Order Estimate & Spec Addendum (`cad` + `xlsx` + `docx`)**: `cad_diff` + `cad_export` (`kind: "diff_xlsx"|"diff_pdf"|"diff_docx"`, `output`) → `xlsx_get`/`xlsx_find`/`xlsx_set` (`output_path`) → `docx_diff` + `docx_compare` + `docx_sanitize` (**with `"accept_revisions": false` and `"remove_comments": false`** so redlines are preserved before external sharing).

---

## 2. File Ownership for Parallel Execution

- **Wave 1 (`W1-Release` — 100% disjoint from `W1-Tables`, `W1-Sanitize`, `W1-Diff`)**:
  - Creates `.gitattributes`, `.github/workflows/{ci,audit,release,mcp-registry}.yml`, `package.json`, `bin/cad.js`, `npm/cad-*/package.json`, `scripts/{sync-version,build-npm,verify-glibc}.mjs`, `server.json`, `glama.json`; edits `.gitignore` and `web/fonts/OFL.txt`.
  - Runs `node scripts/verify-glibc.mjs --self-test`, `node --test web/*.test.mjs`, and `node --check` on each new JS/MJS file. Does **NOT** run `sync-version.mjs` in write mode and does **NOT** push to `origin/main` before Wave 2 merges.
- **Wave 2 (`W2-CoreWire` — single shared Wave 2 Rust/docs worker across Tracks 1, 2, 4)**:
  - Bumps `Cargo.toml` + `crates/cad-wasm/Cargo.toml` to `0.10.0`, adds `[profile.ci]` + `repository`, refreshes `Cargo.lock`, renames `THIRD_PARTY_NOTICES.txt` → `THIRD_PARTY_NOTICES.md` (+ 3 sites: `src/serve.rs:67`, `scripts/build-web.mjs:31`, `README.md:69`), adds Public Sans copyright line, updates `README.md` (`:12-13,52,58-65,69`) & `AGENTS.md:26`, then runs `node scripts/sync-version.mjs && node scripts/sync-version.mjs --check`.

---

## 3. Added Guards (Anti-Defensive-Build Audit)

| Guard | What the user does, in ordinary use, that reaches it | User sees |
|---|---|---|
| `permissions: {}` + 40-char SHA pins + `persist-credentials: false` | Every GitHub Actions run (`audit.yml` `zizmor`/`pinact`/`actionlint`) | Workflows pass BiteFoundry security policy with 0 findings |
| `repository.url` in root + all 6 platform `package.json` | Tagging `v0.10.0` triggers `npm publish --provenance` | All 7 packages pass npm provenance repository verification |
| `.gitattributes` `*.json text eol=lf` + `sync-version.mjs --check` | Editing versions on Windows (`core.autocrlf=true`) or Linux CI | Manifests and `server.json` stay LF and version-synced |
| `verify-glibc.mjs --max 2.28` in `release.yml` | Linux release build | Confirms Ubuntu 20.04 / AlmaLinux 8 GLIBC compatibility |
| `server.json` description ≤ 100 chars | Running `mcp-publisher validate server.json` | Clean schema validation without `maxLength` failure |
| Keep `/THIRD_PARTY_NOTICES.txt` HTTP URL while renaming source to `.md` | Browser clicking `Licenses` link or `reusable-rust-release.yml@v1.2.3` packaging | Both live web links and release archive notices work |
| Explicit `output_path`, `docx_outline`/`docx_get`, & `accept_revisions: false` in README recipes | Copy-pasting cross-check examples into Claude Code / Codex | Original BOQ is never overwritten, spec text always reads without an offline index, and redlines stay intact |

---

## 4. Left Out, and the Result

- **`scripts/postinstall.mjs` & `tests/npm-launcher.test.mjs`**: skipped for v0.10; `bin/cad.js` spawns the native binary cleanly on all 6 platforms (same as `preview` and `google`), adding only a one-shot Node launch cost (~20ms) and zero Windows shim rewrite risk.
- **`[package.metadata.binstall]`**: skipped because `cad` has git dependencies and is not published on crates.io.
- **Separate `docs/MCP.md`**: skipped; concise setup + 3-way cross-check recipes live directly in `README.md`.
- **Public WASM `npx @bitefoundry/cad serve` copy button**: withheld until `@bitefoundry/cad` is actually published on npm.
- **Scrubbing historical `docs/PLAN*.md` or `.impeccable/`**: left as owner's optional cosmetic decision before flipping visibility to PUBLIC.

---

## 5. Verification & Phase B Owner Release Checklist

### Phase A — Pre-Release Verification (Automated, No Public Side Effects)
1. `node scripts/sync-version.mjs && node scripts/sync-version.mjs --check` (all manifests + `server.json` at `0.10.0`, LF)
2. Verify all 7 npm manifests (`package.json` + `npm/cad-*/package.json`) carry `"repository.url": "git+https://github.com/BiteFoundry/cad.git"`
3. `node scripts/verify-glibc.mjs --self-test`
4. `node --test web/*.test.mjs` (all tests pass, zero `MODULE_TYPELESS_PACKAGE_JSON` warning)
5. `node --check bin/cad.js`, `node --check scripts/sync-version.mjs`, `node --check scripts/build-npm.mjs`, `node --check scripts/verify-glibc.mjs`
6. `CAD_BIN_PATH=target/debug/cad.exe node bin/cad.js --version` → prints `cad 0.10.0`
7. Full CI parity: `cargo fmt --all -- --check`, `cargo machete --with-metadata`, `cargo check --profile ci --workspace --locked --no-default-features --all-targets`, `cargo clippy --profile ci --workspace --locked --no-default-features --all-targets -- -D warnings`, `cargo nextest run --cargo-profile ci --workspace --all-targets`, `cargo test --workspace --profile ci --doc`, `cargo clippy --locked -p cad -p cad-wasm --lib --target wasm32-unknown-unknown -- -D warnings`, `cargo deny --workspace check`.

### Phase B — Public Release Sequence (Explicit Owner Approval Required)
1. Confirm Track 2 (`tables`) and Track 4 (`sanitize`/Diff) are merged on `main` (and all tests pass on a clean clone with zero reliance on gitignored `fixtures/synth/*`).
2. Flip `BiteFoundry/cad` visibility from `PRIVATE` → `PUBLIC` **before** tagging (required by npm `--provenance` and GitHub `attest-build-provenance` on Free plan).
3. Bootstrap the 7 `@bitefoundry/cad*` packages on npmjs.com and configure Trusted Publishing referencing `release.yml`.
4. Run `workflow_dispatch` branch dry run of `release.yml` (verifies all 6 targets, GLIBC 2.28, AlmaLinux 8 smoke, macOS Rosetta smoke; if macOS x64 cancels, re-run or switch to `macos-x64-runner: macos-15-intel`) and verify `ci.yml` + `audit.yml` green on `main`.
5. Tag **`v0.10.0`** (exact semver match to `0.10.0`) and push tag → triggers GitHub Release + npm publish.
6. Wait ~3–5 minutes for npm registry propagation, then dispatch `.github/workflows/mcp-registry.yml`.
