//! 设置页套餐余量：凭据保存/删除、手动刷新与只读结果展示。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::Modifiers;

use super::*;
use crate::plan_balance::{AmountInfo, PlanBalanceInfo, PlanBalanceSource};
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
    predicate: impl FnMut(&AppRoot) -> bool,
) {
    super::agent_files_support::wait_until(root, window, cx, "套餐余量状态", predicate);
}

fn open_plan_balance(root: &Entity<AppRoot>, window: &mut VisualTestContext) {
    open_plan_balance_page(root, window);
    let open = window.debug_bounds("settings-open-plan-balance").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(window);
}

fn open_plan_balance_page(root: &Entity<AppRoot>, window: &mut VisualTestContext) {
    super::settings_pages::focus_workspace(root, window);
    super::settings_pages::open_settings(window);
    draw_frame(window);
    let page = window.debug_bounds("settings-page-plan-balance").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(window);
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

    root_update(&mut window, &root, |root, window, cx| {
        root.set_plan_balance_token_for_test("sk-test-plan-token", window, cx);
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
    open_settings_overlay(&root, &mut window);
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

struct ManualClock(std::sync::Mutex<std::time::SystemTime>);

impl crate::plan_balance::service::Clock for ManualClock {
    fn now(&self) -> std::time::SystemTime {
        *self.0.lock().unwrap()
    }
}
