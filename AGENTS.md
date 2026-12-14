# Zarpa — engineering rules for every agent

These rules apply to every Zarpa repository (engine, web, cli, sdk, templates, skills) and to every agent that works on them: Claude Code, Codex, Gemini, Antigravity or any other.

## 1. Code organization
- Organize code by modules, one responsibility each. A file's name says what it holds. A reader should know what is in a file before opening it.
- **A file has at most 300 lines.** Fewer is better. When a file grows past that, split it by responsibility into submodules or functions. Don't cram code into one file.
- Splits keep public paths stable. In Rust, re-export with `pub use`; in TypeScript, re-export from the original module.
- A ratchet enforces the limit: no new file over 300 lines, and no existing big file may grow.
  - Engine: `cargo test -p zarpa-arch --test file_length`.
  - Web: `bun scripts/quality/file-length.ts`.
  - Lower the baseline when you shrink a file. Never raise it to get a change through.

## 2. Tests import the real code
- Tests import the production code they test, from the file where it lives. They never copy-paste it. A change that breaks a function must turn its test red.
- Cover each feature at the level it needs: unit tests, integration tests against the real engine and Postgres, and end-to-end customer journeys (`crates/zarpa-api/tests/journey.rs`).

## 3. Contracts: never break what others use
External surfaces are contracts. Customers, SDKs, CLIs, agents and other modules already depend on them:
- HTTP APIs: `/api`, `/v1` (Appwrite compat), `/api/appwrite`, `/api/supabase`, `/api/pocketbase`, `/api/rpc`, OpenAPI.
- MCP tools and the guide.
- SDK public API, CLI commands, flags and `--json` output, `zarpa.json`.
- Realtime frames, events, webhooks, error and fix ids.
- The runner wire protocol.
- Database schema of customer projects.

Rules:
- Every contract has a contract or snapshot test (engine `contracts/*.json`, `contracts/surface.txt`, schema snapshots, SDK and CLI tests). Add one when you add a surface.
- **Changes are additive.** Add new fields, endpoints, optional parameters, enum values a client can ignore, and new versions. Never remove, rename, retype or change the meaning of something already published.
- When a contract test fails, fix the code so the old behavior keeps working. Don't update the snapshot to make it pass. Update a snapshot only when the change is purely additive, and say so in the PR.
- To replace something, add the new one, keep the old one working, mark it deprecated, and document the replacement.
- Migrations: customer project migrations are additive only. Never edit a migration that is already merged.

## 4. Internal code is free to improve
Internal code (private functions, modules and tables that no contract exposes) may be refactored, simplified or deleted when that improves stability, clarity or flexibility. The contract tests and the rest of the suite must stay green.

## 5. Always
- Security is an acceptance criterion. Every PR gets a security review before merge, and secrets never go into chat, logs or code.
- Code comments are in English.
- Commits, tags, PRs and releases carry only the user's authorship: no `Co-Authored-By`, no "Generated with" footers, no AI marks.
