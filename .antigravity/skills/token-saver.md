# Token-Saver Rules
- NEVER read files outside your assigned scope.
- NEVER read full files >150 lines; use `grep`/symbol search + surgical line-range reads (`±20 lines`).
- NEVER echo unmodified code in chat. Apply edits directly via diff/patch.
- SUB-AGENTS MUST NOT run `cargo check`, `cargo test`, or `cargo clippy` (prevents `target/` lock contention and token burn).
- Reply format ONLY: `DONE: [file: 1-line summary]` or `BLOCKED: [reason]`. Zero fluff.
