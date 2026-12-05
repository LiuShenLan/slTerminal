//! 终端视图:持有会话、处理输入与 IME、驱动重绘。

mod broadcast;
mod completion;
mod cwd_report;
pub(super) mod layout;
pub(super) mod pointer;
pub(super) mod restore;
pub(super) mod search;
pub(super) mod startup;
pub(super) mod typography;

pub use broadcast::TerminalInput;
pub(crate) use startup::{ReconnectView, RestoreLaunchOptions};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Font, FontStyle,
    FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, PromptLevel, Render,
    ScrollWheelEvent, Size, StatefulInteractiveElement as _, Styled as _, UTF16Selection, Window,
    div, point, px,
};

#[cfg(all(test, feature = "gpui-test-support"))]
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use slterm_terminal::ansi::CursorStyle;
use slterm_terminal::event::{Event as TermEvent, WindowSize};
use slterm_terminal::event_loop::Msg;
use slterm_terminal::grid::Scroll;
use slterm_terminal::index::Point as TermPoint;
use slterm_terminal::render::{CellMetrics, TerminalFrame, TerminalViewport, ViewportTracker};
use slterm_terminal::selection::{Selection, SelectionType};
use slterm_terminal::term::TermMode;

use super::PaneId;

use super::colors::Palette;
use super::copy_feedback::CopyFeedback;
use super::element::TerminalElement;
use super::keymap;
use super::mouse_protocol;
use super::registry::TerminalBinding;
use super::session;
use super::{KEY_CONTEXT, TerminalBackTab, TerminalTab};
use crate::app_shell::app_root::command_registry::CommandId;
use crate::app_shell::app_root::keybind_config::current_keybinds;
use crate::app_shell::config::Settings;
use crate::i18n::Message;
use typography::{CELL_WIDTH_MODE, FONT_OFFSET, mono_font};

/// 拖选越过网格上/下边界后的自动回滚:tick 间隔与「每远离 20px 加一行」的
/// 速度分档取自旧壳常量(GPUI 的 `Pixels` 本就是逻辑像素,这里直接是逻辑口径)。
pub(super) const SELECTION_SCROLL_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(15);
const SELECTION_SCROLL_STEP: f32 = 20.0;

/// 一次自动回滚该滚几行:指针在网格上方为正(往回滚历史)、下方为负,网格
/// 内为 0。贴边即 1 行,之后每远离 `SELECTION_SCROLL_STEP` 像素加一档。
///
/// `max_lines` 是每 tick 的上限:GPUI 在 Windows 上按下即 `SetCapture`,
/// 指针甩到屏幕外时 y 可以是很大的负数,不封顶就会「一抖到底」。
fn selection_scroll_lines(y: f32, top: f32, bottom: f32, max_lines: i32) -> i32 {
    let step = SELECTION_SCROLL_STEP.max(1.0);
    let max = max_lines.max(1);
    if y < top {
        (1 + ((top - y) / step) as i32).min(max)
    } else if y >= bottom {
        -((1 + ((y - bottom) / step) as i32).min(max))
    } else {
        0
    }
}

fn paste_requires_confirmation(text: &str) -> bool {
    let dangerous_control = text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'));
    dangerous_control || text.contains(['\r', '\n'])
}

fn cursor_blink_allowed(
    terminal_blinking: bool,
    vi_mode: bool,
    show_cursor: bool,
    ime_preedit: bool,
    window_active: bool,
    pane_focused: bool,
) -> bool {
    terminal_blinking && (vi_mode || show_cursor) && !ime_preedit && window_active && pane_focused
}

fn restart_cursor_blink_phase(cursor_visible: &mut bool, cursor_blink_epoch: &mut u64) -> u64 {
    *cursor_visible = true;
    *cursor_blink_epoch = cursor_blink_epoch.wrapping_add(1);
    *cursor_blink_epoch
}

/// BEL 模式 → (视觉通知, 系统响声)；两条通道互相独立。
fn bell_channels(mode: slterm_settings::BellModeName) -> (bool, bool) {
    use slterm_settings::BellModeName;
    match mode {
        BellModeName::None => (false, false),
        BellModeName::Visual => (true, false),
        BellModeName::Audible => (false, true),
        BellModeName::Both => (true, true),
    }
}

/// BEL／OSC 9 终端事件 → 通知漏斗；其他事件不产生通知。
fn notification_for_event(
    event: &TermEvent,
    program: Option<&str>,
    bell_mode: slterm_settings::BellModeName,
) -> Option<crate::notify::Notification> {
    match event {
        TermEvent::Bell if bell_channels(bell_mode).0 => Some(crate::notify::Notification::Bell {
            program: program.map(str::to_owned),
        }),
        TermEvent::Bell => None,
        TermEvent::Notify(text) => Some(crate::notify::Notification::Text {
            body: text.clone(),
            program: program.map(str::to_owned),
        }),
        _ => None,
    }
}

/// 终端视图对宿主(Workspace)暴露的状态变化。白集;
/// FocusRequested/RequestClose/Bell/Notification/Progress/菜单等臂归各自
/// 分模块回填。
/// OSC 133;C→D 的命令完成元数据；退出码缺失表示 shell 未报告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandCompletion {
    pub exit_code: Option<i32>,
    pub duration: std::time::Duration,
    /// 命令开始边识别的前台程序名；只作来源分类，不含命令正文。
    pub program: Option<String>,
}

pub enum TerminalViewEvent {
    /// OSC 标题/cwd 变化,宿主应刷新 Tab 标题。
    TitleChanged,
    /// 会话结束(子进程退出或 PTY 故障),只发一次。
    Exited,
    /// 用户在退出横幅点击重连；宿主复用统一重连命令。
    ReconnectRequested,
    /// 终端内容右键：宿主打开唯一上下文菜单，视图不自行复制或粘贴。
    ContextMenuRequested { position: Point<Pixels> },
    /// 用户语义输入。宿主可按 tab 的广播状态扇出（广播本体归壳层）。
    /// 接收 pane 必须重新编码,不能复用发送方已受终端 mode 影响的字节。
    #[allow(dead_code)] // 载荷消费 = 广播扇出;宿主只收事件名。
    UserInput(TerminalInput),
    /// Enter 提交了非空命令行:宿主把 agent 生命周期记到本 pane。
    #[allow(dead_code)] // 载荷消费 = 后续 agent 判定;当前只作事件名。
    CommandSubmitted(String),
    /// OSC 133;C:命令开始。宿主要求 AgentActivity 进入 submitted。
    CommandStarted,
    /// OSC 133;D:命令结束。宿主收尾 AgentActivity、发布快照并进入通知漏斗。
    CommandFinished(CommandCompletion),
    /// 未配对 OSC 133;D 的提示符边界：只清观察性身份，不结束命令。
    PromptBoundary,
    /// OSC 9;4 任务进度(五态已映射,规范外码已归清除)。宿主按「活跃 tab
    /// 的聚焦 pane」路由到任务栏。
    #[allow(dead_code)] // 任务栏路由归 Windows 协调器。
    ProgressChanged(crate::taskbar::TaskProgress),
    /// BEL 与 OSC 9 通知：宿主按 pane 投递唯一通知漏斗。
    Notification(crate::notify::Notification),
}

/// 会话种类。只剩本地 shell:上游 `Ssh` 变体消亡(按理想
/// 终态重设计时另立)。
///
/// `shell` 是 Tab 创建时已经裁定好的启动命令。不能只传 cwd 再在
/// `TerminalView::new` 里读取「此刻的默认 Shell」,否则恢复混合工作区时
/// 每个 Tab 都会被重新解释成同一个当前默认值。
pub enum TerminalLaunch {
    Local {
        cwd: Option<std::path::PathBuf>,
        shell: Option<slterm_terminal::tty::Shell>,
        /// 展示用 shell 名(欢迎/标题);不参与 PTY 启动决策。
        shell_name: Option<String>,
        /// 命令来自 `-e` 显式指定(用户 CLI 直给):core 跳过 shell 白名单
        /// 并做裸名 PATH 路径化。settings 键等配置文件来源必须 `false`
        /// (防配置注入偷换 shell)。
        explicit_command: bool,
    },
}

pub struct TerminalView {
    pub pane_id: PaneId,
    /// 固定 PTY 代次的弱绑定；worker 由 AppRoot 的 TerminalRegistry 强持。
    pub(super) binding: Option<TerminalBinding>,
    /// 仅取消本视图的事件订阅；Drop 不拥有或停止 worker。
    _session_task: Option<gpui::Task<()>>,
    /// 当前 PTY 代次的最新不可变显示帧；视图不持实时网格。
    pub(super) frame: Option<Arc<TerminalFrame>>,
    /// 显式复制或输入已请求清选区；旧帧不得让同一选区被重复复制。
    selection_cleared: bool,
    /// PTY 创建时冻结的 shell 与环境快照，仅供后台补全复用。
    pub(crate) exec_context: Option<crate::completion::PaneExecContext>,
    pub focus_handle: FocusHandle,
    pub font: Font,
    pub font_bold: Font,
    pub font_italic: Font,
    pub font_bold_italic: Font,
    pub font_size: Pixels,
    #[allow(dead_code)] // 设置热应用换字体时重读;构造期消费后闲置。
    pub ligatures: bool,
    /// 单元格偏移取物理像素语义(对齐 crossfont 合同),在 GPUI shaped
    /// 实际字形之后施加。恒 (0,0)(设置键回填)。
    font_offset_x: f32,
    font_offset_y: f32,
    /// 主题行高倍率:`None` 保留 shaped 字体度量;`Some` 作用于逻辑字号。
    line_height_multiplier: Option<f32>,
    pub palette: Arc<Palette>,
    /// 补全关闭/缓存状态:键、抑制行、弹窗请求位与候选。
    pub(crate) suggest: crate::suggest::SuggestState,
    /// 本地 Shell 行镜像与执行确认；补全不得读取第二份输入缓冲。
    pub(crate) shell_line: crate::gpui_terminal::shell_line::ShellLineTracker,
    /// 壳侧按 pane 持有的来源缓存句柄(不复制缓存本体)。
    pub(crate) completion_session: Option<Rc<crate::completion::Session>>,
    /// 在飞的候选计算;丢弃即取消。
    pub(super) suggestion_task: Option<completion::PendingCompletion>,
    pub(crate) completion_style: crate::suggest::CompletionStyle,
    /// AI 内联 ghost 开关。
    pub(crate) ghost_enabled: bool,
    pub marked_text: Option<String>,
    pub ime_bounds: Bounds<Pixels>,
    pub title: String,
    /// 命令开始前的 OSC 标题快照；命令结束、agent 结束或退出时恢复。
    pub(super) title_snapshot: Option<String>,
    /// 当前命令边界是否已开启快照；迟到的结束事件不得重复恢复。
    pub(super) command_title_active: bool,
    /// 本代次是否因保存目录失效而回退项目根；只用于一次性提示。
    pub(super) cwd_fallback: bool,
    /// 标准 OSC 7 / 9;9 上报的工作目录;
    /// tab 标签的第一优先来源。
    pub cwd: String,
    /// 标题协议里的分支字段(工作区 chrome 消费);OSC 7 不动它。
    /// 标题协议里的前台程序名;Agent 身份与命令生命周期共用。
    pub running_program: Option<String>,
    /// 最近一次 OSC 133;C 的本地时刻；完成边据此计算命令时长。
    pub(super) command_started_at: Option<std::time::Instant>,
    /// 当前 PTY 代次是否真正观察到 OSC 133;C；未配对的 D 只是提示符边界。
    pub(super) command_observed: bool,
    pub(super) error: Option<String>,
    /// 单次操作被拒绝的瞬态提示；不替换终端画面，可点击关闭。
    pub(super) notice: Option<String>,
    pub(super) exited: Option<String>,
    pub(super) origin: Point<Pixels>,
    pub(super) cell_width: Pixels,
    pub(super) line_height: Pixels,
    pub(super) cols: usize,
    pub(super) rows: usize,
    /// 子进程已被告知的几何。`cols`/`rows` 是屏幕上正在渲染的视口,交互式
    /// 拖拽期间它每帧跟手、本地网格随之 reflow,而这里停在最后一次真正
    /// 下发给 ConPTY 的边界上。判断「要不要通知子进程」只能拿这个字段比,
    /// 拿 `cols`/`rows` 比会把每一帧都当成新几何。
    pub(super) window_size: WindowSize,
    /// 启动稳定闸:开窗 resize 是异步落地的,首帧可能还是旧尺寸。闸门
    /// 关着时不向 Term/ConPTY 下发布局,直到布局命中 spawn 网格(零下发
    /// 收口)或宽限期超时(小屏收拢等真实差异,放行一次性纠正)。没有
    /// 这道闸,ConPTY 会在 shell 首屏输出中途被 目标→旧→目标 来回重排
    /// (shrink 重排具破坏性),PSReadLine 的坐标缓存随之错位——表现为
    /// 打字回显落到陈旧行。
    pub(super) grid_synced: bool,
    pub(super) spawn_at: std::time::Instant,
    pub(super) viewports: ViewportTracker,
    /// 等尾沿 resize 提交的最终可视视口。只等 PTY 那一半——网格已在
    /// 观测当帧 reflow 过。
    pub(super) pending_resize: Option<TerminalViewport>,
    /// 下一次网格变化是「结构性」的,子进程立即知道、不进尾沿去抖。
    ///
    /// 旧壳在分屏创建/关闭、tab 新建这类一次性结构变化上同步下发
    /// grid + PTY;若混进尾沿去抖路径,分屏后有 150ms 窗口期:子进程仍按
    /// 旧宽度输出,那些字节按旧几何进网格,等提交时本地 reflow 与 conhost
    /// rewrap 各折一套行数——提示符与回显从此错开几行。
    pub(super) structural_resize: bool,
    /// 新布局观测胜出时作废旧 settle 定时器。
    pub(super) resize_epoch: u64,
    pub(super) scroll_px: f32,
    pub(super) selecting: bool,
    /// 拖选越界后的自动回滚 tick 世代:停止或重开一轮就 +1,让在途的旧
    /// 定时器链自行失效(同 `cursor_blink_epoch` 的模式)。
    pub(super) selection_scroll_epoch: u64,
    /// 是否已有一条自动回滚定时器链在跑——每次 move 都开一条会叠出 N 倍速。
    pub(super) selection_scroll_active: bool,
    /// 选中即复制;关闭时复制交给右键路径。
    pub(super) copy_on_select: bool,
    /// 危险粘贴确认的在途任务；重复快捷键不得叠开多个确认框。
    pending_paste_task: Option<gpui::Task<()>>,
    /// 每个 PTY 代次至多一次的 Agent 恢复注入；任务随视图或代次销毁。
    pub(super) pending_resume: Option<restore::PendingResume>,
    /// 当前终端的瞬态普通文本搜索；关闭即销毁查询、位置与任务。
    pub(crate) terminal_search: Option<search::TerminalSearchState>,
    terminal_search_task: Option<gpui::Task<()>>,
    /// 光标闪烁循环；重启替换旧任务，视图销毁即取消。
    _cursor_blink_task: Option<gpui::Task<()>>,
    /// 启动网格同步一次性任务；视图销毁即取消。
    _startup_grid_task: Option<gpui::Task<()>>,
    /// ConPTY 尾沿 resize settle 循环；新布局观测替换旧任务。
    _settled_resize_task: Option<gpui::Task<()>>,
    /// 拖选自动回滚循环；松手/退出即取消。
    _selection_scroll_task: Option<gpui::Task<()>>,
    /// §5.2 复制反馈时限状态机(时限实现单点)。
    pub(super) copy_feedback: CopyFeedback,
    /// 鼠标模式下最后上报的单元格:move 事件按「进入新单元格」去重。
    pub(super) last_report_point: Option<TermPoint>,
    /// GPUI 没有旧壳 scheduler 的 blink 事件,视图自己只维护可见相位;
    /// 光标是否允许闪烁仍由共享 `Term::cursor_style()` 裁定。
    cursor_visible: bool,
    cursor_blink_epoch: u64,
    /// OS 窗口前台状态与 pane 内焦点是两层独立条件。缓存它们是因为 blink
    /// timer 回调没有 `Window`,状态变化由 GPUI observer 立即重启相位。
    pub(super) cursor_window_active: bool,
    pub(super) cursor_pane_focused: bool,
    /// Workspace 呈现可见性独立于键盘/窗口焦点:隐藏 tab 的输出不触发
    /// 重绘无效化(见 `process_event` 的 Wakeup 臂)。
    pub(super) output_visible: bool,
    _cursor_blink_subscriptions: [gpui::Subscription; 3],
    /// 最近一次下发的默认光标样式。只在它真正变化时清理 shell 的
    /// DECSCUSR/DEC mode 12 覆盖,避免无关设置变更打断 vim 等程序光标。
    #[allow(dead_code)] // 下发消费点随主题/设置联动点亮;恒默认。
    pub(super) default_cursor_style: CursorStyle,
}

impl TerminalView {
    /// 默认画布(旧壳 `Dimensions { columns: 116, lines: 30 }` 同源):
    /// 窗口按基准字号定形,spawn 网格再按当前缩放字号反推。
    pub const DEFAULT_GRID_COLUMNS: u16 = 116;
    pub const DEFAULT_GRID_LINES: u16 = 30;

    /// 启动稳定闸的宽限期:等待开窗 resize 落地到布局的最长时间。超时
    /// 即认定差异是真实的(如小屏收拢),按当前视口放行纠正。
    const STARTUP_GRID_GRACE: std::time::Duration = std::time::Duration::from_millis(400);

    /// 尾沿去抖窗口:视口静默这么久才向 Term/ConPTY 提交一次 resize。
    /// 见 `set_layout` 内的合同注释(conhost rewrap 漂移取证)。
    const RESIZE_SETTLE_DELAY: std::time::Duration = std::time::Duration::from_millis(150);
    /// 与旧壳 `Cursor::default().blink_interval` 保持一致。
    const CURSOR_BLINK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(750);

    /// 设置热应用:字体四族/字号/连字/选中复制/调色板即时生效。
    ///
    /// 字体度量变化属结构性几何变化(`mark_structural_resize`),下一帧
    /// 网格观测直接同步 Term 与 ConPTY,不进尾沿去抖;仅调色板/复制语义
    /// 变化只重绘。
    pub fn apply_settings(&mut self, settings: &Settings, cx: &mut Context<'_, Self>) {
        let font_changed = self.font.family.as_ref() != settings.font_family.as_str()
            || (self.font_size.as_f32() - settings.effective_terminal_font_size_px()).abs()
                > f32::EPSILON
            || self.ligatures != settings.ligatures;
        let dark_before = self.palette.is_dark();
        self.font = mono_font(
            &settings.font_family,
            FontWeight::NORMAL,
            FontStyle::Normal,
            settings.ligatures,
        );
        self.font_bold = mono_font(
            &settings.font_bold_family,
            FontWeight::BOLD,
            FontStyle::Normal,
            settings.ligatures,
        );
        self.font_italic = mono_font(
            &settings.font_italic_family,
            FontWeight::NORMAL,
            FontStyle::Italic,
            settings.ligatures,
        );
        self.font_bold_italic = mono_font(
            &settings.font_bold_italic_family,
            FontWeight::BOLD,
            FontStyle::Italic,
            settings.ligatures,
        );
        self.font_size = px(settings.effective_terminal_font_size_px());
        self.ligatures = settings.ligatures;
        self.copy_on_select = settings.copy_on_select;
        self.completion_style = settings.completion_style;
        self.ghost_enabled = settings.ghost;
        self.palette = Arc::new(settings.palette.clone());
        if self.palette.is_dark() != dark_before
            && let Err(error) =
                self.send_worker_command(Msg::SetColorScheme(self.palette.is_dark()))
        {
            log::warn!("终端配色热应用命令发送失败: {error}");
        }
        if font_changed {
            self.mark_structural_resize();
        }
        cx.notify();
    }

    pub(super) fn cell_width_for_advance(&self, raw_width: f32, scale: f32) -> Pixels {
        typography::effective_cell_width(raw_width, CELL_WIDTH_MODE, scale, self.font_offset_x)
    }

    pub(super) fn line_height_for_metrics(&self, natural_height: f32, scale: f32) -> Pixels {
        typography::line_height_for_view(
            self.font_size,
            self.line_height_multiplier,
            natural_height,
            self.font_offset_y,
            scale,
        )
    }

    /// 首帧前的当前单元格度量(与 element prepaint 同一公式:shape "M" 的
    /// advance / ascent / descent + 配置 offset)。让 spawn 网格与首帧布局
    /// 一致,避免启动即触发一次 ConPTY resize(DA 探询与回显竞态的温床)。
    pub fn cell_metrics(window: &Window, cx: &App) -> (Pixels, Pixels) {
        typography::cell_metrics(window, cx)
    }

    pub(crate) fn startup_cell_metrics_at_scale(scale: f32, cx: &App) -> (Pixels, Pixels) {
        typography::startup_cell_metrics_at_scale(scale, cx)
    }

    /// 终端 mode 只读当前不可变帧；无帧时使用空 mode。
    pub(super) fn term_mode(&self) -> TermMode {
        self.frame
            .as_ref()
            .map(|frame| *frame.mode())
            .unwrap_or_default()
    }

    fn send_worker_command(&self, command: Msg) -> Result<(), super::registry::RegistryError> {
        self.binding
            .as_ref()
            .ok_or(super::registry::RegistryError::TerminalNotFound)?
            .send(command)
    }

    /// 命令学习开关；全局设置缺失时按默认开启。
    fn command_learning_enabled(cx: &Context<'_, Self>) -> bool {
        cx.try_global::<crate::app_shell::config::Settings>()
            .is_none_or(|settings| settings.learn_commands)
    }

    /// 目录学习开关；与命令采集独立。
    fn directory_learning_enabled(cx: &Context<'_, Self>) -> bool {
        cx.try_global::<crate::app_shell::config::Settings>()
            .is_none_or(|settings| settings.learn_directories)
    }

    fn selected_text(&self) -> Option<&str> {
        if self.selection_cleared {
            return None;
        }
        self.frame
            .as_ref()
            .and_then(|frame| frame.selection_text())
            .filter(|text| !text.is_empty())
    }

    /// 右键菜单的复制项启用事实；只读当前帧选区。
    pub(crate) fn has_selection(&self) -> bool {
        self.selected_text().is_some()
    }

    /// 帧是唯一网格读取口；提示符回显同步驱动本地行镜像。
    fn adopt_frame(&mut self, frame: Arc<TerminalFrame>) {
        if frame.mode().intersects(TermMode::ALT_SCREEN | TermMode::VI) {
            self.shell_line.invalidate();
            // 备用屏/VI 立即夺走输入镜像；候选必须在同一次采纳内失效，
            // 不能等到下一帧的事件比较。
            self.cancel_completion();
        } else if let Some(prompt) = frame.prompt() {
            let previous_epoch = self.shell_line.prompt_epoch();
            self.shell_line
                .observe_prompt(prompt.epoch(), prompt.echo());
            if previous_epoch != Some(prompt.epoch()) {
                // 新提示符边界开启新的输入实例；上一条行的在途计算与候选
                // 都不再属于当前输入。
                self.cancel_completion();
            }
        } else {
            self.shell_line.invalidate();
            self.cancel_completion();
        }
        self.frame = Some(frame);
        self.inject_agent_resume_if_ready();
    }

    /// 事件白集:每条臂的归属见改造节;新增事件
    /// 消费须先查归属表,不在此自由发挥。
    pub(super) fn process_event(&mut self, event: TermEvent, cx: &mut Context<'_, Self>) {
        let cwd_changed = cwd_report::apply(&mut self.cwd, &event);
        match event {
            TermEvent::Frame(frame) => {
                // 输入身份 = 行文本 + revision；回显使镜像重新可信时文本
                // 可能不变，revision 也可能不变，二者都要参与比较。
                let before = (
                    self.shell_line.revision(),
                    self.shell_line.completion_line().map(str::to_owned),
                );
                self.adopt_frame(frame);
                if self.terminal_search.is_some() {
                    self.refresh_terminal_search_from_frame(cx);
                }
                if self.output_visible {
                    cx.notify();
                }
                if before
                    != (
                        self.shell_line.revision(),
                        self.shell_line.completion_line().map(str::to_owned),
                    )
                {
                    self.refresh_suggestion(cx);
                }
            }
            TermEvent::Wakeup => {
                if self.output_visible {
                    cx.notify();
                }
            }
            TermEvent::MouseCursorDirty => {
                cx.notify();
            }
            TermEvent::CursorBlinkingChange => self.restart_cursor_blink(cx),
            TermEvent::Title(title) => {
                if cwd_changed
                    && self.shell_line.completion_line().is_some()
                    && Self::directory_learning_enabled(cx)
                    && let Some(session) = &self.completion_session
                {
                    session.record_directory(&self.cwd);
                }
                self.set_title(title, cx);
            }
            TermEvent::ResetTitle => {
                self.set_title(String::new(), cx);
            }
            TermEvent::PtyWrite(text) => self.write_bytes(text.into_bytes()),
            // OSC 52 只写不读：隐藏项目永远拒绝；非聚焦写入还需显式设置。
            TermEvent::ClipboardStore(_, text) => {
                const MAX_OSC52_BYTES: usize = 1024 * 1024;
                let unfocused_allowed = cx
                    .try_global::<Settings>()
                    .is_some_and(|settings| settings.osc52_unfocused);
                let focused = self.cursor_window_active && self.cursor_pane_focused;
                if self.output_visible
                    && (focused || unfocused_allowed)
                    && text.len() <= MAX_OSC52_BYTES
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            TermEvent::ClipboardLoad(_, _) => {
                // 不读取系统剪贴板，也不向请求方返回空串伪装成功。
            }
            TermEvent::ColorRequest(index, formatter) => {
                let reply = self.frame.as_ref().map(|frame| {
                    self.palette
                        .query_reply(index, &frame.render().color_overrides)
                });
                if let Some(rgb) = reply {
                    self.write_bytes(formatter(rgb).into_bytes());
                }
            }
            TermEvent::TextAreaSizeRequest(formatter) => {
                self.write_bytes(formatter(self.window_size).into_bytes());
            }
            TermEvent::ChildExit(code) => {
                self.mark_exited(format!("进程已退出({code:?})"), cx);
            }
            TermEvent::PtyFailure(reason) => {
                self.mark_exited(format!("PTY 故障:{reason}"), cx);
            }
            TermEvent::Exit => {
                self.mark_exited(String::from("会话已结束"), cx);
            }
            TermEvent::CwdReport { trusted, .. } => {
                // 标准 OSC 7 / 9;9 的目录上报:cwd 变了必须发 TitleChanged,
                // `on_terminal_event` 才会 `cx.notify()` 重绘 tab 标题。
                if cwd_changed {
                    // 目录 frecency 只记真实提示符边界上的上报；
                    // 命令执行中或备用屏输出可伪造 OSC 7，不得进入学习库。
                    if trusted
                        && Self::directory_learning_enabled(cx)
                        && let Some(session) = &self.completion_session
                    {
                        session.record_directory(&self.cwd);
                    }
                    cx.emit(TerminalViewEvent::TitleChanged);
                    cx.notify();
                }
            }
            // 命令边界:OSC 133;C/D 推进 agent 生命周期。屏幕采样仍走
            // workspace 的 1 Hz 看门狗。
            TermEvent::CommandStart => {
                self.begin_command_title();
                self.command_started_at
                    .get_or_insert_with(std::time::Instant::now);
                // 注入/恢复命令没有本地行镜像；命令开始信号仍须送达宿主，
                // 否则 Agent 生命周期与屏幕兜底无法重新武装。
                if let Some(line) = self.shell_line.command_start()
                    && self.running_program.is_none()
                {
                    self.running_program = crate::suggest::extract_program(&line);
                }
                self.command_observed = true;
                cx.emit(TerminalViewEvent::CommandStarted);
            }
            TermEvent::CommandDone { exit_code } => {
                if self.command_observed {
                    self.command_observed = false;
                    let duration = self
                        .command_started_at
                        .take()
                        .map_or(std::time::Duration::ZERO, |started| started.elapsed());
                    let program = self.running_program.clone();
                    if let Some(line) = self.shell_line.command_done() {
                        if Self::command_learning_enabled(cx)
                            && let Some(session) = &self.completion_session
                            && let Some(shell) = self
                                .exec_context
                                .as_ref()
                                .and_then(crate::completion::PaneExecContext::shell_program)
                        {
                            session.record_command(shell, &line, &self.cwd);
                        }
                        cx.emit(TerminalViewEvent::CommandSubmitted(line));
                    }
                    self.running_program = None;
                    self.finish_command_title(cx);
                    cx.emit(TerminalViewEvent::CommandFinished(CommandCompletion {
                        exit_code,
                        duration,
                        program,
                    }));
                } else {
                    // PowerShell 集成在每个提示符先发 D；未见 C 的 D 只是
                    // 提示符边界，不得清标题、记录或产生完成通知。
                    cx.emit(TerminalViewEvent::PromptBoundary);
                }
            }
            // BEL 与 OSC 9 都进入唯一通知漏斗；程序名只作来源分类。
            // BEL 的响声与视觉通道由设置 `bell` 独立门控。
            TermEvent::Notify(_) | TermEvent::Bell => {
                let bell_mode = cx
                    .try_global::<crate::app_shell::config::Settings>()
                    .map(|settings| settings.bell)
                    .unwrap_or_default();
                if matches!(event, TermEvent::Bell) && bell_channels(bell_mode).1 {
                    crate::platform::notifications::bell();
                }
                if let Some(notification) =
                    notification_for_event(&event, self.running_program.as_deref(), bell_mode)
                {
                    cx.emit(TerminalViewEvent::Notification(notification));
                }
            }
            // OSC 9;4:程序自报任务进度。解析层不收窄状态码,宽容映射收在
            // 消费层(`taskbar::TaskProgress::from_osc`):规范外码归清除。
            // 视图不持有进度镜像——去重与清除状态机都在工作区;这里再存
            // 一份,「清除后程序重发同值」会被错误去重。
            TermEvent::Progress { state, value } => {
                cx.emit(TerminalViewEvent::ProgressChanged(
                    crate::taskbar::TaskProgress::from_osc(state, value),
                ));
            }
            TermEvent::InlineImage { .. } => {}
            TermEvent::UserVar { .. } => {}
        }
        if cwd_changed {
            // cwd 属于补全请求身份；旧目录候选与后台结果都必须失效。
            self.refresh_suggestion(cx);
        }
    }

    /// 测试专用:把一条终端事件喂进事件白集(生产入口 = 会话泵)。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn feed_event_for_test(&mut self, event: TermEvent, cx: &mut Context<'_, Self>) {
        self.process_event(event, cx);
    }

    /// 测试专用:读取尚未注入的 Agent 命令原文。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn pending_agent_command_for_test(&self) -> Option<&str> {
        self.pending_resume
            .as_ref()
            .map(|pending| pending.command.as_str())
    }

    fn set_title(&mut self, title: String, cx: &mut Context<'_, Self>) {
        if self.title == title {
            return;
        }
        self.title = title;
        cx.emit(TerminalViewEvent::TitleChanged);
        cx.notify();
    }

    /// OSC 133;C：在命令真正运行前冻结当时的 OSC 标题。
    fn begin_command_title(&mut self) {
        if !self.command_title_active {
            self.title_snapshot = (!self.title.is_empty()).then(|| self.title.clone());
        }
        self.command_title_active = true;
    }

    /// OSC 133;D：恢复命令前标题；无快照时回到空标题。
    fn finish_command_title(&mut self, cx: &mut Context<'_, Self>) {
        if !self.command_title_active {
            return;
        }
        self.command_title_active = false;
        let restored = self.title_snapshot.take().unwrap_or_default();
        self.set_title(restored, cx);
    }

    /// Agent 会话结束：没有命令边界时同样撤销 agent 标题。
    pub(crate) fn restore_title_after_agent(&mut self, cx: &mut Context<'_, Self>) {
        if self.command_title_active && self.running_program.is_some() {
            // 已有更新的 agent 命令在运行，迟到结束事件不得改写当前标题。
            return;
        }
        if self.command_title_active {
            self.finish_command_title(cx);
        } else {
            self.set_title(String::new(), cx);
        }
    }

    /// `Exited` 只对宿主发一次;重复的退出信号(ChildExit 之后必然跟 Exit)
    /// 只更新文案。
    fn mark_exited(&mut self, message: String, cx: &mut Context<'_, Self>) {
        // 进程退出使已开始但未闭合的执行也永久取消，迟到的 Done 不得采集。
        self.shell_line.interrupt();
        // 输入能力退休后任何补全都失去输入事实；候选与在途计算一并停止。
        self.cancel_completion();
        self.pending_resume = None;
        self.title_snapshot = None;
        self.command_title_active = false;
        self.set_title(String::new(), cx);
        if let Some(binding) = &self.binding
            && let Err(error) = binding.mark_process_exited()
        {
            log::warn!("终端退出状态未能写入 Registry: {error}");
        }
        if self.exited.is_none() {
            self.exited = Some(message);
            cx.emit(TerminalViewEvent::Exited);
        }
        cx.notify();
    }

    /// 项目可见性只门控输出重绘，不暂停会话泵或终端解析。
    pub(crate) fn set_output_visible(&mut self, visible: bool, cx: &mut Context<'_, Self>) {
        if self.output_visible == visible {
            return;
        }
        self.output_visible = visible;
        if visible {
            // 隐藏期间会话泵持续推进；重新可见时主动补一帧最新画面。
            cx.notify();
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn has_live_worker(&self) -> bool {
        self.binding
            .as_ref()
            .is_some_and(TerminalBinding::is_current)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn worker_is_retired(&self) -> bool {
        !self.has_live_worker()
    }

    /// 组合态单一写点：字段与全局 IME 闸门同步，命令拦截器只读全局。
    fn set_marked_text(&mut self, text: Option<String>, cx: &mut Context<'_, Self>) {
        self.marked_text = text;
        let active = self.marked_text.is_some();
        let mut state = cx
            .try_global::<super::ImeComposition>()
            .copied()
            .unwrap_or_default();
        if state.active != active {
            state.active = active;
            cx.set_global(state);
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) const fn has_error(&self) -> bool {
        self.error.is_some()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn notice_for_test(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn install_test_worker(
        &mut self,
        registry: &Rc<RefCell<super::registry::TerminalRegistry>>,
        terminal_id: slterm_workspace::TerminalId,
        session: session::TerminalSession,
    ) {
        let target = registry
            .borrow_mut()
            .launch(terminal_id, || Ok::<_, std::io::Error>(session))
            .expect("测试 worker 身份必须唯一");
        self.frame = Some(Arc::new(
            registry.borrow().capture_frame(target, 0).unwrap(),
        ));
        self.binding = Some(TerminalBinding::new(registry, target));
        self.selection_cleared = false;
        self.error = None;
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn feed_test_bytes(&mut self, bytes: &[u8]) {
        if let Some(binding) = &self.binding {
            binding.feed_test_bytes(bytes).unwrap();
        }
        self.refresh_test_frame();
        if let Some(search) = &mut self.terminal_search {
            search.invalidate();
        }
        self.terminal_search_task = None;
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_test_selection(&mut self, selection: slterm_terminal::selection::Selection) {
        if let Some(binding) = &self.binding {
            binding
                .apply_test_command(&Msg::Select(
                    slterm_terminal::selection::SelectionCommand::Set(Some(selection)),
                ))
                .unwrap();
        }
        self.refresh_test_frame();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn refresh_test_frame(&mut self) {
        let revision = self
            .frame
            .as_ref()
            .map(|frame| frame.revision().saturating_add(1))
            .unwrap_or(0);
        if let Some(binding) = &self.binding {
            let frame = binding.capture_test_frame(revision).unwrap();
            self.adopt_frame(Arc::new(frame));
        }
        self.selection_cleared = false;
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn pump_test_worker(&mut self, receiver: &std::sync::mpsc::Receiver<Msg>) {
        let mut changed = false;
        while let Ok(command) = receiver.try_recv() {
            if let Some(binding) = &self.binding {
                changed |= binding.apply_test_command(&command).unwrap();
            }
        }
        if changed {
            self.refresh_test_frame();
        }
    }

    /// 应用测试已显式取出的 worker 命令；用于先断言命令集再结算显示状态。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn apply_test_worker_command(&mut self, command: &Msg) {
        if let Some(binding) = &self.binding {
            binding.apply_test_command(command).unwrap();
        }
        self.refresh_test_frame();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn mark_test_exited(&mut self, cx: &mut Context<'_, Self>) {
        self.mark_exited("测试进程退出".to_owned(), cx);
    }

    /// 测试专用：最新帧的纯文本，用于真实事件泵路径的内容断言。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn frame_text_for_test(&self) -> String {
        self.frame
            .as_ref()
            .map(|frame| {
                frame
                    .render()
                    .segments
                    .iter()
                    .flat_map(|segment| &segment.cells)
                    .map(|cell| cell.text.as_str())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn has_reconnect_separator(&self) -> bool {
        self.frame.as_ref().is_some_and(|frame| {
            frame
                .render()
                .box_glyphs
                .iter()
                .any(|glyph| glyph.ch == '─')
        })
    }

    pub(crate) const fn used_cwd_fallback(&self) -> bool {
        self.cwd_fallback
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) const fn is_exited(&self) -> bool {
        self.exited.is_some()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) const fn output_visible(&self) -> bool {
        self.output_visible
    }

    fn write_bytes(&self, bytes: Vec<u8>) {
        if let Err(error) = self.send_worker_command(Msg::Input(std::borrow::Cow::Owned(bytes))) {
            log::warn!("终端命令发送失败: {error}");
        }
    }

    /// 文件树拖放落点(交界 43):路径文本直写 PTY。
    ///
    /// 不走 bracketed-paste 哨兵:载荷是「路径 + 尾随空格」的粘贴形态,
    /// 没有换行,也不该被当成一段粘贴文本(哨兵会改变部分 shell 的行编辑
    /// 行为)。引用/控制字符规则由文件树拖放接入方单点处理。
    #[allow(dead_code)] // 文件树拖放由文件与 Git 阶段接入。
    pub(crate) fn drop_path_text(&mut self, bytes: Vec<u8>, cx: &mut Context<'_, Self>) {
        self.write_input(bytes, cx);
    }

    /// Runtime 原始输入：显式写入 PTY，不追加回车，也不做用户编辑镜像更新。
    ///
    /// 代次与存活校验由调用方在命令前完成；worker 仍会拒绝已退出进程。
    pub(crate) fn runtime_input(
        &mut self,
        bytes: Vec<u8>,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::registry::RegistryError> {
        let result = self.send_worker_command(Msg::Input(std::borrow::Cow::Owned(bytes)));
        if result.is_ok() {
            self.restart_cursor_blink(cx);
        }
        result
    }

    /// 最近发布帧的代次；无帧时为 0。Runtime 等待只读该值。
    pub(crate) fn runtime_revision(&self) -> u64 {
        self.frame
            .as_ref()
            .map(|frame| frame.revision())
            .unwrap_or(0)
    }

    /// Runtime 只读文本快照：命令进入唯一 worker，等待由后台读取方完成。
    pub(crate) fn runtime_text_snapshot(
        &self,
    ) -> Result<
        std::sync::mpsc::Receiver<slterm_terminal::term::TextSnapshot>,
        super::registry::RegistryError,
    > {
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        self.send_worker_command(Msg::ReadText { reply })?;
        Ok(response)
    }

    /// 输入后回到底部并请求重绘。
    fn write_input(&mut self, bytes: Vec<u8>, cx: &mut Context<'_, Self>) {
        let preserves_prompt = super::event_mailbox::preserves_native_prompt(&bytes);
        for command in [
            Msg::Scroll(Scroll::Bottom),
            Msg::Select(slterm_terminal::selection::SelectionCommand::Clear),
        ] {
            if let Err(error) = self.send_worker_command(command) {
                log::warn!("终端输入前显示命令发送失败: {error}");
            }
        }
        self.selection_cleared = true;
        let result = if bytes.is_empty() {
            Ok(())
        } else {
            self.send_worker_command(Msg::Input(std::borrow::Cow::Owned(bytes)))
        };
        match result {
            Err(error) => log::warn!("终端输入发送失败: {error}"),
            Ok(()) => {
                if let Some(binding) = &self.binding
                    && let Err(error) = binding.observe_input(preserves_prompt)
                {
                    log::warn!("终端输入镜像更新失败: {error}");
                }
            }
        }
        self.restart_cursor_blink(cx);
        cx.notify();
    }

    fn cursor_should_blink(&self) -> bool {
        self.frame.as_ref().is_some_and(|frame| {
            let mode = frame.mode();
            cursor_blink_allowed(
                frame.cursor_style().blinking,
                mode.contains(TermMode::VI),
                mode.contains(TermMode::SHOW_CURSOR),
                self.marked_text.is_some(),
                self.cursor_window_active,
                self.cursor_pane_focused,
            )
        })
    }

    pub(super) fn restart_cursor_blink(&mut self, cx: &mut Context<'_, Self>) {
        let epoch =
            restart_cursor_blink_phase(&mut self.cursor_visible, &mut self.cursor_blink_epoch);
        // 重启即替换旧循环；旧任务句柄 drop 后不得再访问本视图。
        self._cursor_blink_task = None;
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            loop {
                executor.timer(Self::CURSOR_BLINK_INTERVAL).await;
                let keep = this.update(cx, |view, cx| {
                    if view.cursor_blink_epoch != epoch {
                        return false;
                    }
                    if !view.cursor_should_blink() {
                        if !view.cursor_visible {
                            view.cursor_visible = true;
                            cx.notify();
                        }
                        return false;
                    }
                    view.cursor_visible = !view.cursor_visible;
                    cx.notify();
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        });
        self._cursor_blink_task = Some(task);
        cx.notify();
    }

    pub(crate) fn pty_window_size(&self) -> WindowSize {
        self.window_size
    }

    pub fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    pub fn grid_rows(&self) -> usize {
        self.rows
    }

    pub fn grid_cols(&self) -> usize {
        self.cols
    }

    /// 复制选区并返回是否实际写入剪贴板。`notify` 表示显式复制
    /// (Ctrl+Shift+C/右键):成功后清除选区并给 §5.2 对勾反馈;
    /// copy_on_select 刻意静默且保留选区,避免鼠标抬手后立刻失去视觉反馈。
    pub fn copy_selection(
        &mut self,
        notify: bool,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(text) = self.selected_text().map(str::to_owned) else {
            return false;
        };

        cx.write_to_clipboard(ClipboardItem::new_string(text));
        if notify {
            // 原始按键可能紧接着再次到来;本地撤销旧帧选区,下一次 Copy 才能按
            // 「未处理」传播回终端,而不是重复复制并再次弹反馈。
            self.selection_cleared = true;
            if let Err(error) = self.send_worker_command(Msg::Select(
                slterm_terminal::selection::SelectionCommand::Clear,
            )) {
                log::warn!("复制后清选区命令发送失败: {error}");
            }
            self.copy_feedback
                .mark_copied(cx, |view| &mut view.copy_feedback);
            cx.notify();
        }
        true
    }

    /// 粘贴入口：超限直接拒绝；任何含换行或危险控制字符的内容经异步确认。
    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        const MAX_PASTE_BYTES: usize = 10 * 1024 * 1024;
        if self.pending_paste_task.is_some() {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let language = cx
            .try_global::<Settings>()
            .map(|settings| settings.language)
            .unwrap_or_else(|| Settings::default().language);
        if text.len() > MAX_PASTE_BYTES {
            self.notice = Some(language.text(Message::TerminalPasteTooLarge).to_owned());
            cx.notify();
            return;
        }
        let confirm = cx
            .try_global::<Settings>()
            .is_none_or(|settings| settings.multiline_paste_confirm)
            && paste_requires_confirmation(&text);
        if !confirm {
            self.paste_now_impl(&text, true, cx);
            return;
        }
        let dangerous = text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'));
        let mut details = Vec::new();
        if dangerous {
            details.push(
                language
                    .text(Message::TerminalPasteConfirmDanger)
                    .to_owned(),
            );
        }
        if text.contains(['\r', '\n']) {
            let lines = text.lines().count().max(1).to_string();
            details.push(language.format(Message::TerminalPasteConfirmLines, &[("lines", &lines)]));
        }
        let detail = details.join("\n");
        let title = language.text(Message::TerminalPasteConfirmTitle).to_owned();
        let accept = language.text(Message::TerminalPasteConfirm).to_owned();
        let cancel = language.text(Message::TerminalPasteCancel).to_owned();
        let target = self.binding.as_ref().map(TerminalBinding::target);
        let response = window.prompt(
            PromptLevel::Warning,
            title.as_str(),
            Some(detail.as_str()),
            &[accept.as_str(), cancel.as_str()],
            cx,
        );
        self.pending_paste_task = Some(cx.spawn(async move |this, cx| {
            let answer = response.await;
            let _ = this.update(cx, |view, cx| {
                view.pending_paste_task = None;
                let same_process = target == view.binding.as_ref().map(TerminalBinding::target);
                if answer == Ok(0) && same_process && view.exited.is_none() {
                    view.paste_now_impl(&text, true, cx);
                }
            });
        }));
    }
    fn paste_now_impl(&mut self, text: &str, emit: bool, cx: &mut Context<'_, Self>) {
        let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
        let bytes = if self.term_mode().contains(TermMode::BRACKETED_PASTE) {
            let mut b = b"\x1b[200~".to_vec();
            // 过滤粘贴内容里的收尾哨兵,防止注入截断。
            b.extend_from_slice(normalized.replace("\x1b[201~", "").as_bytes());
            b.extend_from_slice(b"\x1b[201~");
            b
        } else {
            normalized.into_bytes()
        };
        if emit {
            self.note_text_input(text, cx);
            self.write_user_text(text.to_owned(), true, bytes, cx);
        } else {
            self.write_input(bytes, cx);
        }
    }

    /// 键位分发:白名单按改造节 3。分发判定唯一点 = 本函数的
    /// 快捷键层;编码器(`keymap`)零特例——Ctrl+C 不在快捷键层出现,
    /// ctrl_char('c')=0x03 经编码器恒透传(定位约束 7)。
    fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        // IME 组合和 Windows 原生窗口快捷键不编码、不拦截。GPUI Windows
        // 在 `stop_propagation` 后会跳过 `TranslateMessage`/`DispatchMessage`,
        // 必须保留输入法组合、窗口关闭和系统菜单的默认处理。
        if self.marked_text.is_some() || keymap::is_native_window_shortcut(&event.keystroke) {
            return;
        }
        let ks = &event.keystroke;
        let mods = &ks.modifiers;

        if mods.control && mods.shift && ks.key == "f" {
            self.open_terminal_search(cx);
            cx.stop_propagation();
            return;
        }
        if self.terminal_search.is_some() && self.handle_terminal_search_key(event, cx) {
            return;
        }

        // 终端惯例快捷键优先于编码器。
        if mods.shift && !mods.control && !mods.alt && ks.key == "insert" {
            // 退出后粘贴不再写 PTY；只读快捷键不受影响。
            if self.exited.is_none() {
                self.paste(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if mods.control && mods.shift {
            match ks.key.as_str() {
                "a" => {
                    // 全选覆盖回滚与屏幕；只改 worker 选区，不写 PTY。
                    self.selection_cleared = false;
                    if let Err(error) = self.send_worker_command(Msg::Select(
                        slterm_terminal::selection::SelectionCommand::SelectAll,
                    )) {
                        log::warn!("终端全选命令发送失败: {error}");
                    }
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "c" => {
                    // 默认语义:无选区也 stop_propagation 静默吞——
                    // 复制键永不入 PTY;负反馈/透传中断的权衡见待沉淀决策。
                    self.copy_selection(true, window, cx);
                    cx.stop_propagation();
                    return;
                }
                "v" => {
                    if self.exited.is_none() {
                        self.paste(window, cx);
                        cx.stop_propagation();
                    }
                    return;
                }
                // 应用级快捷键(新建/关闭 Tab、分屏、缩放等):不编码、不拦截,
                // 让按键冒泡到 workspace 的 action 绑定。少写一个键位,症状就是
                // 「快捷键没反应」外加一串 CSI 序列被打进 PTY。
                "t" | "w" | "b" | "p" | "d" | "s" | "g" | "o" | "enter" | "pageup" | "pagedown" => {
                    return;
                }
                _ => {}
            }
        }
        // 工作区切 tab(ctrl+tab / ctrl+shift+tab)优先于补全，不编码进 PTY。
        if mods.control && !mods.alt && ks.key.as_str() == "tab" {
            return;
        }
        let mode = self.term_mode();

        // Shift 扩选：方向键、翻页与行首尾都只移动 worker 选区端点，
        // 不写 PTY；备用屏无回滚，端点会被夹在当前画面内。
        if mods.shift && !mods.control && !mods.alt {
            let motion = match ks.key.as_str() {
                "left" => Some(slterm_terminal::selection::SelectionMotion::Left),
                "right" => Some(slterm_terminal::selection::SelectionMotion::Right),
                "up" => Some(slterm_terminal::selection::SelectionMotion::Up),
                "down" => Some(slterm_terminal::selection::SelectionMotion::Down),
                "pageup" => Some(slterm_terminal::selection::SelectionMotion::PageUp),
                "pagedown" => Some(slterm_terminal::selection::SelectionMotion::PageDown),
                "home" => Some(slterm_terminal::selection::SelectionMotion::Home),
                "end" => Some(slterm_terminal::selection::SelectionMotion::End),
                _ => None,
            };
            if let Some(motion) = motion {
                self.selection_cleared = false;
                if let Err(error) = self.send_worker_command(Msg::Select(
                    slterm_terminal::selection::SelectionCommand::Extend(motion),
                )) {
                    log::warn!("终端扩选命令发送失败: {error}");
                }
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }

        // 子进程退出后只保留只读能力：复制、搜索与回滚已在上方处理，
        // 其余按键不得进入补全或编码器写 PTY。
        if self.exited.is_some() {
            return;
        }
        // 补全导航/接受优先于普通键编码;消费按键时不进入编码器。
        if self.handle_completion_key(&ks.key, mods, cx) {
            cx.stop_propagation();
            return;
        }
        // 分屏焦点导航(ctrl+alt+方向)同样冒泡给 workspace,不编码成
        // CSI 1;7 序列。
        if mods.control && mods.alt && matches!(ks.key.as_str(), "left" | "right" | "up" | "down") {
            return;
        }

        // 编码器路径:Some(bytes) → 写 PTY + 上报语义输入;None(纯文本键)
        // 落 IME 管道(`replace_text_in_range` → write_user_text)照旧。
        // `running_program` 恒 None——agent 检测归 AI 集成域,签名留位。
        if let Some(bytes) = keymap::encode_for_program(ks, &mode, None) {
            keymap::trace_enter(ks, &mode, &bytes);
            // 按键镜像只更新输入快照;候选重算在后台,不占按键热路径。
            self.note_text_key(ks, cx);
            self.write_user_key(ks.clone(), bytes, cx);
            cx.stop_propagation();
        }
    }

    /// 截住组件 Root 的 Tab 焦点遍历后回灌既有终端按键路径:合成的 tab
    /// 按键仍走 `on_key_down` 全链(同一编码器,无第二套按键语义)。
    fn dispatch_terminal_tab(
        &mut self,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let modifiers = gpui::Modifiers {
            shift,
            ..Default::default()
        };
        self.on_key_down(
            &KeyDownEvent {
                keystroke: gpui::Keystroke {
                    modifiers,
                    key: "tab".to_owned(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            },
            window,
            cx,
        );
    }

    fn on_terminal_tab(
        &mut self,
        _: &TerminalTab,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.dispatch_terminal_tab(false, window, cx);
    }

    fn on_terminal_back_tab(
        &mut self,
        _: &TerminalBackTab,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.dispatch_terminal_tab(true, window, cx);
    }

    fn marked_utf16_len(&self) -> usize {
        self.marked_text
            .as_deref()
            .map(|t| t.encode_utf16().count())
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod term_ownership_tests {
    #[test]
    fn terminal_view_never_locks_or_directly_accesses_the_live_grid() {
        for source in [
            include_str!("view.rs"),
            include_str!("view/pointer.rs"),
            include_str!("view/layout.rs"),
            include_str!("view/startup.rs"),
            include_str!("view/broadcast.rs"),
            include_str!("view/completion.rs"),
            include_str!("view/cwd_report.rs"),
            include_str!("view/restore.rs"),
            include_str!("view/search.rs"),
            include_str!("view/typography.rs"),
        ] {
            for forbidden in [concat!("session.", "term"), concat!(".term.", "lock")] {
                assert!(
                    !source.contains(forbidden),
                    "视图不得直接访问 worker 网格: {forbidden}"
                );
            }
        }
    }

    /// BEL 模式决定视觉通知与系统响声两条通道，且可同时成立。
    #[test]
    fn bell_mode_selects_visual_and_audible_channels() {
        use slterm_settings::BellModeName;
        assert_eq!(super::bell_channels(BellModeName::None), (false, false));
        assert_eq!(super::bell_channels(BellModeName::Visual), (true, false));
        assert_eq!(super::bell_channels(BellModeName::Audible), (false, true));
        assert_eq!(super::bell_channels(BellModeName::Both), (true, true));
    }

    /// BEL 与 OSC 9 进入同一通知漏斗；其他事件不产生通知。
    #[test]
    fn bell_and_osc9_feed_the_notification_funnel() {
        let bell = super::notification_for_event(
            &super::TermEvent::Bell,
            Some("claude"),
            slterm_settings::BellModeName::Both,
        )
        .expect("BEL 必须产生通知");
        assert!(matches!(
            bell,
            crate::notify::Notification::Bell {
                program: Some(program)
            } if program == "claude"
        ));
        let text = super::notification_for_event(
            &super::TermEvent::Notify("done".to_owned()),
            Some("codex"),
            slterm_settings::BellModeName::None,
        )
        .expect("OSC 9 必须产生通知");
        assert!(matches!(
            text,
            crate::notify::Notification::Text { body, program: Some(program) }
                if body == "done" && program == "codex"
        ));
        assert!(
            super::notification_for_event(
                &super::TermEvent::Bell,
                Some("claude"),
                slterm_settings::BellModeName::None,
            )
            .is_none(),
            "bell=none 不得产生通知"
        );
        assert!(
            super::notification_for_event(
                &super::TermEvent::Exit,
                Some("claude"),
                slterm_settings::BellModeName::Both,
            )
            .is_none(),
            "其他终端事件不得产生通知"
        );
    }
}

impl EventEmitter<TerminalViewEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl gpui::EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _range: std::ops::Range<usize>,
        _adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<UTF16Selection> {
        // 终端没有文本框语义的选区;返回折叠选区让 IME 把组合文本插在光标处。
        let len = self.marked_utf16_len();
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked_text
            .as_ref()
            .map(|_| 0..self.marked_utf16_len())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) {
        let had_marked = self.marked_text.is_some();
        self.set_marked_text(None, cx);
        if had_marked {
            self.restart_cursor_blink(cx);
        } else {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.terminal_search.is_some() {
            self.set_marked_text(None, cx);
            self.terminal_search_input(text, cx);
            cx.notify();
            return;
        }
        let had_marked_text = self.marked_text.is_some();
        self.set_marked_text(None, cx);
        if !text.is_empty() && self.exited.is_none() {
            self.note_text_input(text, cx);
            self.write_user_text(text.to_owned(), false, text.as_bytes().to_vec(), cx);
        } else if had_marked_text {
            self.restart_cursor_blink(cx);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<std::ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let marked_text = if new_text.is_empty() {
            None
        } else {
            Some(new_text.to_string())
        };
        if self.marked_text == marked_text {
            cx.notify();
        } else {
            self.set_marked_text(marked_text, cx);
            self.restart_cursor_blink(cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.ime_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let mut root = div()
            .id("slterm-terminal")
            .debug_selector(|| "slterm-terminal".to_owned())
            .key_context(KEY_CONTEXT)
            .size_full()
            // 终端卡底色取调色板 background(单层铺底;单元格自身的
            // 背景绘制在其上,不做二次 alpha 叠加)。
            .bg(self.palette.background)
            .relative()
            .overflow_hidden()
            // 卡内呼吸边距,对齐上游网格 reserve 的换算值:上下 8、左右 12。
            // 网格因此不贴边;padding 区点击由 grid_point 的钳制兜底。
            // 注意:startup_geometry 的 chrome 垂直量(34+16+16+2)与本
            // padding 同链——改这里必须同步改 windowing/startup_geometry.rs。
            .py(crate::app_shell::ui_scale::px(8.0))
            .px(crate::app_shell::ui_scale::px(12.0))
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_terminal_tab))
            .on_action(cx.listener(Self::on_terminal_back_tab))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_middle_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            // 拖出终端范围松手的兜底(含拖到窗口外):见 on_mouse_up_out。
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_right_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_middle_up))
            .on_scroll_wheel(cx.listener(Self::on_scroll));

        // 启动失败没有可保留的画面；重连失败必须保留最后画面与重试入口。
        let fatal_error = self.error.as_ref().filter(|_| self.frame.is_none());
        if let Some(error) = fatal_error {
            root = root.child(
                div()
                    .p_4()
                    .debug_selector(|| "slterm-terminal-error".to_owned())
                    .child(error.clone()),
            );
        } else {
            root = root.child(TerminalElement::new(cx.entity()));
            if let Some(search) = &self.terminal_search {
                let current = search.selected.map_or(0, |index| index + 1);
                root = root.child(
                    div()
                        .id("slterm-terminal-search")
                        .debug_selector(|| "slterm-terminal-search".to_owned())
                        .absolute()
                        .top(crate::app_shell::ui_scale::px(8.0))
                        .right(crate::app_shell::ui_scale::px(8.0))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(self.palette.dim_foreground.opacity(0.6))
                        .bg(self.palette.background.opacity(0.96))
                        .text_sm()
                        .text_color(self.palette.foreground)
                        .child(format!(
                            "搜索：{}  {}/{}{}",
                            search.query,
                            current,
                            search.matches.len(),
                            if search.truncated { "+" } else { "" }
                        )),
                );
            }
            // 底部浮层统一收进 bottom 锚定的 flex column:自上而下为
            // 补全弹窗、AI 建议条、退出横幅。列式布局保证两者并存时永不
            // 重叠——AI 条换行变高时,弹窗整体上移。
            let mut bottom_stack = div()
                .id("slterm-bottom-stack")
                .debug_selector(|| "slterm-bottom-stack".to_owned())
                .absolute()
                .bottom(crate::app_shell::ui_scale::px(8.0))
                .left(crate::app_shell::ui_scale::px(8.0))
                .right(crate::app_shell::ui_scale::px(8.0))
                .flex()
                .flex_col()
                .items_start()
                .gap(crate::app_shell::ui_scale::px(8.0));
            // 补全弹窗:与 ghost 同源候选;渲染只读状态。
            if !self.suggest.completion_items.is_empty() {
                let language = cx
                    .try_global::<Settings>()
                    .map(|settings| settings.language)
                    .unwrap_or_else(|| Settings::default().language);
                let mut list = div()
                    .id("slterm-completion-popup")
                    .debug_selector(|| "slterm-completion-popup".to_owned())
                    .w(crate::app_shell::ui_scale::px(420.0))
                    .max_h(crate::app_shell::ui_scale::px(220.0))
                    .overflow_hidden()
                    .rounded_md()
                    .border_1()
                    .border_color(self.palette.dim_foreground.opacity(0.6))
                    .bg(self.palette.background.opacity(0.96))
                    .text_sm()
                    .text_color(self.palette.foreground)
                    .flex()
                    .flex_col();
                for (index, item) in self.suggest.completion_items.iter().take(8).enumerate() {
                    let selected = self.suggest.completion_selected == Some(index);
                    list = list.child(
                        div()
                            .px_2()
                            .py_1()
                            .when(selected, |row| row.bg(self.palette.selection))
                            .child(format!(
                                "{}  [{}]",
                                item.label,
                                language.text(completion_kind_message(item.kind))
                            )),
                    );
                }
                bottom_stack = bottom_stack.child(list);
            }
            // 重连等可恢复失败：错误与画面并存，重试入口不被错误态吞掉。
            if let Some(error) = &self.error {
                bottom_stack = bottom_stack.child(
                    div()
                        .debug_selector(|| "slterm-terminal-error".to_owned())
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(gpui::opaque_grey(0.2, 0.9))
                        .text_sm()
                        .child(error.clone()),
                );
            }
            if let Some(notice) = &self.notice {
                let view = cx.entity();
                bottom_stack = bottom_stack.child(
                    div()
                        .id("slterm-terminal-notice")
                        .debug_selector(|| "slterm-terminal-notice".to_owned())
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(gpui::opaque_grey(0.2, 0.9))
                        .text_sm()
                        .cursor_pointer()
                        .child(notice.clone())
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| {
                                view.notice = None;
                                cx.notify();
                            });
                        }),
                );
            }
            if let Some(exited) = &self.exited {
                let language = cx
                    .try_global::<Settings>()
                    .map(|settings| settings.language)
                    .unwrap_or_else(|| Settings::default().language);
                let reconnect_shortcut = current_keybinds(cx)
                    .first_display_combo(CommandId::ReconnectTerminal)
                    .map(|shortcut| {
                        language.format(
                            Message::TerminalReconnectShortcut,
                            &[("shortcut", &shortcut)],
                        )
                    });
                let view = cx.entity();
                bottom_stack = bottom_stack.child(
                    div()
                        .debug_selector(|| "slterm-terminal-exited".to_owned())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(gpui::opaque_grey(0.2, 0.9))
                        .text_sm()
                        .child(div().child(exited.clone()))
                        .child(
                            div()
                                .id("slterm-terminal-reconnect")
                                .debug_selector(|| "slterm-terminal-reconnect".to_owned())
                                .cursor_pointer()
                                .px_2()
                                .rounded_sm()
                                .bg(self.palette.selection)
                                .text_color(self.palette.foreground)
                                .child(language.text(Message::TerminalReconnect))
                                .on_click(move |_, _, cx| {
                                    view.update(cx, |view, cx| {
                                        // 重试前清除上次失败，成功后才重新发布退出态。
                                        view.error = None;
                                        cx.emit(TerminalViewEvent::ReconnectRequested);
                                        cx.notify();
                                    });
                                }),
                        )
                        .when_some(reconnect_shortcut, |row, shortcut| {
                            row.child(
                                div()
                                    .debug_selector(|| {
                                        "slterm-terminal-reconnect-shortcut".to_owned()
                                    })
                                    .text_color(self.palette.dim_foreground)
                                    .child(shortcut),
                            )
                        }),
                );
            }
            root = root.child(bottom_stack);
            // 复制成功后就地确认，1.5 秒瞬态；不进入通知队列与持久状态。
            if self.copy_feedback.is_copied() {
                let language = cx
                    .try_global::<Settings>()
                    .map(|settings| settings.language)
                    .unwrap_or_else(|| Settings::default().language);
                root = root.child(
                    div()
                        .id("slterm-copy-feedback")
                        .debug_selector(|| "slterm-copy-feedback".to_owned())
                        .absolute()
                        .bottom(crate::app_shell::ui_scale::px(8.0))
                        .right(crate::app_shell::ui_scale::px(8.0))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(self.palette.dim_foreground.opacity(0.6))
                        .bg(self.palette.background.opacity(0.96))
                        .text_sm()
                        .text_color(self.palette.foreground)
                        .child(format!("✓ {}", language.text(Message::CommonCopied))),
                );
            }
        }
        root
    }
}

/// 弹窗候选来源标签(与呈现条目四态一一对应)；只经 typed i18n 展示。
fn completion_kind_message(kind: crate::suggest::SltermCompletionKind) -> crate::i18n::Message {
    match kind {
        crate::suggest::SltermCompletionKind::History => {
            crate::i18n::Message::TerminalCompletionSourceHistory
        }
        crate::suggest::SltermCompletionKind::Command => {
            crate::i18n::Message::TerminalCompletionSourceCommand
        }
        crate::suggest::SltermCompletionKind::Dir => {
            crate::i18n::Message::TerminalCompletionSourceDir
        }
        crate::suggest::SltermCompletionKind::File => {
            crate::i18n::Message::TerminalCompletionSourceFile
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "gpui-test-support"))]
mod feedback_tests;
#[cfg(all(test, feature = "gpui-test-support"))]
mod key_tests;
#[cfg(all(test, feature = "gpui-test-support"))]
mod shutdown_tests;
#[cfg(all(test, feature = "gpui-test-support"))]
mod visibility_tests;
