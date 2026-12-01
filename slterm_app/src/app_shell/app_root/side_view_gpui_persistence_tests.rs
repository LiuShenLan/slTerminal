use gpui::TestAppContext;
use serde_json::json;
use slterm_workspace::{ViewKey, ViewState};

use super::*;
use crate::app_shell::app_root::side_view_host::SideViewHost;
use slterm_sidebar::SidebarState;

fn nav_state(registry: &ViewStateRegistry, scroll: f64) -> SideViewState {
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let state = ViewState::new(&key, json!({"projects": [], "scroll": scroll}), registry).unwrap();
    SideViewState::from_view_state(SideViewId::Nav, state).unwrap()
}

/// 旧实体仍被强引用时，同一 update 关闭重开也使用关闭快照；旧代次延迟析构不得回写。
#[gpui::test]
fn side_view_same_update_reopen_uses_latest_state_and_blocks_stale_drop(cx: &mut TestAppContext) {
    let registry = workspace_view_state_registry();
    let cache = Rc::new(RefCell::new(BTreeMap::from([(
        SideViewId::Nav,
        nav_state(&registry, 7.0),
    )])));
    let mut host = cx.update(|cx| {
        SideViewHost::new(
            SidebarState::default(),
            SideViewController::new(
                cx,
                Rc::clone(&cache),
                Arc::clone(&registry),
                None,
                Default::default(),
                Default::default(),
            ),
        )
    });
    let old = host.instance(SideViewId::Nav).unwrap().clone();
    cx.update(|cx| {
        old.update(cx, |view, _| {
            view.state = nav_state(&registry, 42.0);
        });
        host.close_view(
            SideViewId::Nav,
            SideViewController::new(
                cx,
                Rc::clone(&cache),
                Arc::clone(&registry),
                None,
                Default::default(),
                Default::default(),
            ),
        );
        host.click_button(
            SideViewId::Nav,
            SideViewController::new(
                cx,
                Rc::clone(&cache),
                Arc::clone(&registry),
                None,
                Default::default(),
                Default::default(),
            ),
        )
        .unwrap();
    });

    let reopened = host.instance(SideViewId::Nav).unwrap().clone();
    cx.update(|cx| {
        assert_eq!(
            reopened.read(cx).view_state().unwrap().state()["scroll"],
            json!(42.0),
            "重开必须立即读取旧实体的同步关闭快照"
        );
        reopened.update(cx, |view, _| {
            view.state = nav_state(&registry, 84.0);
        });
        host.close_view(
            SideViewId::Nav,
            SideViewController::new(
                cx,
                Rc::clone(&cache),
                Arc::clone(&registry),
                None,
                Default::default(),
                Default::default(),
            ),
        );
    });
    drop(old);
    // 驱动延迟释放，确保旧实体 Drop 真正执行而不是只做强计数断言。
    cx.update(|_| {});
    cx.run_until_parked();
    assert_eq!(
        cache.borrow()[&SideViewId::Nav]
            .to_view_state(&registry)
            .unwrap()
            .state()["scroll"],
        json!(84.0),
        "旧代次延迟 Drop 不得覆盖新实体状态"
    );
    host.shutdown();
}
