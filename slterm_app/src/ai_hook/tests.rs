//! 协议、上下文与事件排序回归。
use super::ordering::AiHookEventGate;
use super::payload::RAW_CONTEXT_MAX_BYTES;

use super::AiHookKind;

use super::parse_envelope;

#[test]
fn envelope_header_rejects_duplicate_unknown_and_injected_fields() {
    let payload = r#"{"hook_event_name":"Stop"}"#;
    for header in [
        "slterm-hook/1 source=claude pane=3 source=codex",
        "slterm-hook/1 source=claude pane=3 pane=4",
        "slterm-hook/1 source=claude pane=3 codex_hooks=full",
        "slterm-hook/1 source=claude pane=3 event=prompt",
        "slterm-hook/1 source=claude pane=3 extra=1",
        "slterm-hook/1 source=claude pane=3x",
        "slterm-hook/1 source=claude pane=-1",
        "slterm-hook/1 source=claude codex_hooks=full",
        "slterm-hook/1 source=claude event=prompt",
        "slterm-hook/1 source=cursor event=bogus",
        "slterm-hook/1 source=claude pane=3  source=claude",
        "slterm-hook/1 source=",
    ] {
        let wire = format!("{header}\n{payload}");
        assert!(
            parse_envelope(wire.as_bytes()).is_none(),
            "非法头必须拒绝: {header:?}"
        );
    }
    let no_pane = format!("slterm-hook/1 source=claude\n{payload}");
    assert!(parse_envelope(no_pane.as_bytes()).is_some());
    let empty_pane = format!("slterm-hook/1 source=claude pane=\n{payload}");
    let event = parse_envelope(empty_pane.as_bytes()).unwrap();
    assert_eq!(event.pane, None);
}

#[test]
fn permission_context_is_structured_bounded_and_redacted() {
    let oversized = "x".repeat(RAW_CONTEXT_MAX_BYTES * 2);
    let payload = serde_json::json!({
        "session_id": "claude-session",
        "hook_event_name": "PermissionRequest",
        "cwd": "D:/work/slterm",
        "tool_name": "Write",
        "message": "Allow writing ai_hook.rs?",
        "selection": "selected source",
        "api_key": "sk-test-placeholder",
        "tool_input": { "content": oversized }
    });
    let raw = format!("slterm-hook/1 source=claude pane=9\n{payload}");
    let event = parse_envelope(raw.as_bytes()).unwrap();
    let context = event.attention.as_ref().unwrap();

    assert_eq!(event.kind, AiHookKind::NeedsAttention);
    assert_eq!(context.pane_id, Some(9));
    assert_eq!(context.cwd.as_deref(), Some("D:/work/slterm"));
    assert_eq!(context.permission_or_tool.as_deref(), Some("Write"));
    assert_eq!(context.selection.as_deref(), Some("selected source"));
    let sanitized = context.raw_context.as_deref().unwrap();
    assert!(sanitized.contains("[redacted]"));
    assert!(!sanitized.contains("sk-test-placeholder"));
    assert!(sanitized.len() <= RAW_CONTEXT_MAX_BYTES);
    let summary = context.summary_for_pane(9);
    assert!(summary.contains("Pane 9"));
    assert!(summary.contains("Write"));
    assert!(!summary.contains("selected source"));
}

#[test]
fn event_gate_rejects_duplicates_and_out_of_order_provider_events() {
    let mut gate = AiHookEventGate::default();
    let done = parse_envelope(
        b"slterm-hook/1 source=pi pane=3\n{\"kind\":\"done\",\"session_id\":\"s\",\"bridge_sequence\":3,\"event_id\":\"s:3\"}",
    )
    .unwrap();
    assert!(gate.accept(&done, 3));
    assert!(!gate.accept(&done, 3), "same event id must be idempotent");

    let next_done = parse_envelope(
        b"slterm-hook/1 source=pi pane=3\n{\"kind\":\"done\",\"session_id\":\"s\",\"bridge_sequence\":4,\"event_id\":\"s:4\"}",
    )
    .unwrap();
    assert!(
        gate.accept(&next_done, 3),
        "a newer sequence must not be swallowed by the short duplicate window"
    );

    let late_prompt = parse_envelope(
        b"slterm-hook/1 source=pi pane=3\n{\"kind\":\"prompt\",\"session_id\":\"s\",\"bridge_sequence\":2,\"event_id\":\"s:2\"}",
    )
    .unwrap();
    assert!(!gate.accept(&late_prompt, 3));
}
