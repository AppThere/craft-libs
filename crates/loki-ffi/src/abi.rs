//! The two macros an app's FFI crate expands: the C functions themselves, and the tests they must pass.
//!
//! They hold the C ABI's pointer handling, which needs `unsafe`. This workspace forbids `unsafe`, so the
//! code compiles only where an app expands it, in a crate that allows it.

/// Define the six C functions in the calling crate, over `$app`, which implements
/// [`LokiApp`](crate::LokiApp). Also defines `LokiSession`, the session type behind the pointers.
///
/// ```text
/// struct Inner { /* the engine */ }
/// impl craft_loki_ffi::LokiApp for Inner { /* … */ }
/// craft_loki_ffi::export_c_abi!(Inner);
/// ```
///
/// The calling crate must allow `unsafe` and should be built with `panic = "unwind"`, so panics can
/// be caught at the boundary.
#[macro_export]
macro_rules! export_c_abi {
    ($app:ty) => {
        /// Opaque to C. One per open window.
        pub type LokiSession = $crate::Session<$app>;

        /// Create a session. Free with [`loki_session_free`]. Null on failure.
        #[unsafe(no_mangle)]
        pub extern "C" fn loki_session_new() -> *mut LokiSession {
            $crate::Session::<$app>::create().map_or(::core::ptr::null_mut(), ::std::boxed::Box::into_raw)
        }

        /// Free a session. Null is ignored. The pointer must not be used afterwards.
        ///
        /// # Safety
        /// `s` is null or came from [`loki_session_new`] and has not been freed.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn loki_session_free(s: *mut LokiSession) {
            if s.is_null() {
                return;
            }
            // SAFETY: from `Box::into_raw` in `loki_session_new`, freed once (caller's contract).
            $crate::Session::destroy(unsafe { ::std::boxed::Box::from_raw(s) });
        }

        /// Call a control-protocol method (`engine.execute`, `engine.commands`, …) or a `loki.*` method.
        /// `params_json` may be null for `{}`. Returns a JSON string to free with [`loki_string_free`];
        /// null only if allocation failed.
        ///
        /// # Safety
        /// `s` came from [`loki_session_new`] and is not used concurrently; `method` and `params_json`
        /// are null or NUL-terminated.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn loki_call(
            s: *mut LokiSession,
            method: *const ::core::ffi::c_char,
            params_json: *const ::core::ffi::c_char,
        ) -> *mut ::core::ffi::c_char {
            // SAFETY: `s` is null or a live session not used elsewhere (caller's contract).
            let session = unsafe { s.as_mut() };
            let method = if method.is_null() {
                None
            } else {
                // SAFETY: non-null and NUL-terminated (caller's contract).
                unsafe { ::core::ffi::CStr::from_ptr(method) }.to_str().ok()
            };
            let params = if params_json.is_null() {
                $crate::Params::Absent
            } else {
                // SAFETY: non-null and NUL-terminated (caller's contract).
                match unsafe { ::core::ffi::CStr::from_ptr(params_json) }.to_str() {
                    Ok(t) => $crate::Params::Text(t),
                    Err(_) => $crate::Params::NotUtf8,
                }
            };
            $crate::reply(session, method, params).into_raw()
        }

        /// Free a string returned by [`loki_call`]. Null is ignored.
        ///
        /// # Safety
        /// `p` is null or came from [`loki_call`] and has not been freed.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn loki_string_free(p: *mut ::core::ffi::c_char) {
            if !p.is_null() {
                // SAFETY: from `CString::into_raw` in `loki_call`, freed once.
                drop(unsafe { ::std::ffi::CString::from_raw(p) });
            }
        }

        /// Render page `page` (0-based) at `scale` pixels per document unit as straight-alpha RGBA8.
        /// On success returns the buffer and sets `*width`, `*height`, `*pages` (how many there are);
        /// the buffer is `width * height * 4` bytes, freed with [`loki_buffer_free`]. Null on any
        /// failure, or when the app has nothing to render as pixels.
        ///
        /// # Safety
        /// `s` is as for [`loki_call`]; `width`, `height`, `pages` are null or writable.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn loki_render_page(
            s: *mut LokiSession,
            page: u32,
            scale: f32,
            width: *mut u32,
            height: *mut u32,
            pages: *mut u32,
        ) -> *mut u8 {
            // SAFETY: `s` is null or a live session not used elsewhere (caller's contract).
            let Some(session) = (unsafe { s.as_mut() }) else { return ::core::ptr::null_mut() };
            let Some(img) = session.render(page, scale) else { return ::core::ptr::null_mut() };
            // SAFETY: each out-pointer is null or writable (caller's contract).
            unsafe {
                if let Some(r) = width.as_mut() {
                    *r = img.width();
                }
                if let Some(r) = height.as_mut() {
                    *r = img.height();
                }
                if let Some(r) = pages.as_mut() {
                    *r = img.pages();
                }
            }
            ::std::boxed::Box::into_raw(img.into_pixels()).cast::<u8>()
        }

        /// Free a buffer from [`loki_render_page`]; `len` is `width * height * 4`. Null is ignored.
        ///
        /// # Safety
        /// `p`/`len` are exactly what [`loki_render_page`] returned, and not yet freed.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn loki_buffer_free(p: *mut u8, len: usize) {
            if !p.is_null() {
                // SAFETY: a boxed slice of exactly `len` bytes made in `loki_render_page`.
                drop(unsafe { ::std::boxed::Box::from_raw(::core::ptr::slice_from_raw_parts_mut(p, len)) });
            }
        }
    };
}

/// The tests every app's C ABI must pass, against the functions [`export_c_abi!`] defined. Expand it
/// in a `#[cfg(test)]` module that can see them (`use super::*;`). It also defines
/// `call(session, method, params) -> Value`, for the app's own tests.
///
/// The command fixture test keeps `$app_src/{jvmTest,jvmMain}/resources/engine-commands.json`
/// (relative to the crate's manifest; `"../app/src"` when left out) equal to `engine.commands`;
/// `LOKI_UPDATE_FIXTURES=1` rewrites them.
#[macro_export]
macro_rules! c_abi_tests {
    () => {
        $crate::c_abi_tests!("../app/src");
    };
    ($app_src:literal) => {
        use $crate::__private::serde_json::{self, Value, json};

        pub(crate) fn call(s: *mut LokiSession, method: &str, params: Option<&str>) -> Value {
            let m = ::std::ffi::CString::new(method).unwrap();
            let p = params.map(|p| ::std::ffi::CString::new(p).unwrap());
            // SAFETY: valid session and NUL-terminated strings.
            let out = unsafe { loki_call(s, m.as_ptr(), p.as_ref().map_or(::core::ptr::null(), |p| p.as_ptr())) };
            assert!(!out.is_null());
            // SAFETY: just returned by `loki_call`.
            let v = serde_json::from_str(unsafe { ::core::ffi::CStr::from_ptr(out) }.to_str().unwrap()).unwrap();
            // SAFETY: from `loki_call`, freed once.
            unsafe { loki_string_free(out) };
            v
        }

        #[test]
        fn commands_are_listed_with_the_fields_the_kit_reads() {
            let s = loki_session_new();
            let r = call(s, "engine.commands", None);
            assert_eq!(r["ok"], true, "{r}");
            let list = r["result"].as_array().unwrap();
            assert!(list.len() > 100, "only {} commands", list.len());
            for c in list {
                assert!(c["id"].is_string() && c["label"].is_string() && c["params"].is_string(), "{c}");
                assert!(c.get("menu").is_some() || c.get("location").is_some(), "{c}");
            }
            // SAFETY: from `loki_session_new`, freed once.
            unsafe { loki_session_free(s) };
        }

        #[test]
        fn hostile_arguments_are_errors_not_crashes() {
            let s = loki_session_new();
            assert!(!s.is_null());
            assert_eq!(call(s, "engine.execute", Some("not json"))["ok"], false);
            assert_eq!(call(s, "engine.execute", Some(r#"{"command":"no.such.command"}"#))["ok"], false);
            assert_eq!(call(s, "engine.execute", Some(r#"{"command":42,"params":[1,2]}"#))["ok"], false);
            assert_eq!(call(s, "no.such.method", None)["ok"], false);
            let not_utf8 = [0xff_u8, 0xfe, 0];
            // SAFETY: null arguments, and a NUL-terminated string that is not UTF-8, are part of the contract.
            unsafe {
                let out = loki_call(s, not_utf8.as_ptr().cast(), ::core::ptr::null());
                assert!(!out.is_null());
                loki_string_free(out);
                let m = c"engine.execute";
                let out = loki_call(s, m.as_ptr(), not_utf8.as_ptr().cast());
                assert!(!out.is_null());
                loki_string_free(out);
                let out = loki_call(::core::ptr::null_mut(), ::core::ptr::null(), ::core::ptr::null());
                assert!(!out.is_null());
                loki_string_free(out);
                let null = ::core::ptr::null_mut();
                assert!(loki_render_page(s, u32::MAX, f32::NAN, null, null, null).is_null());
                assert!(loki_render_page(::core::ptr::null_mut(), 0, 1.0, null, null, null).is_null());
                loki_session_free(::core::ptr::null_mut());
                loki_buffer_free(::core::ptr::null_mut(), 0);
                loki_string_free(::core::ptr::null_mut());
                loki_session_free(s);
            }
        }

        #[test]
        fn command_state_has_the_shape_the_kit_reads() {
            let s = loki_session_new();
            let r = call(s, "loki.commandState", None);
            assert_eq!(r["ok"], true, "{r}");
            assert!(r["result"]["disabled"].is_object() && r["result"]["on"].is_array(), "{r}");
            assert!(call(s, "loki.uiRequests", None)["result"].is_array());
            assert_eq!(call(s, "loki.uiRequests", None)["result"], json!([]));
            // SAFETY: from `loki_session_new`, freed once.
            unsafe { loki_session_free(s) };
        }

        #[test]
        fn the_surface_renders_when_there_is_one() {
            let s = loki_session_new();
            let info = call(s, "loki.surface", None)["result"].clone();
            let pages = info["pages"].as_u64().unwrap_or(0);
            let (mut w, mut h, mut n) = (0, 0, 0);
            // SAFETY: valid session and out-pointers.
            let px = unsafe { loki_render_page(s, 0, 0.5, &mut w, &mut h, &mut n) };
            if pages == 0 || info["kind"] == "cells" {
                assert!(px.is_null(), "{info}");
            } else {
                assert!(!px.is_null() && w > 0 && h > 0 && u64::from(n) == pages, "{info}");
                // SAFETY: the buffer and its length as `loki_render_page` returned them.
                unsafe { loki_buffer_free(px, w as usize * h as usize * 4) };
                // Past the last page: no picture, no crash.
                // SAFETY: valid session and out-pointers.
                assert!(unsafe { loki_render_page(s, n, 1.0, &mut w, &mut h, &mut n) }.is_null());
            }
            // SAFETY: from `loki_session_new`, freed once.
            unsafe { loki_session_free(s) };
        }

        /// The engine's command list as the Kotlin tests read it (`jvmTest/resources`), and the copy
        /// the desktop app opens with when the native library is missing (`jvmMain/resources`). The
        /// coverage test checks every command is reachable against it, so it must follow the engine.
        #[test]
        fn kotlin_command_fixture_follows_the_engine() {
            let s = loki_session_new();
            let cmds = call(s, "engine.commands", None)["result"].clone();
            // SAFETY: from `loki_session_new`, freed once.
            unsafe { loki_session_free(s) };
            let lines: Vec<String> = cmds.as_array().into_iter().flatten().map(|c| serde_json::to_string(c).unwrap()).collect();
            let now = format!("[\n{}\n]\n", lines.join(",\n"));
            let root = ::std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join($app_src);
            for dir in ["jvmTest", "jvmMain"] {
                let path = root.join(dir).join("resources/engine-commands.json");
                if ::std::env::var_os("LOKI_UPDATE_FIXTURES").is_some() {
                    ::std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    ::std::fs::write(&path, &now).unwrap();
                }
                let saved = ::std::fs::read_to_string(&path).unwrap_or_default();
                assert!(
                    saved == now,
                    "engine.commands changed: run `LOKI_UPDATE_FIXTURES=1 cargo test -p {} kotlin_command_fixture`, then `gradle :app:jvmTest`",
                    env!("CARGO_PKG_NAME")
                );
            }
        }
    };
}
