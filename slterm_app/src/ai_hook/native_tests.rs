//! native hooks(codex native / cursor / copilot / grok)与结果元数据回归。
//!
//! 迁移裁剪:上游本文件中经 `crate::notify::Notification` 断言通知形态的
//! 部分整体归通知漏斗回补——本模块只钉解析与仲裁语义;通知
//! 形态的消费点尚不存在,此处不留半套断言。
use super::*;
use crate::ai_agents::{AgentStatus, AgentStatusSource};
use lifecycle::AgentActivity;
use serde_json::{Value, json};

#[test]
fn non_successful_turns_are_classified_from_result_metadata() {
    // 通知形态断言(失败 vs 静默)归通知漏斗;此处只钉 AiTurnOutcome 分类。
    for (reason, expected) in [
        ("error", AiTurnOutcome::Failed),
        ("aborted", AiTurnOutcome::Cancelled),
        ("length", AiTurnOutcome::Incomplete),
        ("stop", AiTurnOutcome::Succeeded),
        // 宿主收尾的回合(计划菜单、已完成目标)以工具调用结束:正常完成,
        // 不是截断。
        ("toolUse", AiTurnOutcome::Succeeded),
    ] {
        let payload = serde_json::json!({"kind":"done", "stop_reason":reason});
        let event =
            parse_envelope(format!("slterm-hook/1 source=pi\n{payload}").as_bytes()).unwrap();
        assert_eq!(event.turn_outcome, expected, "{reason}");
    }
}

fn codex(name: &str, session: &str, turn: Option<&str>) -> AiHookEvent {
    native(
        "full",
        json!({"hook_event_name":name,"session_id":session,"turn_id":turn}),
    )
}

fn native(mode: &str, payload: Value) -> AiHookEvent {
    let wire = format!("slterm-hook/1 source=codex codex_hooks={mode}\n{payload}");
    parse_envelope(wire.as_bytes()).unwrap()
}

#[test]
fn native_codex_owns_start_permission_recovery_interrupt_and_end() {
    let mut activity = AgentActivity::default();
    for (event, expected) in [
        ("SessionStart", AgentStatus::Idle),
        ("UserPromptSubmit", AgentStatus::Working),
        ("PermissionRequest", AgentStatus::Blocked),
        ("PostToolUse", AgentStatus::Working),
        ("Interrupt", AgentStatus::Idle),
    ] {
        let hook = codex(event, "native", Some("turn1"));
        assert!(hook.capabilities().lifecycle && hook.capabilities().attention_events);
        assert!(activity.apply_hook(&hook));
        assert_eq!(activity.status(), expected);
        assert_eq!(activity.source(), AgentStatusSource::Hook);
        assert!(!activity.allows_screen());
        if event == "Interrupt" {
            assert_eq!(hook.turn_outcome, AiTurnOutcome::Cancelled);
        }
    }
    assert!(activity.apply_hook(&codex("SessionEnd", "native", None)));
    assert!(!activity.hook_seen());
    assert!(!activity.apply_hook(&codex("PostToolUse", "native", Some("turn1"))));
}

#[test]
fn normal_tool_hooks_inside_a_codex_subagent_do_not_change_the_primary_turn() {
    for name in [
        "PermissionRequest",
        "PostToolUse",
        "Stop",
        "UserPromptSubmit",
    ] {
        let payload = json!({"hook_event_name":name,"session_id":"main","turn_id":"main-turn","agent_id":"child","agent_type":"worker"});
        let wire = format!("slterm-hook/1 source=codex codex_hooks=full\n{payload}");
        assert!(parse_envelope(wire.as_bytes()).is_none());
    }
}

#[test]
fn compaction_does_not_mark_an_active_turn_idle_and_native_stop_supplies_the_message() {
    let mut activity = AgentActivity::default();
    activity.apply_hook(&codex("UserPromptSubmit", "main", Some("turn")));
    let compacted = native(
        "full",
        json!({"hook_event_name":"SessionStart","session_id":"main","source":"compact"}),
    );
    activity.apply_hook(&compacted);
    assert_eq!(activity.status(), AgentStatus::Working);
    let done = native(
        "full",
        json!({"hook_event_name":"Stop","session_id":"main","turn_id":"turn","last_assistant_message":"complete answer"}),
    );
    assert_eq!(done.message.as_deref(), Some("complete answer"));
}

#[test]
fn kimi_failure_and_interrupt_have_distinct_outcomes() {
    // 通知形态断言(成功/失败/静默)归通知漏斗;此处钉 outcome 与错误文案。
    for (event_name, expected) in [
        ("Stop", AiTurnOutcome::Succeeded),
        ("StopFailure", AiTurnOutcome::Failed),
        ("Interrupt", AiTurnOutcome::Cancelled),
    ] {
        let raw = format!(
            "slterm-hook/1 source=kimi pane=3\n{}",
            json!({"hook_event_name":event_name, "session_id":"kimi-1", "error":"rate_limit"})
        );
        let event = parse_envelope(raw.as_bytes()).unwrap();
        assert_eq!(event.turn_outcome, expected);
        if expected == AiTurnOutcome::Failed {
            assert_eq!(event.message.as_deref(), Some("rate_limit"));
        }
    }
}
