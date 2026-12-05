//! 单 pane agent 宿主(壳侧事件通道的落点)。
//!
//! 每个 pane 一份 `AgentPaneHost`:持有 `AgentActivity` 仲裁器。
//! `AgentHub` 是 workspace 侧按 `PaneId` 的归属表——事件泵把整批
//! 事件交给它,由信封 pane 字段严格路由(已关闭 pane 的迟到事件直接丢弃,
//! 只有信封确实缺 pane 时才回退焦点 pane)。
//!
//! 纪律:
//! - SDK 状态只在前台线程更新:管道读与解析在服务线程,本模块的入口全部由
//!   workspace 的钩子泵在 GPUI foreground executor 上调用;
//! - 屏幕是有限权威观察:只有 `allows_screen()` 的 pane 才吃屏幕样本,
//!   采样节奏由 workspace 的 1 Hz 看门狗统一驱动,不在每个输出事件上跑规则;
//! - 屏幕规则引擎只读(用户覆盖热加载归 `ai_agents` 自身)。
//!
//! 缝合点(已接):
//! - 恢复注入:AppRoot 从 TerminalRecord 读取 AgentSession 并 `seed_session`,
//!   TerminalView 在同一 PTY 代次将就绪后的恢复命令写入 worker;
//! - TurnDone/NeedsAttention 状态边 → 通知漏斗归 `notify`。

use std::collections::HashMap;

use crate::gpui_terminal::PaneId;

#[cfg(test)]
use crate::ai_agents::Detection;
use crate::ai_agents::{self, AgentStatus, AgentStatusSource};
use crate::ai_hook::{
    AgentActivity, AiHookEvent, AiHookKind, GateVerdict, accept_for_pane, reorder_batch,
};
use crate::session::AgentSession;

/// 程序身份的来源；可见性只认非 Seed 来源，状态只认 Hook/Screen。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentIdentitySource {
    SessionSeed,
    Process,
    CommandLine,
    Screen,
    Hook,
}

/// 一个 pane 的 agent 宿主状态。
pub(crate) struct AgentPaneHost {
    pane_id: PaneId,
    /// 生命周期仲裁器(hook 是事实,屏幕是有限权威观察)。
    activity: AgentActivity,
    /// 屏幕采样与未来徽标的程序身份:hook 事件为权威来源;无 hook 的
    /// pane 才允许由屏幕 chrome 兜底识别(见 `observe_screen`)。
    program: Option<String>,
    /// hook 反填的会话身份;快照落布局叶的 `agent` 字段,恢复注入据此
    /// 重建 resume 命令。
    session: Option<AgentSession>,
    /// 程序身份来源；避免命令开始/提示符边界误清更高优先级的身份。
    program_source: Option<AgentIdentitySource>,
}

impl AgentPaneHost {
    pub(crate) fn new(pane_id: PaneId) -> Self {
        Self {
            pane_id,
            activity: AgentActivity::default(),
            program: None,
            session: None,
            program_source: None,
        }
    }

    /// 路由一条已按 pane 归属的事件:所有权预检 → 事件门(七判)→ 仲裁器。
    /// 返回是否真正改写了本 pane 的状态(门拒收/所有权不符返回 false)。
    pub(crate) fn handle_hook(&mut self, event: &AiHookEvent) -> bool {
        if !self.activity.accepts_hook(event) {
            log::debug!(
                "ai_hook: pane={} ignored hook outside the active lifecycle",
                self.pane_id.0
            );
            return false;
        }
        // 事件门在最终 pane 已解析后调用:全进程共用一扇门,被拒事件必须
        // 留下可取证的原因,静默丢弃是这条链路最难查的一类故障。
        let verdict: GateVerdict = accept_for_pane(event, self.pane_id.0);
        if !verdict.accepted() {
            log::debug!(
                "ai_hook: pane={} source={} dropped {verdict:?}",
                self.pane_id.0,
                event.source
            );
            return false;
        }
        self.activity.apply_hook(event);
        if event.kind == AiHookKind::SessionEnd {
            self.program = None;
            self.program_source = None;
            self.session = None;
        } else {
            self.program = Some(event.source.clone());
            self.program_source = Some(AgentIdentitySource::Hook);
            if event.session_id.is_some() || event.session_file.is_some() {
                // 同一会话的后续事件可能只带 id 或只带原生文件:两个缺省
                // 字段都沿用同来源的既有值,一次半量更新不能抹掉恢复线索。
                let previous = self
                    .session
                    .as_ref()
                    .filter(|session| session.source == event.source);
                let session_id = event
                    .session_id
                    .clone()
                    .or_else(|| previous.and_then(|session| session.session_id.clone()));
                let session_file = event
                    .session_file
                    .clone()
                    .or_else(|| previous.and_then(|session| session.session_file.clone()));
                if session_id.is_some() || session_file.is_some() {
                    self.session = Some(AgentSession {
                        source: event.source.clone(),
                        session_id,
                        session_file,
                    });
                }
            }
        }
        true
    }

    /// OSC 133;C 的命令启动边：只有识别为 Agent 的程序才产生工作状态。
    /// 程序名缺省或非 Agent 时不得清除 Process/Screen/Seed 身份。
    pub(crate) fn command_started(&mut self, program: Option<&str>) {
        let command_agent = program
            .and_then(crate::ai_agents::resolve_agent_kind)
            .map(|agent| agent.slug().to_owned());
        let has_command_agent = command_agent.is_some();
        if let Some(slug) = command_agent {
            self.program = Some(slug);
            self.program_source = Some(AgentIdentitySource::CommandLine);
        } else if self.program_source == Some(AgentIdentitySource::CommandLine) {
            self.program = None;
            self.program_source = None;
        }
        // 进程树已确认的前台 Agent 同样把命令开始视为工作开始；seed 不参与。
        self.activity
            .begin_command(has_command_agent || self.has_visible_identity());
    }

    /// OSC 133;D 的完成边同时结束前台程序身份。
    pub(crate) fn command_finished(&mut self) {
        self.activity.command_finished();
        self.program = None;
        self.program_source = None;
        self.session = None;
    }

    /// 未配对 OSC 133;D 的提示符边界：只清观察性身份，保留进程、seed 与 hook。
    pub(crate) fn prompt_boundary(&mut self) {
        if matches!(
            self.program_source,
            Some(AgentIdentitySource::CommandLine | AgentIdentitySource::Screen)
        ) {
            self.program = None;
            self.program_source = None;
        }
    }

    /// 恢复/注入只提供提示身份；不单独成行，等高优先级来源或进程树确认。
    pub(crate) fn seed_identity(&mut self, session: &AgentSession) {
        if self.program.is_none()
            || matches!(self.program_source, Some(AgentIdentitySource::SessionSeed))
        {
            self.program = Some(session.source.clone());
            self.program_source = Some(AgentIdentitySource::SessionSeed);
        }
        self.session = Some(session.clone());
    }

    /// 进程树扫描结果：只补/清 Process 来源，不覆盖更高优先级来源。
    pub(crate) fn observe_process_identity(&mut self, program: Option<&str>) -> bool {
        match program {
            Some(slug) => {
                if self.program.is_none()
                    || matches!(
                        self.program_source,
                        Some(AgentIdentitySource::SessionSeed | AgentIdentitySource::Process)
                    )
                {
                    let next = slug.to_owned();
                    if self.program.as_deref() == Some(next.as_str())
                        && self.program_source == Some(AgentIdentitySource::Process)
                    {
                        return false;
                    }
                    self.program = Some(next);
                    self.program_source = Some(AgentIdentitySource::Process);
                    return true;
                }
                false
            }
            None => {
                if self.program_source == Some(AgentIdentitySource::Process) {
                    self.program = None;
                    self.program_source = None;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// 导航可见性：seed 只是提示，不单独成行。
    pub(crate) fn has_visible_identity(&self) -> bool {
        self.program_source
            .is_some_and(|source| source != AgentIdentitySource::SessionSeed)
    }

    /// 程序身份来源（诊断与测试）。
    #[allow(dead_code)]
    pub(crate) fn program_source(&self) -> Option<AgentIdentitySource> {
        self.program_source
    }

    /// 一次屏幕样本(最近至多 24 行)进仲裁器。身份只在没有 hook 权威时
    /// 由屏幕 chrome 建立——hook 永远是更高置信度的来源。
    pub(crate) fn observe_screen(&mut self, screen: &str) -> bool {
        if !self.activity.allows_screen() {
            return false;
        }
        let mut identified = false;
        if self
            .program
            .as_deref()
            .and_then(crate::ai_agents::resolve_agent_kind)
            .is_none()
        {
            let Some(agent) = ai_agents::identify(screen) else {
                // 没有可识别的 agent:连续空闲证据清零(静默不等于空闲)。
                self.activity.observe_screen(None);
                return false;
            };
            self.program = Some(agent.slug().to_owned());
            self.program_source = Some(AgentIdentitySource::Screen);
            self.activity.identify(AgentStatusSource::Screen);
            // 身份是导航/徽标可见性的事实，即使状态尚未推进也必须上报变化。
            identified = true;
        }
        let Some(program) = self.program.as_deref() else {
            return identified;
        };
        let detection = ai_agents::detect(program, screen);
        self.activity.observe_screen(detection) || identified
    }

    /// 当前仲裁状态（页签徽标、关闭守卫与通知消费归工作区）。
    #[allow(dead_code)] // 生产消费归 Agent 状态徽标；恢复测试已直接覆盖。
    pub(crate) fn status(&self) -> AgentStatus {
        self.activity.status()
    }

    /// 状态来源（Hook/Screen/Process）。
    #[allow(dead_code)]
    pub(crate) fn source(&self) -> AgentStatusSource {
        self.activity.source()
    }

    /// 是否已有 hook 权威(通知漏斗的 fallback 判据归 `notify`)。
    pub(crate) fn hook_seen(&self) -> bool {
        self.activity.hook_seen()
    }

    /// 命中的屏幕规则 id(可解释性面;消费归工作区与通知域)。
    #[allow(dead_code)]
    pub(crate) fn rule(&self) -> Option<&str> {
        self.activity.rule()
    }

    /// 当前屏幕/进程身份（托盘与恢复消费）。
    #[allow(dead_code)] // 生产消费归托盘与 Agent 展示阶段。
    pub(crate) fn program(&self) -> Option<&str> {
        self.program.as_deref()
    }

    /// hook 反填的会话身份(快照/恢复注入的权威来源)。
    pub(crate) fn session(&self) -> Option<&AgentSession> {
        self.session.as_ref()
    }

    /// 仅测试断言用:直接喂一次检测结果,绕开规则引擎的磁盘覆盖读取。
    #[cfg(test)]
    pub(crate) fn observe_detection(&mut self, detection: Option<Detection>) -> bool {
        self.activity.observe_screen(detection)
    }
}

/// workspace 侧的 pane 归属表。只在 pane 创建/关闭两处增删,
/// 泵与看门狗只读路由。
#[derive(Default)]
pub(crate) struct AgentHub {
    hosts: HashMap<PaneId, AgentPaneHost>,
}

impl AgentHub {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn register(&mut self, pane_id: PaneId) {
        self.hosts.insert(pane_id, AgentPaneHost::new(pane_id));
    }

    pub(crate) fn remove(&mut self, pane_id: PaneId) {
        self.hosts.remove(&pane_id);
    }

    /// 恢复注入:把保存的会话身份放回宿主。hook 到达后照常覆盖/清除。
    pub(crate) fn seed_session(&mut self, pane_id: PaneId, session: AgentSession) {
        if let Some(host) = self.hosts.get_mut(&pane_id) {
            host.seed_identity(&session);
        }
    }

    /// 快照用的会话身份:hook 精确身份优先;无 hook 的 pane 退到已识别
    /// 的前台程序名(仍可在 claude 上按目录 `--continue`)。
    pub(crate) fn session_agent(&self, pane_id: PaneId) -> Option<AgentSession> {
        let host = self.hosts.get(&pane_id)?;
        // 已识别的会话源优先保留原生会话身份；无法识别的残留种子不得压过
        // 进程树确认的前台 Agent。
        let recognized_session = host
            .session()
            .filter(|session| crate::ai_agents::resolve_agent_kind(&session.source).is_some())
            .cloned();
        recognized_session
            .or_else(|| {
                host.program.as_ref().map(|source| AgentSession {
                    source: source.clone(),
                    session_id: None,
                    session_file: None,
                })
            })
            .or_else(|| host.session().cloned())
    }

    /// 按 pane 读取宿主（关闭守卫、托盘与测试）。
    pub(crate) fn host(&self, pane_id: PaneId) -> Option<&AgentPaneHost> {
        self.hosts.get(&pane_id)
    }

    /// 事件泵单批派发:同批重排后逐条按 pane 路由。返回被接纳(真正改写
    /// 状态)的事件数。
    ///
    /// 严格路由合同:信封带 pane 时它必须对应现存 pane,已关闭 pane 的
    /// 迟到 hook 直接丢弃;只有信封确实缺 pane 字段(环境变量半路被剥掉)
    /// 才回退到焦点 pane。
    #[allow(dead_code)] // 生产消费点 = dispatch_lifecycle;测试保留只取计数薄入口。
    pub(crate) fn dispatch(
        &mut self,
        events: Vec<AiHookEvent>,
        focus_fallback: Option<PaneId>,
    ) -> usize {
        self.dispatch_lifecycle(events, focus_fallback).0
    }

    /// 同 [`Self::dispatch`],额外返回**被接纳**的事件(按处理后顺序)。
    /// 生命周期接线只允许对通过所有权门的事件清理任务栏进度；
    /// 伪造 pane/session 的迟到信封不得影响现存 pane。
    pub(crate) fn dispatch_lifecycle(
        &mut self,
        events: Vec<AiHookEvent>,
        focus_fallback: Option<PaneId>,
    ) -> (usize, Vec<AiHookEvent>) {
        let mut accepted = 0;
        let mut accepted_events = Vec::new();
        for event in reorder_batch(events) {
            let target = match event.pane {
                Some(pane) => Some(PaneId(pane)),
                None => focus_fallback,
            };
            let Some(target) = target else {
                continue;
            };
            let Some(host) = self.hosts.get_mut(&target) else {
                log::debug!(
                    "ai_hook: pane={} already closed; late event dropped",
                    target.0
                );
                continue;
            };
            let changed = host.handle_hook(&event);
            if changed {
                accepted += 1;
                accepted_events.push(event.clone());
            }
        }
        (accepted, accepted_events)
    }

    /// OSC 133;C 的命令启动边。
    pub(crate) fn command_started(&mut self, pane_id: PaneId, program: Option<&str>) {
        if let Some(host) = self.hosts.get_mut(&pane_id) {
            host.command_started(program);
        }
    }

    /// OSC 133;D 边。
    pub(crate) fn command_finished(&mut self, pane_id: PaneId) {
        if let Some(host) = self.hosts.get_mut(&pane_id) {
            host.command_finished();
        }
    }

    /// PTY 退出只清理状态；会话身份留给显式重连恢复。
    pub(crate) fn process_exited(&mut self, pane_id: PaneId) {
        if let Some(host) = self.hosts.get_mut(&pane_id) {
            host.activity.reset();
        }
    }

    /// 未配对 D 的提示符边界。
    pub(crate) fn prompt_boundary(&mut self, pane_id: PaneId) {
        if let Some(host) = self.hosts.get_mut(&pane_id) {
            host.prompt_boundary();
        }
    }

    /// 进程树身份回投；扫描失败由调用方保留旧值。
    pub(crate) fn observe_process_identity(
        &mut self,
        pane_id: PaneId,
        program: Option<&str>,
    ) -> bool {
        self.hosts
            .get_mut(&pane_id)
            .is_some_and(|host| host.observe_process_identity(program))
    }

    /// 屏幕看门狗单步(1 Hz 节奏由 workspace 调度)。无宿主的 pane 静默跳过。
    #[allow(dead_code)] // 生产消费归 Agent 屏幕看门狗阶段。
    pub(crate) fn observe_screen(&mut self, pane_id: PaneId, screen: &str) -> bool {
        self.hosts
            .get_mut(&pane_id)
            .is_some_and(|host| host.observe_screen(screen))
    }
}

/// 屏幕识别的采样窗口：只保留文本快照末尾的可见行。
///
/// 快照含回滚与当前画面；agent 表单与提示只可能出现在当前屏幕，
/// 尾部窗口同时限制识别开销。
pub(crate) fn screen_tail(text: &str, lines: usize) -> String {
    if lines == 0 {
        return String::new();
    }
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    all[start..].join("\n")
}

#[cfg(test)]
mod host_tests {
    use super::*;
    use crate::ai_agents::AgentKind;
    use crate::ai_hook::parse_envelope;

    #[test]
    fn screen_tail_keeps_the_last_lines_in_order() {
        let text = (1..=30)
            .map(|number| format!("line{number}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tail = screen_tail(&text, 24);
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), 24);
        assert_eq!(lines[0], "line7");
        assert_eq!(lines[23], "line30");
    }

    #[test]
    fn screen_tail_returns_short_text_unchanged() {
        assert_eq!(screen_tail("a\nb\nc", 24), "a\nb\nc");
        assert_eq!(screen_tail("", 24), "");
    }

    fn event(source: &str, pane: Option<u64>, payload: &str) -> AiHookEvent {
        let header = match pane {
            Some(pane) => format!("slterm-hook/1 source={source} pane={pane}\n"),
            None => format!("slterm-hook/1 source={source}\n"),
        };
        parse_envelope(format!("{header}{payload}").as_bytes()).expect("测试信封应可解析")
    }

    fn prompt_submit(session: &str, pane: u64) -> AiHookEvent {
        event(
            "claude",
            Some(pane),
            &format!(r#"{{"hook_event_name":"UserPromptSubmit","session_id":"{session}"}}"#),
        )
    }

    #[test]
    fn dispatch_routes_strictly_by_pane_and_drops_closed_targets() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(1));
        hub.register(PaneId(2));
        assert_eq!(hub.dispatch(vec![prompt_submit("route-a", 1)], None), 1);
        assert_eq!(hub.host(PaneId(1)).unwrap().status(), AgentStatus::Working);
        assert_eq!(hub.host(PaneId(2)).unwrap().status(), AgentStatus::Unknown);
        // 已关闭/未注册 pane 的迟到事件不得回退到焦点 pane。
        assert_eq!(
            hub.dispatch(vec![prompt_submit("route-closed", 9)], Some(PaneId(2))),
            0
        );
        assert_eq!(hub.host(PaneId(2)).unwrap().status(), AgentStatus::Unknown);
        // 信封缺 pane 字段时才允许焦点兜底。
        let mut fallback = prompt_submit("route-fallback", 2);
        fallback.pane = None;
        assert_eq!(hub.dispatch(vec![fallback], Some(PaneId(2))), 1);
        assert_eq!(hub.host(PaneId(2)).unwrap().status(), AgentStatus::Working);
    }

    #[test]
    fn turn_done_updates_only_its_owning_pane() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(3));
        hub.register(PaneId(4));
        let done = event(
            "claude",
            Some(3),
            r#"{"hook_event_name":"Stop","session_id":"answer-session","last_assistant_message":"原样回答"}"#,
        );
        assert_eq!(hub.dispatch(vec![done], None), 1);
        let host = hub.host(PaneId(3)).unwrap();
        assert_eq!(host.status(), AgentStatus::Done);
        assert_eq!(host.source(), AgentStatusSource::Hook);
        assert_eq!(hub.host(PaneId(4)).unwrap().status(), AgentStatus::Unknown);
    }

    /// SessionStart 建立内存恢复身份;后续半量事件按字段合并,SessionEnd
    /// 清掉宿主里的恢复身份。
    #[test]
    fn session_lifecycle_preserves_restore_identity_until_session_end() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(7));
        // 未注册 pane 的伪造信封被丢弃。
        let spoofed = event(
            "claude",
            Some(9),
            r#"{"hook_event_name":"SessionStart","session_id":"spoofed"}"#,
        );
        assert_eq!(hub.dispatch(vec![spoofed], None), 0);
        assert!(hub.session_agent(PaneId(7)).is_none());

        let start = event(
            "claude",
            Some(7),
            r#"{"hook_event_name":"SessionStart","session_id":"registered-1"}"#,
        );
        assert_eq!(hub.dispatch(vec![start], None), 1);
        assert_eq!(
            hub.session_agent(PaneId(7))
                .and_then(|agent| agent.session_id),
            Some("registered-1".to_owned())
        );

        // 后续事件只带原生文件时,id 不被抹掉(半量更新按字段合并)。
        let mut file_only = prompt_submit("ignored", 7);
        file_only.session_id = None;
        file_only.session_file = Some("/sessions/rollout-2026-09-21.jsonl".into());
        assert_eq!(hub.dispatch(vec![file_only], None), 1);
        let merged = hub.session_agent(PaneId(7)).unwrap();
        assert_eq!(merged.session_id.as_deref(), Some("registered-1"));
        assert_eq!(
            merged.session_file.as_deref(),
            Some("/sessions/rollout-2026-09-21.jsonl")
        );

        let end = event(
            "claude",
            Some(7),
            r#"{"hook_event_name":"SessionEnd","session_id":"registered-1"}"#,
        );
        assert_eq!(hub.dispatch(vec![end], None), 1);
        assert!(hub.session_agent(PaneId(7)).is_none(), "会话结束后身份清空");
    }

    /// 恢复注入先入宿主:快照立刻能取到;无 hook 的 pane 退到程序名。
    #[test]
    fn seeded_restore_identity_is_visible_to_snapshots() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(3));
        hub.seed_session(
            PaneId(3),
            AgentSession {
                source: "codex".into(),
                session_id: Some("thread-7".into()),
                session_file: None,
            },
        );
        assert_eq!(
            hub.session_agent(PaneId(3)).unwrap().session_id.as_deref(),
            Some("thread-7")
        );
        // 未登记会话的 pane:无身份。
        hub.register(PaneId(4));
        assert!(hub.session_agent(PaneId(4)).is_none());
    }

    #[test]
    fn screen_identity_change_is_reported_even_without_status_change() {
        let mut host = AgentPaneHost::new(PaneId(8));
        let screen = "╭─── Claude Code v2.0.10 ─╮\nWelcome to Claude Code!\n────────────\n❯ \n────────────\n? for shortcuts";
        assert!(
            host.observe_screen(screen),
            "身份建立必须报告变化以刷新导航"
        );
        assert_eq!(host.program(), Some("claude"));
        assert_eq!(host.status(), AgentStatus::Unknown);
    }

    #[test]
    fn screen_identity_only_speaks_for_panes_without_hook_authority() {
        // 无 hook 的 pane:屏幕品牌 chrome 建立身份,规则引擎给出 Working。
        let mut host = AgentPaneHost::new(PaneId(5));
        let screen = "welcome to kimi code!\n🌔 · Tip: keep going";
        assert!(host.observe_screen(screen));
        assert_eq!(host.status(), AgentStatus::Working);
        assert_eq!(host.source(), AgentStatusSource::Screen);
        assert_eq!(host.program(), Some("kimi"));
        assert_eq!(host.rule(), Some("moon_spinner_working"));

        // 完整生命周期 hook(claude)拥有状态:屏幕结果被忽略。
        let mut hooked = AgentPaneHost::new(PaneId(6));
        let start = event(
            "claude",
            Some(6),
            r#"{"hook_event_name":"SessionStart","session_id":"screen-authority"}"#,
        );
        assert!(hooked.handle_hook(&start));
        assert_eq!(hooked.status(), AgentStatus::Idle);
        assert!(!hooked.observe_screen("esc to interrupt"));
        assert_eq!(hooked.status(), AgentStatus::Idle);
        assert_eq!(hooked.source(), AgentStatusSource::Hook);

        // 纯检测注入路径(不触规则引擎磁盘覆盖):仲裁器边与用例同源。
        assert!(host.observe_detection(Some(Detection {
            agent: AgentKind::Kimi,
            status: AgentStatus::Blocked,
            rule_id: "test.injected".into(),
        })));
        assert_eq!(host.status(), AgentStatus::Blocked);
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    fn session(source: &str) -> AgentSession {
        AgentSession {
            source: source.to_owned(),
            session_id: None,
            session_file: None,
        }
    }

    #[test]
    fn seed_identity_is_invisible_until_process_confirms() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(11));
        hub.seed_session(PaneId(11), session("claude"));
        assert!(!hub.host(PaneId(11)).unwrap().has_visible_identity());
        assert_eq!(
            hub.host(PaneId(11)).unwrap().program_source(),
            Some(AgentIdentitySource::SessionSeed)
        );
        assert!(hub.observe_process_identity(PaneId(11), Some("claude")));
        assert!(hub.host(PaneId(11)).unwrap().has_visible_identity());
        assert_eq!(
            hub.host(PaneId(11)).unwrap().program_source(),
            Some(AgentIdentitySource::Process)
        );
    }

    #[test]
    fn prompt_boundary_clears_observation_but_keeps_process_identity() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(12));
        hub.command_started(PaneId(12), Some("claude"));
        assert!(hub.host(PaneId(12)).unwrap().has_visible_identity());
        hub.prompt_boundary(PaneId(12));
        assert!(!hub.host(PaneId(12)).unwrap().has_visible_identity());

        assert!(hub.observe_process_identity(PaneId(12), Some("claude")));
        hub.prompt_boundary(PaneId(12));
        assert!(hub.host(PaneId(12)).unwrap().has_visible_identity());
        assert_eq!(
            hub.host(PaneId(12)).unwrap().program_source(),
            Some(AgentIdentitySource::Process)
        );
    }

    #[test]
    fn command_start_without_program_keeps_process_identity() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(13));
        assert!(hub.observe_process_identity(PaneId(13), Some("claude")));
        hub.command_started(PaneId(13), None);
        assert!(hub.host(PaneId(13)).unwrap().has_visible_identity());
        assert_eq!(
            hub.host(PaneId(13)).unwrap().program_source(),
            Some(AgentIdentitySource::Process)
        );
    }

    #[test]
    fn unrecognized_seed_session_does_not_override_process_identity() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(16));
        hub.seed_session(
            PaneId(16),
            AgentSession {
                source: "unknown-cli".to_owned(),
                session_id: Some("s".to_owned()),
                session_file: None,
            },
        );
        assert!(hub.observe_process_identity(PaneId(16), Some("claude")));
        assert_eq!(
            hub.session_agent(PaneId(16)).map(|session| session.source),
            Some("claude".to_owned()),
            "无法识别的种子源不得压过进程身份"
        );
    }

    #[test]
    fn process_identity_marks_command_start_as_working() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(15));
        assert!(hub.observe_process_identity(PaneId(15), Some("claude")));
        hub.command_started(PaneId(15), None);
        assert_eq!(
            hub.host(PaneId(15)).unwrap().activity.status(),
            AgentStatus::Working,
            "进程树确认的 Agent 在命令开始后必须进入工作态"
        );
        assert_eq!(
            hub.host(PaneId(15)).unwrap().program_source(),
            Some(AgentIdentitySource::Process),
            "无命令行的开始边界不得覆盖进程身份"
        );
    }

    #[test]
    fn higher_priority_identity_is_not_overwritten_by_process_scan() {
        let mut hub = AgentHub::new();
        hub.register(PaneId(14));
        hub.command_started(PaneId(14), Some("claude"));
        assert!(!hub.observe_process_identity(PaneId(14), Some("codex")));
        assert_eq!(
            hub.host(PaneId(14)).unwrap().program_source(),
            Some(AgentIdentitySource::CommandLine)
        );
    }
}
