Answers of the engine's console routes, copied from `zarpa-engine`
`crates/zarpa-api/src/routes/console/{device.rs,orgs.rs}` and the shapes its
tests assert (`tests/device_login.rs`, `tests/console_tokens_self.rs`,
`zarpa-core` error bodies) at engine `feat/onb-e` @ `24175ee`. `tests/engine_contract.rs`
replays them. Update
them together with the engine.

`fixes.json` is the engine's fix catalog (`contracts/fixes.json`) at engine
`feat/onb-f` @ `d97e2b0`; `tests/fixhint.rs` checks every fix id the CLI
raises against it and the CLI's own catalog.

`compat.json` is the engine's compatibility matrix (`contracts/compat.json`,
the golden of `GET /v1/zarpa/compat`) at engine `feat/onb-f` @ `3677c97`
(route from `d06e617`). The CLI embeds the same file as its offline
fallback (`src/compat/compat.json`); `tests/compat_scan.rs` checks that the
two are equal, and against `$ZARPA_ENGINE_DIR/contracts/compat.json` when
that variable names an engine checkout. `scripts/sync-compat.sh <engine>`
copies it into both places.
