Answers of the engine's console routes, copied from `zarpa-engine`
`crates/zarpa-api/src/routes/console/{device.rs,orgs.rs}` and the shapes its
tests assert (`tests/device_login.rs`, `tests/console_tokens_self.rs`,
`zarpa-core` error bodies) at engine `feat/onb-e` @ `24175ee`. `tests/engine_contract.rs`
replays them. Update
them together with the engine.

`fixes.json` is the engine's fix catalog (`contracts/fixes.json`) at engine
`feat/onb-f` @ `d97e2b0`; `tests/fixhint.rs` checks every fix id the CLI
raises against it and the CLI's own catalog.
