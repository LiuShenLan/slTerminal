//! 协议、上下文与事件排序回归。
use super::ordering::AiHookEventGate;
use super::payload::RAW_CONTEXT_MAX_BYTES;

use super::{AiHookKind, GateVerdict};

use super::parse_envelope;

/// 线协议头字面量与 helper 侧(slterm_hook crate `envelope`,其
/// `kimi_reads_stdin_and_signs_its_own_envelope` 用例钉同一字面量)互钉:
/// 一侧改动,另一侧必红。
#[test]
fn wire_header_literal_matches_the_helper_side() {
    let raw = b"slterm-hook/1 source=claude pane=3\n{\"hook_event_name\":\"Stop\"}";
    let event = parse_envelope(raw).unwrap();
    assert_eq!(event.kind, AiHookKind::TurnDone);
    assert_eq!(event.pane, Some(3));
    assert!(parse_envelope(b"slterm-hook/2 source=claude pane=3\n{}").is_none());
    assert!(parse_envelope(b"source=claude\n{}").is_none());
}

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
fn pending_and_unknown_background_work_prevent_premature_completion() {
    let payload = serde_json::json!({
        "hook_event_name": "Stop",
        "background_tasks": { "entries": [
            { "type": "local_bash", "status": "pending" },
            { "type": "future_task", "status": "waiting_for_resource" },
            { "type": "monitor" },
            { "type": "subagent", "status": "COMPLETED" }
        ] }
    });
    let raw = format!("slterm-hook/1 source=claude pane=3\n{payload}");
    let event = parse_envelope(raw.as_bytes()).unwrap();
    assert_eq!(event.kind, AiHookKind::TurnDone);
    assert_eq!(event.active_background_tasks(), 3);
    assert_eq!(event.background_tasks.unwrap().total, 4);
}

#[test]
fn distinct_original_answers_are_not_swallowed_by_preview_deduplication() {
    for provider in ["claude", "codex"] {
        let mut gate = AiHookEventGate::default();
        for ending in ["first", "second"] {
            let answer = format!("{}{ending}", "shared preview ".repeat(500));
            let payload = if provider == "claude" {
                serde_json::json!({"hook_event_name": "Stop", "session_id": "session", "last_assistant_message": answer})
            } else {
                serde_json::json!({"type": "agent-turn-complete", "thread-id": "session", "last-assistant-message": answer})
            };
            let raw = format!("slterm-hook/1 source={provider} pane=3\n{payload}");
            let event = parse_envelope(raw.as_bytes()).unwrap();
            assert!(gate.accept(&event, 3));
        }
    }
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

#[test]
fn event_gate_keeps_sessions_isolated_and_session_end_terminal() {
    let mut gate = AiHookEventGate::default();
    let ended = parse_envelope(
        b"slterm-hook/1 source=pi pane=7\n{\"kind\":\"session-end\",\"session_id\":\"old\",\"bridge_sequence\":5}",
    )
    .unwrap();
    assert!(gate.accept(&ended, 7));

    let revive = parse_envelope(
        b"slterm-hook/1 source=pi pane=7\n{\"kind\":\"prompt\",\"session_id\":\"old\",\"bridge_sequence\":6}",
    )
    .unwrap();
    assert!(!gate.accept(&revive, 7));

    let new_session = parse_envelope(
        b"slterm-hook/1 source=pi pane=7\n{\"kind\":\"prompt\",\"session_id\":\"new\",\"bridge_sequence\":1}",
    )
    .unwrap();
    assert!(gate.accept(&new_session, 7));
}

#[test]
fn blocked_can_resume_but_unordered_done_cannot_regress() {
    let mut gate = AiHookEventGate::default();
    let attention = parse_envelope(
        b"slterm-hook/1 source=claude pane=4\n{\"hook_event_name\":\"PermissionRequest\",\"session_id\":\"s\",\"tool_name\":\"Bash\"}",
    )
    .unwrap();
    let tool = parse_envelope(
        b"slterm-hook/1 source=claude pane=4\n{\"hook_event_name\":\"PostToolUse\",\"session_id\":\"s\"}",
    )
    .unwrap();
    let done = parse_envelope(
        b"slterm-hook/1 source=claude pane=4\n{\"hook_event_name\":\"Stop\",\"session_id\":\"s\"}",
    )
    .unwrap();

    assert!(gate.accept(&attention, 4));
    assert!(
        gate.accept(&tool, 4),
        "permission continuation must resume working"
    );
    assert!(gate.accept(&done, 4));
    assert!(
        !gate.accept(&tool, 4),
        "late unordered tool event must not overwrite Done"
    );
}

/// 流上限 512,LRU 按 received_sequence 驱逐最旧:被驱逐的流重新抵达时
/// 视作新流(旧的 Ended 状态随之蒸发)。
#[test]
fn the_gate_evicts_the_oldest_stream_beyond_its_capacity() {
    let event = |session: &str, kind: &str| {
        let raw = format!(
            "slterm-hook/1 source=pi pane=3\n{{\"kind\":\"{kind}\",\"session_id\":\"{session}\"}}"
        );
        parse_envelope(raw.as_bytes()).unwrap()
    };
    let mut gate = AiHookEventGate::default();
    // 第 0 条流直接进入 Ended;随后灌满整张表(512),再触发一次驱逐。
    assert_eq!(
        gate.verdict(&event("stream-0", "session-end"), 3),
        GateVerdict::Accepted
    );
    for index in 1..=512 {
        assert_eq!(
            gate.verdict(&event(&format!("stream-{index}"), "prompt"), 3),
            GateVerdict::Accepted
        );
    }
    // 表满后的新流驱逐最旧(stream-0)。它的 Ended 状态随之消失:同流再来
    // 一条非 SessionStart 事件不再吃 AfterSessionEnd。
    assert_eq!(
        gate.verdict(&event("stream-513", "prompt"), 3),
        GateVerdict::Accepted
    );
    assert_eq!(
        gate.verdict(&event("stream-0", "prompt"), 3),
        GateVerdict::Accepted
    );
}

#[test]
fn late_pi_event_cannot_restore_the_previous_native_session_after_a_switch() {
    let event = |id: &str, sequence: u64| {
        let body = serde_json::json!({"kind":"session-start", "session_id":id,
            "bridge_instance":"same-process", "bridge_sequence":sequence});
        parse_envelope(format!("slterm-hook/1 source=pi pane=7\n{body}").as_bytes()).unwrap()
    };
    let mut gate = AiHookEventGate::default();
    assert!(gate.accept(&event("first", 1), 7));
    assert!(gate.accept(&event("second", 3), 7));
    assert_eq!(
        gate.verdict(&event("first", 2), 7),
        GateVerdict::StaleSequence
    );
    let mut next_process = event("third", 1);
    next_process.bridge_instance = Some("next-process".into());
    assert!(gate.accept(&next_process, 7));
}

#[test]
fn kimi_events_map_to_the_shared_lifecycle() {
    // Stop 是回合终态,且必须带上 kimi 的 session_id 供冷恢复使用。
    let raw = b"slterm-hook/1 source=kimi pane=3\n{\"hook_event_name\":\"Stop\",\"session_id\":\"kimi-session-1\",\"session_title\":\"fix bug\",\"client_type\":\"kimi_code_cli\",\"cwd\":\"D:/work\"}";
    let event = parse_envelope(raw).unwrap();
    assert_eq!(event.kind, AiHookKind::TurnDone);
    assert_eq!(event.session_id.as_deref(), Some("kimi-session-1"));

    // Interrupt(用户按 Esc 代替 Stop 触发)与 StopFailure(出错结束)同样
    // 是回合终态:漏掉任何一个,pane 都会永远卡在 Working。
    for name in ["Interrupt", "StopFailure"] {
        let raw = format!("slterm-hook/1 source=kimi pane=3\n{{\"hook_event_name\":\"{name}\"}}");
        let event = parse_envelope(raw.as_bytes()).unwrap();
        assert_eq!(event.kind, AiHookKind::TurnDone, "{name} must end the turn");
    }

    for (name, expected) in [
        ("SessionStart", AiHookKind::SessionStart),
        ("UserPromptSubmit", AiHookKind::PromptSubmit),
        ("PermissionResult", AiHookKind::ToolComplete),
        ("SessionEnd", AiHookKind::SessionEnd),
    ] {
        let raw = format!("slterm-hook/1 source=kimi pane=3\n{{\"hook_event_name\":\"{name}\"}}");
        let event = parse_envelope(raw.as_bytes()).unwrap();
        assert_eq!(event.kind, expected, "{name}");
    }

    // PermissionRequest 是「现在需要用户」:工具名经通用字段表提取,cwd
    // 进入 attention 上下文供通知摘要定位。
    let raw = b"slterm-hook/1 source=kimi pane=9\n{\"hook_event_name\":\"PermissionRequest\",\"session_id\":\"s\",\"tool_name\":\"Bash\",\"cwd\":\"D:/work/kimi\"}";
    let event = parse_envelope(raw).unwrap();
    assert_eq!(event.kind, AiHookKind::NeedsAttention);
    let context = event.attention.as_ref().unwrap();
    assert_eq!(context.permission_or_tool.as_deref(), Some("Bash"));
    assert_eq!(context.cwd.as_deref(), Some("D:/work/kimi"));
    assert_eq!(context.pane_id, Some(9));
}

/// PermissionResult 与 claude PostToolUse 同角色:权限答复后把 Blocked
/// 拉回 Working,而不是等整个回合结束。
#[test]
fn kimi_permission_result_resumes_a_blocked_stream() {
    let mut gate = AiHookEventGate::default();
    let event = |name: &str| {
        let raw = format!(
            "slterm-hook/1 source=kimi pane=4\n{{\"hook_event_name\":\"{name}\",\"session_id\":\"s\"}}"
        );
        parse_envelope(raw.as_bytes()).unwrap()
    };
    assert!(gate.accept(&event("PermissionRequest"), 4));
    assert!(
        gate.accept(&event("PermissionResult"), 4),
        "Blocked must resume working"
    );
    assert!(gate.accept(&event("Stop"), 4));
}
