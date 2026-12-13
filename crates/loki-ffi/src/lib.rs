//! The C ABI that the Loki Kotlin Multiplatform front ends call, over any Craft engine.
//!
//! Every Loki front end reaches its engine through the same six C functions:
//!
//! * `loki_session_new` / `loki_session_free`: an in-process editing session.
//! * `loki_call`: `method` + JSON `params` in, `{"ok":true,"result":…}` or `{"ok":false,"error":"…"}`
//!   out (free with `loki_string_free`).
//! * `loki_render_page`: one page of the surface as straight-alpha RGBA8 (free with `loki_buffer_free`).
//!
//! Front-end-only methods, prefixed `loki.`, are answered here:
//!
//! * `loki.commandState`: `{"disabled": {id: reason}, "on": []}`, from the engine's own enabled checks
//!   ([`LokiApp::command_state`]).
//! * `loki.uiRequests`: what commands asked the front end to do since the last call; reading clears.
//! * `loki.surface`: `{"kind", "pages", "current"}`: what `loki_render_page` draws.
//!
//! An app implements [`LokiApp`] for its session and expands [`export_c_abi!`] once in its FFI crate,
//! which defines the six functions there. This crate holds no `unsafe`: the pointer handling is in the
//! macro, so it compiles in the app's crate, and everything behind it ([`Session`]) is safe Rust.
//! [`c_abi_tests!`] expands the tests every app's C ABI must pass, against the functions it exported.
//!
//! Never crash: every entry point catches panics and reports them as errors; null and non-UTF-8
//! arguments are errors, not undefined behaviour.

use std::ffi::CString;
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde_json::{Map, Value, json};

/// What the macros name, so an app needs no dependency of its own for them.
#[doc(hidden)]
pub mod __private {
    pub use serde_json;
}

/// Largest bitmap a render returns (width × height, pixels): 8192² ≈ 256 MiB of RGBA.
pub const MAX_PIXELS: u64 = 8192 * 8192;

/// What a render may be asked for: page scales outside this range are clamped to it.
pub const SCALE_RANGE: (f32, f32) = (0.01, 16.0);

/// An app's own part of the C ABI: how its session is made and how methods reach its engine.
pub trait LokiApp: Sized {
    /// A new session. Called inside `catch_unwind`; a panic makes `loki_session_new` return null.
    fn new_session() -> Self;

    /// A control-protocol method (`engine.execute`, `engine.commands`, …) or an app-specific
    /// method. `loki.commandState`, `loki.uiRequests` and `loki.surface` never reach it.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;

    /// `loki.surface`: `{"kind", "pages", "current"}`, what [`LokiApp::render`] draws.
    fn surface(&mut self) -> Value;

    /// `loki.uiRequests`: what commands asked the front end to do since the last call. Reading
    /// clears them. Nothing, unless the app queues requests.
    fn ui_requests(&mut self) -> Value {
        json!([])
    }

    /// Page `page` (0-based) at `scale` pixels per document unit, no larger than `max_pixels`
    /// (width × height). `None` when there is nothing to draw as pixels. `scale` is finite and
    /// inside [`SCALE_RANGE`].
    fn render(&mut self, page: u32, scale: f32, max_pixels: u64) -> Option<Rendered> {
        let _ = (page, scale, max_pixels);
        None
    }

    /// `loki.commandState`. By default, from `engine.commands`, whose entries carry `enabled` and
    /// `disabled_reason` in every Craft engine; which toggles are `on` needs the app's own tables, so
    /// the default leaves it empty.
    fn command_state(&mut self) -> Result<Value, String> {
        let list = self.call("engine.commands", json!({}))?;
        Ok(command_state_from(&list))
    }
}

/// `{"disabled": {id: reason}, "on": []}` from an `engine.commands` listing.
pub fn command_state_from(commands: &Value) -> Value {
    let mut disabled = Map::new();
    for c in commands.as_array().into_iter().flatten() {
        let Some(id) = c.get("id").and_then(Value::as_str) else { continue };
        if c.get("enabled").and_then(Value::as_bool) == Some(false) {
            let why = c.get("disabled_reason").or_else(|| c.get("disabledReason")).and_then(Value::as_str).unwrap_or("not available now");
            disabled.insert(id.to_string(), json!(why));
        }
    }
    json!({"disabled": disabled, "on": []})
}

/// A rendered page: straight-alpha RGBA8, and how many pages there are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    width: u32,
    height: u32,
    pages: u32,
    rgba: Vec<u8>,
}

impl Rendered {
    /// A page of `width` × `height` pixels out of `pages`. `rgba` holds `width * height * 4` bytes;
    /// a page whose bytes do not match its size is dropped before it reaches the front end.
    pub fn new(width: u32, height: u32, pages: u32, rgba: Vec<u8>) -> Self {
        Self { width, height, pages, rgba }
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// How many pages the surface has.
    pub fn pages(&self) -> u32 {
        self.pages
    }

    /// The pixels, `width * height * 4` bytes, as a boxed slice the C side frees with
    /// `loki_buffer_free(ptr, len)`.
    pub fn into_pixels(self) -> Box<[u8]> {
        self.rgba.into_boxed_slice()
    }

    fn is_whole(&self) -> bool {
        let expected = u64::from(self.width) * u64::from(self.height) * 4;
        expected <= MAX_PIXELS * 4 && self.rgba.len() as u64 == expected
    }
}

/// The `params_json` argument of `loki_call`, as the C side passed it.
#[derive(Debug, Clone, Copy)]
pub enum Params<'a> {
    /// A null pointer: `{}`.
    Absent,
    /// Not UTF-8.
    NotUtf8,
    /// JSON text, not yet parsed.
    Text(&'a str),
}

/// One open window's session, opaque to C.
pub struct Session<A> {
    app: A,
}

impl<A: LokiApp> Session<A> {
    /// A new session, or `None` if making it panicked.
    pub fn create() -> Option<Box<Self>> {
        catch_unwind(|| Box::new(Self { app: A::new_session() })).ok()
    }

    /// Drop a session, catching a panic in the app's `Drop`.
    pub fn destroy(self: Box<Self>) {
        drop(catch_unwind(AssertUnwindSafe(move || drop(self))));
    }

    /// The app's own session.
    pub fn app_mut(&mut self) -> &mut A {
        &mut self.app
    }

    /// Answer `method`: `{"ok":true,"result":…}` or `{"ok":false,"error":"…"}`.
    pub fn call(&mut self, method: &str, params: Params<'_>) -> Value {
        let params = match params {
            Params::Absent => json!({}),
            Params::NotUtf8 => return error("params are not UTF-8"),
            Params::Text(t) => match serde_json::from_str::<Value>(t) {
                Ok(v) => v,
                Err(e) => return error(format!("bad params JSON: {e}")),
            },
        };
        let app = &mut self.app;
        let out = catch_unwind(AssertUnwindSafe(|| match method {
            "loki.commandState" => app.command_state(),
            "loki.uiRequests" => Ok(app.ui_requests()),
            "loki.surface" => Ok(app.surface()),
            _ => app.call(method, params),
        }));
        match out {
            Ok(Ok(result)) => json!({"ok": true, "result": result}),
            Ok(Err(e)) => error(e),
            Err(_) => error("internal error (panic caught)"),
        }
    }

    /// Page `page` at `scale`, or `None` when there is nothing to draw, the app panicked, or the
    /// app's bytes do not match its size. A scale that is not finite is taken as 1; others are
    /// clamped to [`SCALE_RANGE`].
    pub fn render(&mut self, page: u32, scale: f32) -> Option<Rendered> {
        let scale = if scale.is_finite() { scale.clamp(SCALE_RANGE.0, SCALE_RANGE.1) } else { 1.0 };
        let app = &mut self.app;
        catch_unwind(AssertUnwindSafe(|| app.render(page, scale, MAX_PIXELS))).ok().flatten().filter(Rendered::is_whole)
    }
}

/// `{"ok":false,"error":msg}`.
pub fn error(msg: impl Into<String>) -> Value {
    json!({"ok": false, "error": msg.into()})
}

/// What `loki_call` returns for `session` and `method`, as a C string: an error when either is
/// missing (a null pointer, or a method that is not UTF-8).
pub fn reply<A: LokiApp>(session: Option<&mut Session<A>>, method: Option<&str>, params: Params<'_>) -> CString {
    let v = match (session, method) {
        (Some(s), Some(m)) => s.call(m, params),
        _ => error("null session or method"),
    };
    to_c_string(&v)
}

/// JSON text never contains NUL, but fall back to a fixed error rather than panic.
fn to_c_string(v: &Value) -> CString {
    CString::new(v.to_string()).unwrap_or_else(|_| CString::from(c"{\"ok\":false,\"error\":\"reply contained NUL\"}"))
}

mod abi;
