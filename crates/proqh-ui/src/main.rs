// Release 版以 GUI 子系统启动，避免带出控制台黑框；debug 版保留控制台方便看日志
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui::*;

mod app;
use app::ProqhApp;

fn main() {
    let autorun = std::env::args().any(|a| a == "--autorun");

    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1100.0), px(760.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // 用原生标题栏：Windows 下自带拖动/最小化/关闭，避免自绘标题栏拖不动
            titlebar: Some(TitlebarOptions {
                title: Some("Proqh".into()),
                appears_transparent: false,
                ..Default::default()
            }),
            ..Default::default()
        };

        let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<ProqhApp>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot_in_window = slot.clone();

        cx.open_window(options, move |_, cx| {
            let entity = cx.new(|cx| ProqhApp::new(cx, autorun));
            *slot_in_window.borrow_mut() = Some(entity.clone());
            entity
        })
        .expect("打开窗口失败");
        cx.activate(true);

        let entity = slot.borrow().clone().expect("窗口实体已创建");

        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            let _ = cx.update_entity(&entity, |this, cx| {
                if this.should_autorun {
                    this.should_autorun = false;
                    this.start_run(cx);
                }
            });
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                let alive = cx.update_entity(&entity, |this, cx| this.pump_events(cx));
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    });
}
