# mlua 0.12.2, patched for roblox-editor

Vendored from crates.io (`mlua` 0.12.2, MIT; `LICENSE` is upstream's
licence). Used through `[patch.crates-io]` in the root `Cargo.toml`.
Upstream's examples, tests and benches are left out of the copy.

Change, in `src/state.rs` and marked `roblox-editor:`:

- `Lua::with_current_state(state, f)` (unsafe, `#[doc(hidden)]`): runs `f`
  with the Lua's current thread set to `state`, then restores it, as mlua
  does around its own callbacks.

Why: roblox-editor's direct Instance bridge (`src/runtime_routes.rs`) answers
`__index` / `__newindex` / `__namecall` from raw C functions instead of
mlua callbacks. The Rust code it calls must see the Lua thread that made
the call (`current_thread`, `inspect_stack`, and any API call it makes),
which only mlua can set.

Change, in `src/chunk.rs` and `src/state/raw.rs`:

- A chunk is text unless `set_mode(ChunkMode::Binary)` says otherwise.
  Upstream detects bytecode by its first bytes and loads it as such.

Why: script sources come from places, models, network peers and other
scripts, and Luau's loader trusts the instructions in a chunk: hand-made
bytecode in a `Source` corrupts the process's memory. It now fails to load
as a syntax error does. Bytecode the engine made or ships itself is loaded
with `ChunkMode::Binary`. Keep this when updating mlua
(`runtime::tests::a_source_holding_bytecode_does_not_load`).
`../mlua-sys/src/luau/compat.rs` puts the script's name before that error,
as `luau_load` does with its own.

Change, in `src/chunk.rs`:

- `Compiler::set_memo(BytecodeMemo)`: every VM given a clone of the compiler
  shares the bytecode of the sources it has compiled, up to a byte limit.

Why: each client, server and Actor VM loads the same library sources, and
compiling them again was a large part of starting one.
