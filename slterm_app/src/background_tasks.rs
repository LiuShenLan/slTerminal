//! 后台任务注册表:元数据静态切片 + 运行时原子量 + 订阅生命周期。
//!
//! 收编旧双端调度器(前端 interval + 后端 poller)的契约面:任务元数据单点、
//! 无订阅不轮询、单轮重入闸门、失败只记日志不落失败态。执行载体换成 GPUI
//! background executor——周期任务由订阅方在工作区泵里按注册表节拍驱动,
//! 一次性/事件驱动任务由调用方在后台执行器上触发;零新增常驻 OS 定时器。
//!
//! 注册任务:
//! - `agentScreenWatchdog`:1 Hz 屏幕看门狗与托盘快照同拍(订阅方 = workspace);
//! - `planBalance`:套餐余额周期查询。
//!
//! 自动更新由应用页字段唯一门控,不进入本注册表。
//!
//! 失败策略:单轮 Err/panic 记日志后释放闸门,下一轮照常排程;持久配置
//! 绝不记录失败态,避免一次网络抖动把任务永久打瘫。配置写入只直写原子量,
//! 不重建驱动循环。

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// 屏幕看门狗 + 托盘快照(同拍融合,见 `workspace::pumps`)。
pub(crate) const AGENT_SCREEN_WATCHDOG: &str = "agentScreenWatchdog";
/// 套餐余额周期查询；调度与导航视图可见性无关。
pub(crate) const PLAN_BALANCE: &str = "planBalance";
/// 套餐周期契约单源；注册表与套餐服务共同引用。
pub(crate) const PLAN_BALANCE_INTERVAL_MIN_SEC: u64 = 30;
pub(crate) const PLAN_BALANCE_INTERVAL_DEFAULT_SEC: u64 = 60;
pub(crate) const PLAN_BALANCE_INTERVAL_MAX_SEC: u64 = 3_600;

/// 任务触发形态。周期/一次性/事件驱动共用同一生命周期与失败策略,
/// 只有驱动方决定何时调用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskSchedule {
    /// 周期任务:订阅后按 `interval_sec` 连续触发。
    Interval,
    /// 启动一次性:只触发一轮;`interval_sec` 表示启动延迟秒数。
    Once,
    /// 事件驱动:订阅方按需触发;`interval_sec` 不参与调度。
    OnDemand,
}

/// 进程级执行体:在 GPUI background executor 上 spawn。
///
/// 无需 UI/调用方上下文的任务可登记执行体;其余任务统一走订阅方自驱
/// (`executor: None`)。
pub(crate) type TaskExecutor = fn();

/// 任务元数据(静态切片条目)。
///
/// 字段为设置页/注册表校验的单点元数据;本模块无用户可配任务,消费点归
/// 设置页与各任务域,故允许暂未读取。
#[allow(dead_code)]
pub(crate) struct TaskDef {
    pub task_id: &'static str,
    pub title: &'static str,
    pub interval_min: u64,
    pub interval_max: u64,
    pub interval_default: u64,
    pub enabled_default: bool,
    /// None = 订阅方自驱(无订阅不轮询);Some = 进程级执行体。
    pub executor: Option<TaskExecutor>,
    pub schedule: TaskSchedule,
}

/// 任务运行时内存配置(与 [`TASKS`] 同序对齐)。
pub(crate) struct TaskRuntime {
    pub enabled: AtomicBool,
    pub interval_sec: AtomicU64,
    /// 驱动循环是否存活(订阅激活置位;订阅归零/循环退出复位)。
    pub running: AtomicBool,
    /// 订阅者计数:归零即停轮询,非零按节拍续跑。
    pub subscribers: AtomicUsize,
    /// 单轮重入闸门:在飞轮未结束时到点跳过,不并发叠加。
    in_flight: AtomicBool,
    /// 一次性任务是否已触发(Once 语义;失败也不重跑)。
    completed: AtomicBool,
}

impl TaskRuntime {
    const fn new(enabled: bool, interval_sec: u64) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            interval_sec: AtomicU64::new(interval_sec),
            running: AtomicBool::new(false),
            subscribers: AtomicUsize::new(0),
            in_flight: AtomicBool::new(false),
            completed: AtomicBool::new(false),
        }
    }
}

/// 任务配置落盘段名(契约锚点;本模块无用户可配任务,写通道消费点归 06/10)。
#[allow(dead_code)]
pub(crate) const SETTINGS_KEY: &str = slterm_settings::keys::BACKGROUND_TASKS_SEGMENT;

/// 任务注册表(元数据单点)——同序 zip [`RUNTIMES`],等长由测试锁死。
pub(crate) static TASKS: &[TaskDef] = &[
    TaskDef {
        task_id: AGENT_SCREEN_WATCHDOG,
        title: "屏幕看门狗/托盘快照",
        interval_min: 1,
        interval_max: 60,
        interval_default: 1,
        enabled_default: true,
        executor: None,
        schedule: TaskSchedule::Interval,
    },
    TaskDef {
        task_id: PLAN_BALANCE,
        title: "套餐余额查询",
        interval_min: PLAN_BALANCE_INTERVAL_MIN_SEC,
        interval_max: PLAN_BALANCE_INTERVAL_MAX_SEC,
        interval_default: PLAN_BALANCE_INTERVAL_DEFAULT_SEC,
        enabled_default: true,
        executor: None,
        schedule: TaskSchedule::Interval,
    },
];

/// 运行时内存配置存储(静态引用见 [`RUNTIMES`];原子量需要具名 static)。
///
/// 进程单例是有意设计:任务开关/周期是设置页与全部调度方共享的同一运行值，
/// 只能有一份；这里只存原子标量，不含线程、任务句柄或 I/O，生命周期等于进程。
/// 启动 `reset_defaults` 复位，测试 `reset_for_test` 隔离；无 shutdown/join 对象。
static RUNTIME_STORE: [TaskRuntime; 2] = [
    TaskRuntime::new(true, 1),
    TaskRuntime::new(true, PLAN_BALANCE_INTERVAL_DEFAULT_SEC),
];

/// 运行时内存配置(与 [`TASKS`] 同序;静态初值 = 注册表默认值)。
pub(crate) static RUNTIMES: &[TaskRuntime] = &RUNTIME_STORE;

/// 按 task_id 查元数据;未知 id → None(调用方转校验错误/静默跳过)。
pub(crate) fn find(task_id: &str) -> Option<&'static TaskDef> {
    TASKS.iter().find(|def| def.task_id == task_id)
}

fn runtime(task_id: &str) -> Option<&'static TaskRuntime> {
    let index = TASKS.iter().position(|def| def.task_id == task_id)?;
    RUNTIMES.get(index)
}

/// 当前生效节拍(未知任务 → 0)。
pub(crate) fn interval_sec(task_id: &str) -> u64 {
    runtime(task_id).map_or(0, |runtime| runtime.interval_sec.load(Ordering::Relaxed))
}

/// 当前运行期是否启用；未知任务视为未启用。
pub(crate) fn enabled(task_id: &str) -> bool {
    runtime(task_id).is_some_and(|runtime| runtime.enabled.load(Ordering::Relaxed))
}

/// 后台任务段更新：保留其他任务与其他字段，只改目标任务的 enabled／interval。
pub(crate) fn segment_with_task_config(
    current: Option<&slterm_settings::json::Value>,
    task_id: &str,
    enabled: Option<bool>,
    interval_sec: Option<u64>,
) -> slterm_settings::json::Value {
    use slterm_settings::json::Value;

    let mut entries = match current {
        Some(Value::Object(entries)) => entries.clone(),
        _ => Vec::new(),
    };
    let index = entries.iter().position(|(key, _)| key == task_id);
    let mut fields = match index.map(|index| &entries[index].1) {
        Some(Value::Object(fields)) => fields.clone(),
        _ => Vec::new(),
    };
    let mut set = |name: &str, value: Value| match fields.iter_mut().find(|(key, _)| key == name) {
        Some((_, slot)) => *slot = value,
        None => fields.push((name.to_owned(), value)),
    };
    if let Some(enabled) = enabled {
        set("enabled", Value::Bool(enabled));
    }
    if let Some(interval_sec) = interval_sec {
        set("interval", Value::Number(interval_sec as f64));
    }
    let config = Value::Object(fields);
    match index {
        Some(index) => entries[index].1 = config,
        None => entries.push((task_id.to_owned(), config)),
    }
    Value::Object(entries)
}

/// 是否仍有订阅者。驱动循环据此决定继续等待还是退出(归零即停)。
pub(crate) fn has_subscribers(task_id: &str) -> bool {
    runtime(task_id).is_some_and(|runtime| runtime.subscribers.load(Ordering::Relaxed) > 0)
}

/// 订阅任务:返回的守卫随调用方生命周期存活,归零时停止轮询。
pub(crate) fn subscribe(task_id: &str) -> Option<TaskSubscription> {
    let runtime = runtime(task_id)?;
    runtime.subscribers.fetch_add(1, Ordering::AcqRel);
    runtime.running.store(true, Ordering::Release);
    Some(TaskSubscription { runtime })
}

/// 订阅守卫(Drop = 退订)。
pub(crate) struct TaskSubscription {
    runtime: &'static TaskRuntime,
}

impl Drop for TaskSubscription {
    fn drop(&mut self) {
        if self.runtime.subscribers.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.runtime.running.store(false, Ordering::Release);
        }
    }
}

/// 单轮结局:供驱动方/测试区分跳过原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskRunOutcome {
    /// 本轮已执行且成功。
    Ran,
    /// 未启用、无订阅或一次性任务已完成。
    Inactive,
    /// 上一轮未结束,本轮按闸门跳过。
    Reentered,
    /// 执行体返回 Err 或 panic;闸门已释放,下一轮照常。
    Failed,
}

/// 单轮运行守卫:覆盖执行体全程,持有期间阻止重入。
pub(crate) struct TaskRunGuard {
    runtime: &'static TaskRuntime,
}

impl Drop for TaskRunGuard {
    fn drop(&mut self) {
        self.runtime.in_flight.store(false, Ordering::Release);
    }
}

/// 单轮闸门核心：元数据与运行时显式传入，测试可构造 Once／OnDemand 形态。
fn try_begin_with(
    def: &TaskDef,
    runtime: &'static TaskRuntime,
) -> Result<TaskRunGuard, TaskRunOutcome> {
    if !runtime.enabled.load(Ordering::Relaxed) || runtime.subscribers.load(Ordering::Relaxed) == 0
    {
        return Err(TaskRunOutcome::Inactive);
    }
    // Once:先在 completed 上抢占,保证跨线程也只有一轮。
    if matches!(def.schedule, TaskSchedule::Once) && runtime.completed.swap(true, Ordering::AcqRel)
    {
        return Err(TaskRunOutcome::Inactive);
    }
    match runtime
        .in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
    {
        Ok(_) => Ok(TaskRunGuard { runtime }),
        Err(_) => Err(TaskRunOutcome::Reentered),
    }
}

fn try_begin(task_id: &str) -> Result<TaskRunGuard, TaskRunOutcome> {
    let Some(def) = find(task_id) else {
        return Err(TaskRunOutcome::Inactive);
    };
    let Some(runtime) = runtime(task_id) else {
        return Err(TaskRunOutcome::Inactive);
    };
    try_begin_with(def, runtime)
}

/// 开始一轮(不执行执行体):调用方自行跨异步/线程持有守卫。
pub(crate) fn begin(task_id: &str) -> Option<TaskRunGuard> {
    try_begin(task_id).ok()
}

/// 同步执行一轮:重入闸门 + panic/Err 失败策略统一入口。
///
/// 失败只记日志并释放闸门,不改 `enabled`/`interval_sec`,下一轮照常排程;
/// 一次性任务即使失败也不会重跑(One-shot 语义)。
pub(crate) fn run_once(task_id: &str, work: impl FnOnce() -> Result<(), String>) -> TaskRunOutcome {
    let Some(def) = find(task_id) else {
        return TaskRunOutcome::Inactive;
    };
    let Some(runtime) = runtime(task_id) else {
        return TaskRunOutcome::Inactive;
    };
    run_once_with(def, runtime, work)
}

/// 同步执行一轮的显式元数据版本；`Once`／`OnDemand` 语义由调用方构造验证。
fn run_once_with(
    def: &TaskDef,
    runtime: &'static TaskRuntime,
    work: impl FnOnce() -> Result<(), String>,
) -> TaskRunOutcome {
    let _guard = match try_begin_with(def, runtime) {
        Ok(guard) => guard,
        Err(outcome) => return outcome,
    };
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(Ok(())) => TaskRunOutcome::Ran,
        Ok(Err(error)) => {
            log::warn!("background task {} failed: {error}", def.task_id);
            TaskRunOutcome::Failed
        }
        Err(_) => {
            log::warn!(
                "background task {} panicked; next round scheduled",
                def.task_id
            );
            TaskRunOutcome::Failed
        }
    }
}

/// 运行期改配:先校验边界,再直写原子量。不重建驱动循环;禁用只让下一轮
/// 变成 `Inactive`,重新启用后同一循环继续工作。
///
/// 消费点归设置页 / 各任务域;本模块只锁定原子量语义与边界。
#[allow(dead_code)]
pub(crate) fn apply_config(
    task_id: &str,
    enabled: Option<bool>,
    interval_sec: Option<u64>,
) -> Result<(), String> {
    let Some(def) = find(task_id) else {
        return Err(format!("未知后台任务: {task_id}"));
    };
    if enabled.is_none() && interval_sec.is_none() {
        return Err("未提供任何配置项".to_owned());
    }
    if let Some(sec) = interval_sec
        && !(def.interval_min..=def.interval_max).contains(&sec)
    {
        return Err(format!(
            "{} 的间隔须为 {}–{} 秒，实际 {sec}",
            def.title, def.interval_min, def.interval_max
        ));
    }
    let runtime = runtime(task_id).ok_or_else(|| format!("未知后台任务: {task_id}"))?;
    if let Some(enabled) = enabled {
        runtime.enabled.store(enabled, Ordering::Relaxed);
    }
    if let Some(sec) = interval_sec {
        runtime.interval_sec.store(sec, Ordering::Relaxed);
    }
    Ok(())
}

/// 设置段中的周期只接受有限非负整数；小数、NaN、无穷与越界丢弃。
fn parse_interval_sec(value: f64) -> Option<u64> {
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value >= u64::MAX as f64 {
        return None;
    }
    Some(value as u64)
}

/// 从设置段应用运行期配置：只接受已注册任务与合法边界，非法项跳过。
pub(crate) fn apply_settings(raw: &slterm_settings::RawSettings) {
    let Some(entries) = raw.external_value(SETTINGS_KEY) else {
        return;
    };
    for task_id in entries.object_keys() {
        let Some(config) = entries.get(task_id) else {
            continue;
        };
        let enabled = config.get("enabled").and_then(|value| value.as_bool());
        let interval = config
            .get("interval")
            .and_then(|value| value.as_f64())
            .and_then(parse_interval_sec);
        if enabled.is_none() && interval.is_none() {
            continue;
        }
        let _ = apply_config(task_id, enabled, interval);
    }
}

/// 配置复位：只把 `enabled`／`interval_sec` 写回注册表默认值。
///
/// 设置「恢复所有默认」调用本函数；不得触碰活跃订阅的 `running`、
/// `in_flight`、`completed` 与 `subscribers`，否则会打开重入闸门或让 Once
/// 任务重跑。
pub(crate) fn reset_config_defaults() {
    for (def, runtime) in TASKS.iter().zip(RUNTIMES.iter()) {
        runtime
            .enabled
            .store(def.enabled_default, Ordering::Relaxed);
        runtime
            .interval_sec
            .store(def.interval_default, Ordering::Relaxed);
    }
}

/// 进程启动复位：配置回到默认，并清除上一壳留下的运行态闸门。
///
/// 只在新壳启动、旧所有权已销毁时调用；订阅计数不在此清零，避免已在途
/// 守卫的 Drop 递减下溢。
pub(crate) fn reset_process_state() {
    reset_config_defaults();
    for runtime in RUNTIMES.iter() {
        debug_assert_eq!(
            runtime.subscribers.load(Ordering::Relaxed),
            0,
            "启动复位时不得残留订阅者"
        );
        runtime.running.store(false, Ordering::Relaxed);
        runtime.in_flight.store(false, Ordering::Relaxed);
        runtime.completed.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
pub(crate) fn reset_for_test() {
    reset_process_state();
    for runtime in RUNTIMES.iter() {
        runtime.subscribers.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod background_task_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        AGENT_SCREEN_WATCHDOG, PLAN_BALANCE, RUNTIMES, SETTINGS_KEY, TASKS, TaskRunOutcome,
        TaskSchedule, apply_config, interval_sec, reset_for_test, run_once, subscribe,
    };

    fn counter() -> Arc<AtomicUsize> {
        Arc::new(AtomicUsize::new(0))
    }

    fn count(counter: &AtomicUsize) -> usize {
        counter.load(Ordering::SeqCst)
    }

    fn watchdog_runtime() -> &'static super::TaskRuntime {
        super::runtime(AGENT_SCREEN_WATCHDOG).expect("看门狗已注册")
    }

    /// 后台任务段：只更新目标任务，其他任务与字段原样保留。
    #[test]
    fn segment_update_preserves_other_tasks_and_fields() {
        use slterm_settings::json::Value;

        let current = Value::Object(vec![
            (
                AGENT_SCREEN_WATCHDOG.to_owned(),
                Value::Object(vec![
                    ("enabled".to_owned(), Value::Bool(false)),
                    ("interval".to_owned(), Value::Number(2.0)),
                ]),
            ),
            (
                PLAN_BALANCE.to_owned(),
                Value::Object(vec![
                    ("enabled".to_owned(), Value::Bool(true)),
                    ("interval".to_owned(), Value::Number(60.0)),
                ]),
            ),
        ]);

        let updated =
            super::segment_with_task_config(Some(&current), PLAN_BALANCE, Some(false), Some(120));
        let Value::Object(entries) = updated else {
            panic!("段必须是对象");
        };
        let watchdog = entries
            .iter()
            .find(|(key, _)| key == AGENT_SCREEN_WATCHDOG)
            .map(|(_, value)| value)
            .expect("其他任务必须保留");
        assert_eq!(
            watchdog.get("enabled").and_then(|value| value.as_bool()),
            Some(false)
        );
        assert_eq!(
            watchdog.get("interval").and_then(|value| value.as_f64()),
            Some(2.0)
        );
        let plan = entries
            .iter()
            .find(|(key, _)| key == PLAN_BALANCE)
            .map(|(_, value)| value)
            .expect("目标任务必须存在");
        assert_eq!(
            plan.get("enabled").and_then(|value| value.as_bool()),
            Some(false)
        );
        assert_eq!(
            plan.get("interval").and_then(|value| value.as_f64()),
            Some(120.0)
        );

        let fresh = super::segment_with_task_config(None, PLAN_BALANCE, Some(true), None);
        let Value::Object(entries) = fresh else {
            panic!("空段也必须生成对象");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0]
                .1
                .get("enabled")
                .and_then(|value| value.as_bool()),
            Some(true)
        );
        assert!(entries[0].1.get("interval").is_none());
    }

    /// 注册表键集/边界/触发形态/同序默认值一次性锁死。
    #[test]
    fn registry_metadata_is_locked() {
        reset_for_test();
        assert_eq!(TASKS.len(), RUNTIMES.len(), "注册表与运行时必须等长");
        let ids: Vec<_> = TASKS.iter().map(|def| def.task_id).collect();
        assert_eq!(ids, [AGENT_SCREEN_WATCHDOG, PLAN_BALANCE]);

        let watchdog = &TASKS[0];
        assert_eq!(watchdog.schedule, TaskSchedule::Interval);
        assert_eq!(watchdog.interval_min, 1);
        assert_eq!(watchdog.interval_default, 1);
        assert_eq!(watchdog.interval_max, 60);
        assert!(watchdog.enabled_default);
        assert!(watchdog.executor.is_none(), "看门狗由 workspace 订阅自驱");

        // 套餐周期契约单源：注册表与服务常量必须一致。
        let plan = &TASKS[1];
        assert_eq!(plan.interval_min, 30);
        assert_eq!(plan.interval_default, 60);
        assert_eq!(plan.interval_max, 3_600);
        assert_eq!(
            crate::plan_balance::service::MIN_PERIOD.as_secs(),
            plan.interval_min
        );
        assert_eq!(
            crate::plan_balance::service::DEFAULT_PERIOD.as_secs(),
            plan.interval_default
        );
        assert_eq!(
            crate::plan_balance::service::MAX_PERIOD.as_secs(),
            plan.interval_max
        );

        for (def, runtime) in TASKS.iter().zip(RUNTIMES.iter()) {
            assert_eq!(runtime.enabled.load(Ordering::Relaxed), def.enabled_default);
            assert_eq!(
                runtime.interval_sec.load(Ordering::Relaxed),
                def.interval_default
            );
            assert!(!runtime.running.load(Ordering::Relaxed));
            assert!(!runtime.in_flight.load(Ordering::Relaxed));
            assert!(!runtime.completed.load(Ordering::Relaxed));
        }
        assert_eq!(SETTINGS_KEY, "backgroundTasks");
    }

    /// 订阅生命周期:无订阅不执行;退订归零后循环标志复位。
    #[test]
    fn unsubscribed_tasks_never_run_and_zero_subscribers_stop_the_loop() {
        reset_for_test();
        let calls = counter();
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
            TaskRunOutcome::Inactive
        );
        assert_eq!(count(&calls), 0, "无订阅者不得空转");

        let first = subscribe(AGENT_SCREEN_WATCHDOG).expect("已注册");
        let second = subscribe(AGENT_SCREEN_WATCHDOG).expect("已注册");
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || Ok(())),
            TaskRunOutcome::Ran
        );

        drop(first);
        assert!(
            super::has_subscribers(AGENT_SCREEN_WATCHDOG),
            "尚有订阅者时保持轮询"
        );
        assert!(watchdog_runtime().running.load(Ordering::Relaxed));

        drop(second);
        assert!(!super::has_subscribers(AGENT_SCREEN_WATCHDOG));
        assert!(
            !watchdog_runtime().running.load(Ordering::Relaxed),
            "订阅归零即停"
        );
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || Ok(())),
            TaskRunOutcome::Inactive
        );
    }

    /// 重入闸门:在飞轮内的到点触发直接跳过,轮末释放。
    #[test]
    fn reentry_gate_skips_overlapping_rounds() {
        reset_for_test();
        let _subscription = subscribe(AGENT_SCREEN_WATCHDOG).expect("已注册");
        let outer = counter();
        let inner = counter();
        let outcome = run_once(AGENT_SCREEN_WATCHDOG, || {
            outer.fetch_add(1, Ordering::SeqCst);
            let nested = run_once(AGENT_SCREEN_WATCHDOG, || {
                inner.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
            assert_eq!(nested, TaskRunOutcome::Reentered);
            Ok(())
        });
        assert_eq!(outcome, TaskRunOutcome::Ran);
        assert_eq!(count(&outer), 1);
        assert_eq!(count(&inner), 0, "同一任务不得并发叠加");
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || Ok(())),
            TaskRunOutcome::Ran,
            "闸门在轮末释放"
        );
    }

    /// 失败策略:Err 只记日志,闸门释放、配置不变、下一轮照常。
    #[test]
    fn failed_round_keeps_config_and_the_next_round_alive() {
        reset_for_test();
        let _subscription = subscribe(AGENT_SCREEN_WATCHDOG).expect("已注册");
        let before = (
            watchdog_runtime().enabled.load(Ordering::Relaxed),
            watchdog_runtime().interval_sec.load(Ordering::Relaxed),
        );
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || Err("模拟失败".to_owned())),
            TaskRunOutcome::Failed
        );
        let calls = counter();
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
            TaskRunOutcome::Ran
        );
        assert_eq!(count(&calls), 1, "失败后下一轮必须照常排程");
        assert_eq!(
            before,
            (
                watchdog_runtime().enabled.load(Ordering::Relaxed),
                watchdog_runtime().interval_sec.load(Ordering::Relaxed)
            ),
            "单轮失败不得落成持久失败态"
        );
    }

    /// panic 同样被闸门兜住,不毒化下一轮。
    #[test]
    fn panicking_round_releases_the_reentry_gate() {
        reset_for_test();
        let _subscription = subscribe(AGENT_SCREEN_WATCHDOG).expect("已注册");
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let outcome = run_once(AGENT_SCREEN_WATCHDOG, || panic!("模拟执行体 panic"));
        std::panic::set_hook(previous);
        assert_eq!(outcome, TaskRunOutcome::Failed);
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || Ok(())),
            TaskRunOutcome::Ran,
            "panic 后闸门必须释放"
        );
    }

    /// 改配直写原子量:立即生效、不重建循环;越界/未知/空配置拒绝。
    #[test]
    fn config_changes_take_effect_without_restarting_the_loop() {
        reset_for_test();
        let _subscription = subscribe(AGENT_SCREEN_WATCHDOG).expect("已注册");
        let running = watchdog_runtime().running.load(Ordering::Relaxed);
        assert!(running, "订阅激活后驱动循环存活");

        apply_config(AGENT_SCREEN_WATCHDOG, Some(false), Some(5)).expect("合法配置");
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || Ok(())),
            TaskRunOutcome::Inactive,
            "禁用即时生效"
        );
        apply_config(AGENT_SCREEN_WATCHDOG, Some(true), None).expect("合法配置");
        assert_eq!(interval_sec(AGENT_SCREEN_WATCHDOG), 5);
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || Ok(())),
            TaskRunOutcome::Ran,
            "重新启用后同一循环继续工作"
        );
        assert_eq!(
            watchdog_runtime().running.load(Ordering::Relaxed),
            running,
            "改配不得重建驱动循环"
        );

        assert!(
            apply_config(AGENT_SCREEN_WATCHDOG, None, Some(0)).is_err(),
            "越界间隔必须拒绝"
        );
        assert!(
            apply_config("missingTask", Some(true), None).is_err(),
            "未知任务必须拒绝"
        );
        assert!(
            apply_config(AGENT_SCREEN_WATCHDOG, None, None).is_err(),
            "空配置必须拒绝"
        );
        assert_eq!(
            interval_sec(AGENT_SCREEN_WATCHDOG),
            5,
            "被拒配置不得改动内存值"
        );
    }

    /// 集成：设置段提交后按新周期运行，禁用提交停止，与导航可见性无关。
    #[test]
    fn integration_plan_schedule() {
        use super::apply_settings;

        reset_for_test();
        let raw = slterm_settings::RawSettings::from_json_bytes(
            br#"{"backgroundTasks":{"planBalance":{"enabled":true,"interval":120}}}"#,
        );
        apply_settings(&raw);
        assert_eq!(interval_sec(PLAN_BALANCE), 120);
        let subscription = subscribe(PLAN_BALANCE).expect("已注册");
        let mut ran = 0;
        assert_eq!(
            run_once(PLAN_BALANCE, || {
                ran += 1;
                Ok(())
            }),
            TaskRunOutcome::Ran
        );

        let raw = slterm_settings::RawSettings::from_json_bytes(
            br#"{"backgroundTasks":{"planBalance":{"enabled":false}}}"#,
        );
        apply_settings(&raw);
        assert_eq!(
            run_once(PLAN_BALANCE, || {
                ran += 1;
                Ok(())
            }),
            TaskRunOutcome::Inactive,
            "设置段禁用提交后必须停止"
        );
        assert_eq!(ran, 1);
        // 未知任务与非法项被跳过，不影响已注册任务。
        apply_settings(&slterm_settings::RawSettings::from_json_bytes(
            br#"{"backgroundTasks":{"unknownTask":{"enabled":true},"planBalance":{"interval":999999}}}"#,
        ));
        assert_eq!(interval_sec(PLAN_BALANCE), 120, "越界间隔不得生效");
        drop(subscription);
    }

    /// 套餐配置提交后按新周期运行；隐藏（无导航视图）仍查询，禁用后停止。
    #[test]
    fn settings_plan_schedule_commit_and_visibility() {
        reset_for_test();
        apply_config(PLAN_BALANCE, Some(true), Some(120)).expect("合法配置");
        assert_eq!(interval_sec(PLAN_BALANCE), 120, "提交后按新周期运行");
        let subscription = subscribe(PLAN_BALANCE).expect("已注册");
        let mut ran = 0;
        assert_eq!(
            run_once(PLAN_BALANCE, || {
                ran += 1;
                Ok(())
            }),
            TaskRunOutcome::Ran
        );

        apply_config(PLAN_BALANCE, Some(false), None).expect("合法配置");
        assert_eq!(
            run_once(PLAN_BALANCE, || {
                ran += 1;
                Ok(())
            }),
            TaskRunOutcome::Inactive,
            "禁用提交后下一轮不得运行"
        );

        apply_config(PLAN_BALANCE, Some(true), Some(600)).expect("合法配置");
        assert_eq!(
            run_once(PLAN_BALANCE, || {
                ran += 1;
                Ok(())
            }),
            TaskRunOutcome::Ran,
            "重新启用后同一订阅继续运行"
        );
        assert_eq!(ran, 2);
        drop(subscription);
        assert_eq!(
            run_once(PLAN_BALANCE, || {
                ran += 1;
                Ok(())
            }),
            TaskRunOutcome::Inactive
        );
    }

    fn test_def(schedule: TaskSchedule) -> super::TaskDef {
        super::TaskDef {
            task_id: "testTask",
            title: "测试任务",
            interval_min: 0,
            interval_max: 60,
            interval_default: 1,
            enabled_default: true,
            executor: None,
            schedule,
        }
    }

    /// Once：订阅后只触发一轮，成功或失败都不再重跑。
    #[test]
    fn once_task_runs_exactly_one_round_even_after_failure() {
        let def = test_def(TaskSchedule::Once);
        let runtime: &'static super::TaskRuntime =
            Box::leak(Box::new(super::TaskRuntime::new(true, 0)));
        runtime.subscribers.store(1, Ordering::Release);
        assert_eq!(
            super::run_once_with(&def, runtime, || Err("模拟失败".to_owned())),
            TaskRunOutcome::Failed
        );
        assert_eq!(
            super::run_once_with(&def, runtime, || Ok(())),
            TaskRunOutcome::Inactive,
            "一次性任务失败后不得重跑"
        );

        let runtime: &'static super::TaskRuntime =
            Box::leak(Box::new(super::TaskRuntime::new(true, 0)));
        runtime.subscribers.store(1, Ordering::Release);
        let calls = counter();
        assert_eq!(
            super::run_once_with(&def, runtime, || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
            TaskRunOutcome::Ran
        );
        assert_eq!(
            super::run_once_with(&def, runtime, || Ok(())),
            TaskRunOutcome::Inactive,
            "一次性任务成功后不得重跑"
        );
        assert_eq!(count(&calls), 1);
    }

    /// OnDemand：只在调用方显式触发时运行，且仍受订阅与开关约束。
    #[test]
    fn on_demand_task_runs_only_when_explicitly_triggered() {
        let def = test_def(TaskSchedule::OnDemand);
        let runtime: &'static super::TaskRuntime =
            Box::leak(Box::new(super::TaskRuntime::new(true, 0)));
        let calls = counter();
        assert_eq!(
            super::run_once_with(&def, runtime, || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
            TaskRunOutcome::Inactive,
            "无订阅者不得触发事件驱动任务"
        );
        runtime.subscribers.store(1, Ordering::Release);
        assert_eq!(
            super::run_once_with(&def, runtime, || {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
            TaskRunOutcome::Ran
        );
        assert_eq!(count(&calls), 1, "显式触发一次只运行一轮");
        runtime.enabled.store(false, Ordering::Relaxed);
        assert_eq!(
            super::run_once_with(&def, runtime, || Ok(())),
            TaskRunOutcome::Inactive,
            "禁用后显式触发也不得运行"
        );
    }

    /// 套餐调度不依赖导航视图可见性；订阅释放后即停止。
    #[test]
    fn plan_balance_runs_while_navigation_hidden() {
        reset_for_test();
        let def = super::find(PLAN_BALANCE).expect("套餐任务必须已注册");
        assert_eq!(def.schedule, TaskSchedule::Interval);
        assert!(def.enabled_default);

        let subscription = subscribe(PLAN_BALANCE).expect("已注册");
        let mut ran = 0;
        assert_eq!(
            run_once(PLAN_BALANCE, || {
                ran += 1;
                Ok(())
            }),
            TaskRunOutcome::Ran,
            "没有导航视图时周期任务仍须执行"
        );
        assert_eq!(ran, 1);

        drop(subscription);
        assert_eq!(
            run_once(PLAN_BALANCE, || {
                ran += 1;
                Ok(())
            }),
            TaskRunOutcome::Inactive,
            "退出（订阅释放）后必须停止调度"
        );
        assert_eq!(ran, 1);
    }
    /// 设置段周期只接受整数：小数/负数/巨大值/非有限值不得截断生效。
    #[test]
    fn configured_interval_requires_integer_within_boundaries() {
        use super::{apply_settings, parse_interval_sec};

        reset_for_test();
        apply_settings(&slterm_settings::RawSettings::from_json_bytes(
            br#"{"backgroundTasks":{"planBalance":{"interval":120}}}"#,
        ));
        assert_eq!(interval_sec(PLAN_BALANCE), 120);

        for (raw, label) in [
            ("120.9", "小数不得截断"),
            ("-0.5", "负数不得回绕"),
            ("1e300", "巨大值不得饱和"),
            ("18446744073709551616", "越界整数不得饱和"),
        ] {
            let body = format!(r#"{{"backgroundTasks":{{"planBalance":{{"interval":{raw}}}}}}}"#);
            apply_settings(&slterm_settings::RawSettings::from_json_bytes(
                body.as_bytes(),
            ));
            assert_eq!(interval_sec(PLAN_BALANCE), 120, "{label}: {raw} 必须被拒绝");
        }
        assert_eq!(parse_interval_sec(f64::NAN), None);
        assert_eq!(parse_interval_sec(f64::INFINITY), None);
        assert_eq!(parse_interval_sec(f64::NEG_INFINITY), None);
        assert_eq!(parse_interval_sec(120.0), Some(120));
        assert_eq!(parse_interval_sec(0.0), Some(0));
    }

    /// 配置复位不得破坏活跃订阅、在途重入闸门与 Once 完成事实。
    #[test]
    fn config_reset_preserves_runtime_subscription_and_gates() {
        reset_for_test();
        let subscription = subscribe(AGENT_SCREEN_WATCHDOG).expect("已注册");
        let runtime = watchdog_runtime();
        let guard = super::begin(AGENT_SCREEN_WATCHDOG).expect("订阅激活后可以开始一轮");
        runtime.completed.store(true, Ordering::Relaxed);
        super::apply_config(AGENT_SCREEN_WATCHDOG, Some(false), Some(7)).expect("合法配置");

        super::reset_config_defaults();

        assert!(
            runtime.running.load(Ordering::Relaxed),
            "订阅存活标志不得清除"
        );
        assert!(
            runtime.subscribers.load(Ordering::Relaxed) > 0,
            "订阅计数不得清除"
        );
        assert!(
            runtime.completed.load(Ordering::Relaxed),
            "Once 完成事实不得清除"
        );
        assert_eq!(
            run_once(AGENT_SCREEN_WATCHDOG, || Ok(())),
            TaskRunOutcome::Reentered,
            "在途轮次的重入闸门不得被配置复位打开"
        );
        assert!(runtime.enabled.load(Ordering::Relaxed));
        assert_eq!(runtime.interval_sec.load(Ordering::Relaxed), 1);
        drop(guard);
        runtime.completed.store(false, Ordering::Relaxed);
        drop(subscription);
        assert!(!runtime.running.load(Ordering::Relaxed));
    }
}
