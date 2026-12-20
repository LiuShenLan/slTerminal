//! 设置页套餐余量：凭据保存/删除、手动刷新与只读结果展示。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::Modifiers;

use super::*;
use crate::plan_balance::client::PlanBalanceError;
use crate::plan_balance::{
    AmountInfo, PlanBalanceInfo, PlanBalanceSource, WindowInfo, WindowsInfo,
};
use crate::secrets::{CredentialStore, SecretBytes};

#[derive(Default)]
struct MemoryCredentialStore {
    secrets: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl CredentialStore for MemoryCredentialStore {
    fn load(&self, target: &str) -> std::io::Result<Option<SecretBytes>> {
        Ok(self
            .secrets
            .lock()
            .unwrap()
            .get(target)
            .cloned()
            .map(SecretBytes::new))
    }

    fn store(&self, target: &str, secret: &[u8]) -> std::io::Result<()> {
        self.secrets
            .lock()
            .unwrap()
            .insert(target.to_owned(), secret.to_vec());
        Ok(())
    }

    fn delete(&self, target: &str) -> std::io::Result<()> {
        self.secrets.lock().unwrap().remove(target);
        Ok(())
    }
}

fn wait_until(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    mut predicate: impl FnMut(&AppRoot) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window.run_until_parked();
        cx.run_until_parked();
        if root.read_with(cx, |root, _| predicate(root)) {
            return;
        }
        assert!(Instant::now() < deadline, "等待套餐余量状态超时");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn open_plan_balance(root: &Entity<AppRoot>, window: &mut VisualTestContext) {
    open_plan_balance_page(root, window);
    let open = window.debug_bounds("settings-open-plan-balance").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(window);
}

/// 导航搜索「套餐」「余量」都能命中独立页面。
#[gpui::test]
fn settings_navigation_filters_plan_balance_page(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    super::settings_pages::focus_workspace(&root, &mut window);
    super::settings_pages::open_settings(&mut window);
    draw_frame(&mut window);
    let settings = root.read_with(cx, |root, _| {
        root.settings_overlay.as_ref().unwrap().view.clone()
    });
    for query in ["套餐", "余量"] {
        settings.update(cx, |view, cx| {
            view.set_nav_query_for_test(query, cx);
        });
        draw_frame(&mut window);
        assert!(
            window.debug_bounds("settings-page-plan-balance").is_some(),
            "查询「{query}」必须命中套餐余量页"
        );
    }
}

fn open_plan_balance_page(root: &Entity<AppRoot>, window: &mut VisualTestContext) {
    super::settings_pages::focus_workspace(root, window);
    super::settings_pages::open_settings(window);
    draw_frame(window);
    let page = window.debug_bounds("settings-page-plan-balance").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(window);
}

/// 独立页面不提供页级恢复默认，并从页内打开凭据对话框。
#[gpui::test]
fn plan_balance_page_omits_page_reset_and_opens_dialog(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    open_plan_balance_page(&root, &mut window);

    assert!(
        window.debug_bounds("settings-plan-balance-page").is_some(),
        "套餐余量必须渲染独立页面"
    );
    assert!(
        window.debug_bounds("settings-reset-page").is_none(),
        "无标量字段页不得显示恢复本页默认"
    );
    let open = window.debug_bounds("settings-open-plan-balance").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(window.debug_bounds("plan-balance-dialog").is_some());
}

/// Token 写入只经凭据域；保存后可删除，状态随之更新。
#[gpui::test]
fn plan_balance_token_save_and_delete_round_trip(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store.clone())
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    open_plan_balance(&root, &mut window);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.set_plan_balance_token_for_test("sk-test-plan-token", window, cx);
        });
    });
    let save = window.debug_bounds("plan-balance-save-token").unwrap();
    window.simulate_click(save.center(), Modifiers::default());
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    let target = PlanBalanceSource::DeepSeek.credential_target(std::path::Path::new(""));
    assert_eq!(
        store.load(&target).unwrap().unwrap().as_bytes(),
        b"sk-test-plan-token",
        "Token 必须写入专用凭据目标"
    );

    let delete = window.debug_bounds("plan-balance-delete-token").unwrap();
    window.simulate_click(delete.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        store.load(&target).unwrap().is_some(),
        "首次点击只进入确认态，不得删除凭据"
    );
    assert!(
        window.debug_bounds("plan-balance-delete-armed").is_some(),
        "首次点击必须显示删除确认提示"
    );
    let delete = window.debug_bounds("plan-balance-delete-token").unwrap();
    window.simulate_click(delete.center(), Modifiers::default());
    wait_until(&root, &mut window, cx, |root| {
        !root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    assert!(store.load(&target).unwrap().is_none());
}

/// 手动刷新只查询已配置来源，并把结果写入同一状态机。
#[gpui::test]
fn plan_balance_manual_refresh_fetches_configured_sources(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    let target = PlanBalanceSource::DeepSeek.credential_target(std::path::Path::new(""));
    store.store(&target, b"sk-test-plan-token").unwrap();
    let fetched = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&fetched);
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store);
        root.set_plan_balance_fetch_for_test(Arc::new(move |source| {
            observed.lock().unwrap().push(source);
            Ok(PlanBalanceInfo {
                frozen: false,
                amount: Some(AmountInfo {
                    value: "12.50".to_owned(),
                    currency: "CNY".to_owned(),
                }),
                windows: Some(WindowsInfo {
                    five_hour: WindowInfo {
                        used_percent: 42,
                        resets_at: None,
                    },
                    seven_day: WindowInfo {
                        used_percent: 7,
                        resets_at: None,
                    },
                }),
            })
        }));
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    open_plan_balance(&root, &mut window);

    let refresh = window.debug_bounds("plan-balance-refresh").unwrap();
    window.simulate_click(refresh.center(), Modifiers::default());
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_view(PlanBalanceSource::DeepSeek)
            .is_some_and(|view| view.result.is_some())
    });
    assert_eq!(
        fetched.lock().unwrap().as_slice(),
        [PlanBalanceSource::DeepSeek],
        "未配置来源不得发起查询"
    );
    let view = root
        .read_with(cx, |root, _| {
            root.plan_balance_view(PlanBalanceSource::DeepSeek)
        })
        .unwrap();
    assert_eq!(view.result.unwrap().amount.unwrap().value, "12.50");
    assert!(view.error.is_none());
}

/// 保存 Token 后立即查询该来源，不等待自动调度拍。
#[gpui::test]
fn saving_token_queries_immediately(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    let fetched = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&fetched);
    let clock = Arc::new(ManualClock(Mutex::new(
        std::time::UNIX_EPOCH + Duration::from_secs(5_000),
    )));
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store);
        root.set_plan_balance_clock_for_test(clock);
        root.set_plan_balance_fetch_for_test(Arc::new(move |source| {
            observed.lock().unwrap().push(source);
            Ok(PlanBalanceInfo {
                frozen: false,
                amount: Some(AmountInfo {
                    value: "1.00".to_owned(),
                    currency: "CNY".to_owned(),
                }),
                windows: None,
            })
        }));
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    open_plan_balance(&root, &mut window);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.set_plan_balance_token_for_test("sk-test-plan-token", window, cx);
        });
    });
    let save = window.debug_bounds("plan-balance-save-token").unwrap();
    window.simulate_click(save.center(), Modifiers::default());

    wait_until(&root, &mut window, cx, |_| {
        !fetched.lock().unwrap().is_empty()
    });
    assert_eq!(
        fetched.lock().unwrap().as_slice(),
        [PlanBalanceSource::DeepSeek],
        "保存后必须立即查询该来源"
    );
    let view = root
        .read_with(cx, |root, _| {
            root.plan_balance_view(PlanBalanceSource::DeepSeek)
        })
        .unwrap();
    assert!(view.last_success.is_some(), "立即查询结果必须回填状态机");
}

/// 手动刷新与状态机共用注入时钟，冷却按该时钟推进。
#[gpui::test]
fn manual_refresh_uses_injected_clock(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    let target = PlanBalanceSource::DeepSeek.credential_target(std::path::Path::new(""));
    store.store(&target, b"sk-test-plan-token").unwrap();
    let fetched = Arc::new(Mutex::new(0usize));
    let observed = Arc::clone(&fetched);
    let clock = Arc::new(ManualClock(Mutex::new(
        std::time::UNIX_EPOCH + Duration::from_secs(5_000),
    )));
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store);
        root.set_plan_balance_clock_for_test(clock.clone());
        root.set_plan_balance_fetch_for_test(Arc::new(move |_| {
            *observed.lock().unwrap() += 1;
            Ok(PlanBalanceInfo {
                frozen: false,
                amount: None,
                windows: None,
            })
        }));
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    open_plan_balance(&root, &mut window);

    let refresh = window.debug_bounds("plan-balance-refresh").unwrap();
    window.simulate_click(refresh.center(), Modifiers::default());
    wait_until(&root, &mut window, cx, |_| *fetched.lock().unwrap() == 1);

    *clock.0.lock().unwrap() = std::time::UNIX_EPOCH + Duration::from_secs(5_002);
    window.simulate_click(refresh.center(), Modifiers::default());
    draw_frame(&mut window);
    assert_eq!(*fetched.lock().unwrap(), 1, "冷却内不得再次查询");

    *clock.0.lock().unwrap() = std::time::UNIX_EPOCH + Duration::from_secs(5_005);
    window.simulate_click(refresh.center(), Modifiers::default());
    wait_until(&root, &mut window, cx, |_| *fetched.lock().unwrap() == 2);
}

/// 页面同时呈现金额、双窗重置时间、冻结态与最后成功时间。
#[gpui::test]
fn plan_balance_page_renders_success_frozen_reset_and_last_success(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    for source in PlanBalanceSource::ALL {
        let target = source.credential_target(std::path::Path::new(""));
        store.store(&target, b"sk-test-plan-token").unwrap();
    }
    let clock = Arc::new(ManualClock(Mutex::new(
        std::time::UNIX_EPOCH + Duration::from_secs(5_000),
    )));
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store);
        root.set_plan_balance_clock_for_test(clock);
        root.set_plan_balance_fetch_for_test(Arc::new(|source| match source {
            PlanBalanceSource::DeepSeek => Ok(PlanBalanceInfo {
                frozen: false,
                amount: Some(AmountInfo {
                    value: "12.50".to_owned(),
                    currency: "CNY".to_owned(),
                }),
                windows: Some(WindowsInfo {
                    five_hour: WindowInfo {
                        used_percent: 42,
                        resets_at: Some("2026-12-01T10:00:00Z".to_owned()),
                    },
                    seven_day: WindowInfo {
                        used_percent: 7,
                        resets_at: None,
                    },
                }),
            }),
            PlanBalanceSource::Kimi => Ok(PlanBalanceInfo {
                frozen: true,
                amount: None,
                windows: None,
            }),
        }));
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    wait_until(&root, &mut window, cx, |root| {
        PlanBalanceSource::ALL
            .into_iter()
            .all(|source| root.plan_balance_configured(source))
    });
    open_plan_balance_page(&root, &mut window);
    root.update(cx, |root, cx| root.manual_plan_balance_refresh(cx));
    wait_until(&root, &mut window, cx, |root| {
        PlanBalanceSource::ALL.into_iter().all(|source| {
            root.plan_balance_view(source)
                .is_some_and(|view| view.result.is_some())
        })
    });
    draw_frame(&mut window);

    for (index, status, last_success) in [
        (
            0,
            "settings-plan-balance-status-0",
            "settings-plan-balance-last-success-0",
        ),
        (
            1,
            "settings-plan-balance-status-1",
            "settings-plan-balance-last-success-1",
        ),
    ] {
        assert!(
            window.debug_bounds(status).is_some(),
            "来源 {index} 必须渲染状态"
        );
        assert!(
            window.debug_bounds(last_success).is_some(),
            "来源 {index} 必须渲染最后成功时间"
        );
    }
    assert!(
        window
            .debug_bounds("settings-plan-balance-reset-0")
            .is_some(),
        "有重置时间的窗口必须渲染重置时间"
    );
    assert!(
        window
            .debug_bounds("settings-plan-balance-frozen-1")
            .is_some(),
        "冻结来源必须渲染明确冻结文案"
    );
}

/// 无项目设置浮层之上，凭据对话框仍可点击获得输入焦点。
#[gpui::test]
fn plan_balance_dialog_is_interactive_above_settings_overlay(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    open_plan_balance(&root, &mut window);
    assert!(
        root.read_with(cx, |root, _| root.settings_overlay.is_some()),
        "前置：设置必须以应用级浮层渲染"
    );
    let token = window
        .debug_bounds("plan-balance-token-input")
        .expect("凭据对话框必须渲染 Token 输入");
    window.simulate_click(token.center(), Modifiers::default());
    draw_frame(&mut window);
    let focused = window.update(|window, cx| {
        root.read(cx)
            .plan_balance_token_focused_for_test(window, cx)
    });
    assert!(focused, "浮层之上的 Token 输入必须能获得焦点");
}

/// 后台任务行显示套餐摘要，并可跳转到套餐余量页。
#[gpui::test]
fn background_task_row_summarizes_plan_balance_and_links_page(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    let target = PlanBalanceSource::DeepSeek.credential_target(std::path::Path::new(""));
    store.store(&target, b"sk-test-plan-token").unwrap();
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store);
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    super::settings_pages::focus_workspace(&root, &mut window);
    super::settings_pages::open_settings(&mut window);
    draw_frame(&mut window);
    let tasks = window
        .debug_bounds("settings-page-background-tasks")
        .unwrap();
    window.simulate_click(tasks.center(), Modifiers::default());
    draw_frame(&mut window);

    assert!(
        window
            .debug_bounds("settings-task-summary-planBalance")
            .is_some(),
        "套餐任务行必须显示运行态摘要"
    );
    let view = window
        .debug_bounds("settings-task-view-planBalance")
        .unwrap();
    window.simulate_click(view.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("settings-plan-balance-page").is_some(),
        "查看入口必须打开套餐余量页"
    );
}

/// 删除 Token 后旧结果立即失效，且不得再发起查询。
#[gpui::test]
fn deleting_token_invalidates_previous_result(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    let target = PlanBalanceSource::DeepSeek.credential_target(std::path::Path::new(""));
    store.store(&target, b"sk-test-plan-token").unwrap();
    let fetched = Arc::new(Mutex::new(0usize));
    let observed = Arc::clone(&fetched);
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store);
        root.set_plan_balance_fetch_for_test(Arc::new(move |_| {
            *observed.lock().unwrap() += 1;
            Ok(PlanBalanceInfo {
                frozen: false,
                amount: Some(AmountInfo {
                    value: "9.00".to_owned(),
                    currency: "CNY".to_owned(),
                }),
                windows: None,
            })
        }));
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    open_plan_balance(&root, &mut window);
    let refresh = window.debug_bounds("plan-balance-refresh").unwrap();
    window.simulate_click(refresh.center(), Modifiers::default());
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_view(PlanBalanceSource::DeepSeek)
            .is_some_and(|view| view.result.is_some())
    });
    let delete = window.debug_bounds("plan-balance-delete-token").unwrap();
    window.simulate_click(delete.center(), Modifiers::default());
    draw_frame(&mut window);
    let delete = window.debug_bounds("plan-balance-delete-token").unwrap();
    window.simulate_click(delete.center(), Modifiers::default());
    wait_until(&root, &mut window, cx, |root| {
        !root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    draw_frame(&mut window);
    let view = root
        .read_with(cx, |root, _| {
            root.plan_balance_view(PlanBalanceSource::DeepSeek)
        })
        .unwrap();
    assert!(view.result.is_none(), "删除凭据后旧结果必须失效");
    assert!(view.last_success.is_none());
    assert_eq!(*fetched.lock().unwrap(), 1, "删除不得发起查询");
}

/// 空 Token 不写凭据域并显示封闭错误。
#[gpui::test]
fn plan_balance_rejects_empty_token(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store.clone())
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    open_plan_balance(&root, &mut window);
    let save = window.debug_bounds("plan-balance-save-token").unwrap();
    window.simulate_click(save.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(window.debug_bounds("plan-balance-error").is_some());
    assert!(store.secrets.lock().unwrap().is_empty());
}

/// 查询失败只映射封闭文案，状态机保留错误分类。
#[gpui::test]
fn plan_balance_fetch_failure_is_closed(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    let target = PlanBalanceSource::Kimi.credential_target(std::path::Path::new(""));
    store.store(&target, b"sk-test-plan-token").unwrap();
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store);
        root.set_plan_balance_fetch_for_test(Arc::new(|_| Err(PlanBalanceError::Parse)));
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_configured(PlanBalanceSource::Kimi)
    });
    open_plan_balance(&root, &mut window);
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.select_plan_balance_source(PlanBalanceSource::Kimi, cx);
        });
    });
    let refresh = window.debug_bounds("plan-balance-refresh").unwrap();
    window.simulate_click(refresh.center(), Modifiers::default());
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_view(PlanBalanceSource::Kimi)
            .is_some_and(|view| view.error.is_some())
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("plan-balance-status-1").is_some());
}

/// 自动调度只依赖注册表节拍：导航从未打开时仍按到期查询，窗口销毁后停止。
#[gpui::test]
fn plan_balance_auto_tick_runs_without_navigation_and_stops_on_exit(cx: &mut TestAppContext) {
    let store = Arc::new(MemoryCredentialStore::default());
    let target = PlanBalanceSource::DeepSeek.credential_target(std::path::Path::new(""));
    store.store(&target, b"sk-test-plan-token").unwrap();
    let fetched = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&fetched);
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store);
        root.set_plan_balance_fetch_for_test(Arc::new(move |source| {
            observed.lock().unwrap().push(source);
            Ok(PlanBalanceInfo {
                frozen: false,
                amount: None,
                windows: None,
            })
        }));
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    assert!(
        root.read_with(cx, |root, _| root.settings_overlay.is_none()),
        "前置：导航与设置都不应打开"
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window
            .executor()
            .advance_clock(Duration::from_millis(1_100));
        window.run_until_parked();
        cx.run_until_parked();
        if root.read_with(cx, |root, _| {
            root.plan_balance_view(PlanBalanceSource::DeepSeek)
                .is_some_and(|view| view.result.is_some())
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "自动调度未在节拍内查询套餐");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        fetched.lock().unwrap().as_slice(),
        [PlanBalanceSource::DeepSeek],
        "导航隐藏时自动调度仍必须查询已配置来源"
    );

    drop(root);
    drop(window);
    cx.run_until_parked();
    let seen = fetched.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(1_300));
    cx.run_until_parked();
    assert_eq!(
        fetched.lock().unwrap().len(),
        seen,
        "窗口销毁后自动调度必须停止"
    );
}

struct ManualClock(std::sync::Mutex<std::time::SystemTime>);

impl crate::plan_balance::service::Clock for ManualClock {
    fn now(&self) -> std::time::SystemTime {
        *self.0.lock().unwrap()
    }
}

/// 错过完整周期后，运行期视图同时保留旧结果并标记过期；设置页消费同一视图。
#[gpui::test]
fn plan_balance_stale_is_visible_from_the_settings_page(cx: &mut TestAppContext) {
    let start = Duration::from_secs(1_000);
    let clock = Arc::new(ManualClock(Mutex::new(std::time::UNIX_EPOCH + start)));
    let store = Arc::new(MemoryCredentialStore::default());
    let target = PlanBalanceSource::DeepSeek.credential_target(std::path::Path::new(""));
    store.store(&target, b"sk-test-plan-token").unwrap();
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store);
        root.set_plan_balance_clock_for_test(clock.clone());
        root.set_plan_balance_fetch_for_test(Arc::new(|_| {
            Ok(PlanBalanceInfo {
                frozen: false,
                amount: Some(AmountInfo {
                    value: "7.00".to_owned(),
                    currency: "CNY".to_owned(),
                }),
                windows: None,
            })
        }));
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window
            .executor()
            .advance_clock(Duration::from_millis(1_100));
        window.run_until_parked();
        cx.run_until_parked();
        if root.read_with(cx, |root, _| {
            root.plan_balance_view(PlanBalanceSource::DeepSeek)
                .is_some_and(|view| view.result.is_some())
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "套餐首次查询未在节拍内完成");
        std::thread::sleep(Duration::from_millis(25));
    }

    *clock.0.lock().unwrap() = std::time::UNIX_EPOCH + start + Duration::from_secs(61);
    let view = root
        .read_with(cx, |root, _| {
            root.plan_balance_view(PlanBalanceSource::DeepSeek)
        })
        .unwrap();
    assert!(view.stale, "错过完整周期必须标记过期");
    assert!(view.result.is_some(), "过期只标记状态，不得清空旧结果");

    open_plan_balance_page(&root, &mut window);
    assert!(
        window
            .debug_bounds("settings-plan-balance-status-0")
            .is_some(),
        "设置页必须消费同一过期视图"
    );
}

/// 旧 fetch 在途时保存新凭据：新代次查询不得因任务身份重复被丢弃。
#[gpui::test]
fn saving_token_while_fetch_in_flight_runs_new_generation(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::task_service::TaskId;

    let store = Arc::new(MemoryCredentialStore::default());
    let target = PlanBalanceSource::DeepSeek.credential_target(std::path::Path::new(""));
    store.store(&target, b"sk-test-plan-token").unwrap();
    let fetched = Arc::new(Mutex::new(0usize));
    let observed = Arc::clone(&fetched);
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_plan_balance_store_for_test(store.clone());
        root.set_plan_balance_fetch_for_test(Arc::new(move |_| {
            *observed.lock().unwrap() += 1;
            Ok(PlanBalanceInfo {
                frozen: false,
                amount: Some(AmountInfo {
                    value: "2.00".to_owned(),
                    currency: "CNY".to_owned(),
                }),
                windows: None,
            })
        }));
    });
    root.update(cx, |root, cx| {
        root.restart_plan_balance_runtime_for_test(cx)
    });
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_configured(PlanBalanceSource::DeepSeek)
    });
    open_plan_balance(&root, &mut window);
    root.update(cx, |root, cx| {
        root.force_plan_balance_inflight_for_test(PlanBalanceSource::DeepSeek, cx);
    });

    // 旧 fetch 在途时保存新凭据：新代次令牌被保留等待旧任务结束补投。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.set_plan_balance_token_for_test("sk-test-plan-token-2", window, cx);
        });
    });
    let save = window.debug_bounds("plan-balance-save-token").unwrap();
    window.simulate_click(save.center(), Modifiers::default());
    wait_until(&root, &mut window, cx, |root| {
        !root.tasks.is_registered(TaskId::PlanBalanceTokenSave)
            && store
                .load(&target)
                .unwrap()
                .is_some_and(|secret| secret.as_bytes() == b"sk-test-plan-token-2")
    });
    assert_eq!(
        *fetched.lock().unwrap(),
        0,
        "旧任务占用身份期间不得发起新请求"
    );

    root.update(cx, |root, cx| {
        root.finish_forced_plan_balance_inflight_for_test(PlanBalanceSource::DeepSeek, cx);
    });
    wait_until(&root, &mut window, cx, |root| {
        root.plan_balance_view(PlanBalanceSource::DeepSeek)
            .is_some_and(|view| {
                view.result
                    .and_then(|info| info.amount)
                    .is_some_and(|amount| amount.value == "2.00")
                    && !view.loading
            })
    });
    assert_eq!(
        *fetched.lock().unwrap(),
        1,
        "旧任务结束后必须补投新代次查询"
    );
}
