//! The safe side of the C ABI, with a stand-in engine. The C functions themselves are tested in each
//! app that expands `export_c_abi!`, by `c_abi_tests!`.

use std::cell::Cell;

use craft_loki_ffi::{LokiApp, Params, Rendered, SCALE_RANGE, Session, command_state_from, reply};
use serde_json::{Value, json};

thread_local! {
    static PANIC_ON_NEW: Cell<bool> = const { Cell::new(false) };
}

/// A stand-in engine: two commands, one of them disabled, and a page whose size follows the scale.
#[derive(Default)]
struct Fake {
    last_scale: Option<f32>,
    short_bytes: bool,
}

impl LokiApp for Fake {
    fn new_session() -> Self {
        assert!(!PANIC_ON_NEW.with(Cell::get), "engine failed to start");
        Self::default()
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "engine.commands" => Ok(json!([
                {"id": "edit.undo", "enabled": false, "disabled_reason": "Nothing to undo"},
                {"id": "edit.copy", "enabled": false},
                {"id": "file.save", "enabled": true},
                {"enabled": false},
            ])),
            "echo" => Ok(params),
            "boom" => panic!("engine bug"),
            _ => Err(format!("unknown method {method}")),
        }
    }

    fn surface(&mut self) -> Value {
        json!({"kind": "pages", "pages": 1, "current": 0})
    }

    fn render(&mut self, page: u32, scale: f32, _max_pixels: u64) -> Option<Rendered> {
        self.last_scale = Some(scale);
        match page {
            0 => {
                let side = (scale * 10.0).ceil() as u32;
                let len = side as usize * side as usize * 4 - usize::from(self.short_bytes);
                Some(Rendered::new(side, side, 1, vec![0; len]))
            }
            1 => panic!("render bug"),
            _ => None,
        }
    }
}

fn session() -> Box<Session<Fake>> {
    Session::create().unwrap()
}

#[test]
fn methods_reach_the_app_and_its_answers_are_wrapped() {
    let mut s = session();
    let r = s.call("echo", Params::Text(r#"{"a":1}"#));
    assert_eq!(r, json!({"ok": true, "result": {"a": 1}}));
    assert_eq!(s.call("echo", Params::Absent)["result"], json!({}));
    let r = s.call("no.such", Params::Absent);
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().is_some_and(|e| e.contains("no.such")), "{r}");
}

#[test]
fn bad_params_are_errors_that_never_reach_the_app() {
    let mut s = session();
    for params in [Params::Text("not json"), Params::Text(""), Params::NotUtf8] {
        let r = s.call("boom", params);
        assert_eq!(r["ok"], false, "{params:?}: {r}");
        assert!(!r["error"].as_str().unwrap_or_default().contains("panic"), "{params:?} reached the app: {r}");
    }
}

#[test]
fn a_panic_in_the_engine_is_an_error_and_the_session_lives_on() {
    let mut s = session();
    let r = s.call("boom", Params::Absent);
    assert_eq!(r["ok"], false);
    assert_eq!(s.call("echo", Params::Text("[1]"))["result"], json!([1]));
    assert!(s.render(1, 1.0).is_none());
    assert!(s.render(0, 1.0).is_some());
}

#[test]
fn a_session_that_panics_while_starting_is_none() {
    PANIC_ON_NEW.with(|p| p.set(true));
    let made = Session::<Fake>::create();
    PANIC_ON_NEW.with(|p| p.set(false));
    assert!(made.is_none());
}

#[test]
fn command_state_lists_the_disabled_commands_with_a_reason() {
    let mut s = session();
    let r = s.call("loki.commandState", Params::Text("not json"));
    // Params are parsed before dispatch, so a bad one is an error even for a `loki.` method.
    assert_eq!(r["ok"], false);
    let r = s.call("loki.commandState", Params::Absent)["result"].clone();
    let disabled = r["disabled"].as_object().unwrap();
    assert!(disabled.contains_key("edit.undo") && disabled.contains_key("edit.copy"), "{r}");
    assert!(!disabled.contains_key("file.save"), "{r}");
    assert_ne!(disabled["edit.undo"], disabled["edit.copy"], "the engine's own reason is kept");
    assert!(r["on"].as_array().is_some_and(Vec::is_empty), "{r}");
    assert_eq!(command_state_from(&json!({"not": "a list"}))["disabled"], json!({}));
}

#[test]
fn loki_methods_are_answered_without_the_apps_call() {
    let mut s = session();
    assert_eq!(s.call("loki.surface", Params::Absent)["result"]["kind"], "pages");
    assert_eq!(s.call("loki.uiRequests", Params::Absent)["result"], json!([]));
}

#[test]
fn render_scales_are_kept_inside_the_range() {
    let mut s = session();
    for asked in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -3.0, 0.0, 1e9] {
        assert!(s.render(0, asked).is_some(), "{asked}");
        let got = s.app_mut().last_scale.unwrap();
        assert!(got >= SCALE_RANGE.0 && got <= SCALE_RANGE.1, "{asked} reached the app as {got}");
    }
    assert!(s.render(0, 2.0).unwrap().width() > s.render(0, 0.5).unwrap().width());
}

#[test]
fn a_page_whose_bytes_do_not_match_its_size_is_dropped() {
    let mut s = session();
    s.app_mut().short_bytes = true;
    assert!(s.render(0, 1.0).is_none());
    assert!(s.render(7, 1.0).is_none(), "no page, no picture");
}

#[test]
fn a_missing_session_or_method_is_an_error_reply() {
    let mut s = session();
    let text = |c: std::ffi::CString| serde_json::from_str::<Value>(c.to_str().unwrap()).unwrap();
    assert_eq!(text(reply::<Fake>(None, Some("echo"), Params::Absent))["ok"], false);
    assert_eq!(text(reply(Some(&mut s), None, Params::Absent))["ok"], false);
    assert_eq!(text(reply(Some(&mut s), Some("echo"), Params::Text("2")))["result"], 2);
    s.destroy();
}
