# Craft Loki FFI

`craft-loki-ffi` is the C ABI that the Loki Kotlin Multiplatform front ends call, over any Craft
engine. Each app had the same `ffi/src/lib.rs`; this crate is that file once, with the app's part
behind the `LokiApp` trait.

## The six functions

- `loki_session_new` / `loki_session_free`: an in-process editing session, one per window.
- `loki_call(session, method, params_json)`: a control-protocol method (`engine.execute`,
  `engine.commands`, …) or a `loki.*` method, answered as `{"ok":true,"result":…}` or
  `{"ok":false,"error":"…"}`. Free the answer with `loki_string_free`.
- `loki_render_page(session, page, scale, &width, &height, &pages)`: one page as straight-alpha
  RGBA8, at most 8192² pixels. Free it with `loki_buffer_free(ptr, width * height * 4)`.

`loki.commandState`, `loki.uiRequests` and `loki.surface` are the front end's own methods.
`loki.commandState` comes from the engine's `engine.commands` listing unless the app overrides
`LokiApp::command_state`.

Every function catches panics at the boundary. A null or non-UTF-8 argument, bad JSON, an unknown
method and a page whose bytes do not match its size are errors or null, never a crash.

## Using it from an app

```rust
struct Inner { /* the engine */ }

impl craft_loki_ffi::LokiApp for Inner {
    fn new_session() -> Self { /* … */ }
    fn call(&mut self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> { /* … */ }
    fn surface(&mut self) -> serde_json::Value { /* … */ }
    // `render`, `ui_requests` and `command_state` have defaults.
}

craft_loki_ffi::export_c_abi!(Inner);

#[cfg(test)]
mod tests {
    use super::*;
    craft_loki_ffi::c_abi_tests!();
}
```

`export_c_abi!` defines the six functions in the app's FFI crate, so that crate must allow
`unsafe` (this workspace forbids it, and this crate holds none). Build it with `panic = "unwind"`.

`c_abi_tests!` adds the tests every app must pass: the command listing has the fields the kit
reads, hostile arguments are errors, `loki.commandState` has its shape, the surface renders when it
says it has pages, and the Kotlin command fixture
(`../app/src/{jvmTest,jvmMain}/resources/engine-commands.json`, or the path given) follows
`engine.commands`. `LOKI_UPDATE_FIXTURES=1` rewrites the fixture. It also defines
`call(session, method, params)`, for the app's own tests.
