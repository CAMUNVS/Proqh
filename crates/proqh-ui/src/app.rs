use gpui::*;
use proqh_core::{
    autostart, fmt_secs, task_from_path, Config, Event, FailurePolicy, Node, NodeKind, Runner, Task,
    TaskStatus,
};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

// ---------- 配色 ----------
const BG: u32 = 0xf6f7f9;
const GRID: u32 = 0xe6e9ee;
const CARD: u32 = 0xffffff;
const TEXT: u32 = 0x111827;
const SUB: u32 = 0x6b7280;
const LINE: u32 = 0xdfe3e8;
const ACCENT: u32 = 0x2563eb;
const ACCENT_SOFT: u32 = 0xdbeafe;
const GREEN: u32 = 0x16a34a;
const RED: u32 = 0xdc2626;
const MUTED: u32 = 0x64748b;
const WIRE: u32 = 0xa9bad2;
const PORT: u32 = 0x8398b8;

// ---------- 几何（世界坐标，不随缩放变化） ----------
const NODE_W: f32 = 252.0;
const NODE_H: f32 = 104.0;
/// 顶栏 / 底部状态栏高度
const TOP_H: f32 = 46.0;
const STATUS_H: f32 = 26.0;
/// 左侧抽屉（节点库）宽度
const RAIL_W: f32 = 190.0;
/// 画布左侧留白；抽屉打开时额外让出抽屉宽度，避免节点被盖住
const PAD_L: f32 = 24.0;
const PORT_R: f32 = 5.5;
/// 端口命中半径（屏幕像素）
const PORT_HIT: f32 = 14.0;

fn text(s: impl Into<String>) -> SharedString {
    SharedString::from(s.into())
}

/// Pixels → f32
fn f(v: Pixels) -> f32 {
    f32::from(v)
}

fn policy_label(p: FailurePolicy) -> String {
    match p {
        FailurePolicy::Abort => "失败中断".into(),
        FailurePolicy::Skip => "失败跳过".into(),
        FailurePolicy::Retry(n) => format!("失败重试{n}次"),
    }
}

fn next_policy(p: FailurePolicy) -> FailurePolicy {
    match p {
        FailurePolicy::Abort => FailurePolicy::Skip,
        FailurePolicy::Skip => FailurePolicy::Retry(1),
        FailurePolicy::Retry(1) => FailurePolicy::Retry(2),
        FailurePolicy::Retry(2) => FailurePolicy::Retry(3),
        _ => FailurePolicy::Abort,
    }
}

/// 连线样式（0..=3，存进 config.wire_style）
const WIRE_STYLES: usize = 4;

fn wire_style_name(i: u8) -> &'static str {
    match i {
        0 => "贝塞尔·横S",
        1 => "正交·圆角",
        2 => "正交·硬折",
        _ => "直线",
    }
}

// ---------- 视图变换：世界坐标 → 屏幕坐标 ----------
#[derive(Clone, Copy)]
struct View {
    scale: f32,
    pan_x: f32,
    pan_y: f32,
    /// 抽屉占位（打开时 = RAIL_W，否则 0）
    rail: f32,
}

impl Default for View {
    fn default() -> Self {
        Self {
            scale: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            rail: 0.0,
        }
    }
}

impl View {
    /// 画布 x 原点：基础留白 + 抽屉占位
    fn ox(&self) -> f32 {
        PAD_L + self.rail
    }
    fn sx(&self, x: f32) -> f32 {
        self.ox() + x * self.scale + self.pan_x
    }
    fn sy(&self, y: f32) -> f32 {
        TOP_H + y * self.scale + self.pan_y
    }
    fn to_world(&self, p: Point<Pixels>) -> (f32, f32) {
        (
            (f(p.x) - self.ox() - self.pan_x) / self.scale,
            (f(p.y) - TOP_H - self.pan_y) / self.scale,
        )
    }
    /// 以屏幕上某点为锚缩放
    fn zoom_by(&mut self, mx: f32, my: f32, factor: f32) {
        let old = self.scale;
        let new = (old * factor).clamp(0.3, 2.6);
        if (new - old).abs() < 1e-5 {
            return;
        }
        // 保持鼠标下的世界坐标不动
        let ox = self.ox();
        let wx = (mx - ox - self.pan_x) / old;
        let wy = (my - TOP_H - self.pan_y) / old;
        self.scale = new;
        self.pan_x = mx - ox - wx * new;
        self.pan_y = my - TOP_H - wy * new;
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Idle,
    Drag {
        id: u64,
        ox: f32,
        oy: f32,
    },
    Pan {
        x0: f32,
        y0: f32,
        px: f32,
        py: f32,
    },
    Link {
        from: u64,
    },
}

pub struct ProqhApp {
    pub config: Config,
    statuses: HashMap<u64, TaskStatus>,
    running: bool,
    runner: Option<Arc<Runner>>,
    receiver: Option<Receiver<Event>>,
    view: View,
    mode: Mode,
    cursor: Point<Pixels>,
    selected: Option<u64>,
    notice: String,
    autostart_on: bool,
    pub should_autorun: bool,
    /// 等待秒数输入框的焦点
    secs_focus: FocusHandle,
    /// 正在编辑的文本（None = 直接显示节点当前值）
    secs_buf: Option<String>,
    /// 输入框是否处于编辑态
    secs_editing: bool,
    /// 等待时长单位：false = 秒，true = 分
    secs_unit_min: bool,
    /// 刚点进输入框，下一次输入数字时整体替换
    secs_fresh: bool,
    /// 顶栏下拉：目录面板
    menu_open: bool,
    /// 顶栏下拉：设置面板
    settings_open: bool,
    /// 左侧抽屉（节点库）是否展开
    library_open: bool,
    /// 画布根节点的键盘焦点（Backspace 删除）
    root_focus: FocusHandle,
    /// 首帧是否已把焦点交给画布根节点
    focus_init: bool,
}

impl ProqhApp {
    pub fn new(cx: &mut Context<Self>, autorun: bool) -> Self {
        let config = Config::load().unwrap_or_default();
        let autostart_on = autostart::is_enabled().unwrap_or(config.autostart);
        let should_autorun = autorun && config.run_on_boot;
        let notice = if config.nodes.is_empty() {
            "把 exe 或快捷方式拖进来".into()
        } else {
            format!("已载入 {} 个节点", config.nodes.len())
        };
        Self {
            config,
            statuses: HashMap::new(),
            running: false,
            runner: None,
            receiver: None,
            view: View::default(),
            mode: Mode::Idle,
            cursor: point(px(0.0), px(0.0)),
            selected: None,
            notice,
            autostart_on,
            should_autorun,
            secs_focus: cx.focus_handle(),
            secs_buf: None,
            secs_editing: false,
            secs_unit_min: false,
            secs_fresh: false,
            menu_open: false,
            settings_open: false,
            library_open: false,
            root_focus: cx.focus_handle(),
            focus_init: false,
        }
    }

    // ---------- 执行 ----------

    pub fn pump_events(&mut self, cx: &mut Context<Self>) {
        let Some(rx) = &self.receiver else {
            return;
        };
        let events: Vec<Event> = rx.try_iter().collect();
        if events.is_empty() {
            return;
        }
        let order = self.config.execution_order().unwrap_or_default();
        for ev in events {
            match ev {
                Event::RunStarted => {
                    self.running = true;
                    self.statuses.clear();
                    self.notice = "开始执行…".into();
                }
                Event::TaskStarted(i) => {
                    if let Some(idx) = order.get(i) {
                        self.statuses
                            .insert(self.config.nodes[*idx].id, TaskStatus::Running);
                    }
                }
                Event::TaskFinished(i, st) => {
                    if let Some(idx) = order.get(i) {
                        self.statuses.insert(self.config.nodes[*idx].id, st);
                    }
                }
                Event::RunFinished => {
                    self.running = false;
                    self.notice = "执行完毕".into();
                }
            }
        }
        cx.notify();
    }

    pub fn start_run(&mut self, cx: &mut Context<Self>) {
        if self.running || self.config.nodes.is_empty() {
            return;
        }
        let order = match self.config.execution_order() {
            Ok(o) => o,
            Err(e) => {
                self.notice = e;
                cx.notify();
                return;
            }
        };
        let nodes: Vec<Node> = order.iter().map(|&i| self.config.nodes[i].clone()).collect();

        let (tx, rx) = channel();
        let runner = Arc::new(Runner::new());
        self.runner = Some(runner.clone());
        self.receiver = Some(rx);
        std::thread::spawn(move || {
            runner.run_all(&nodes, |ev| {
                let _ = tx.send(ev);
            });
        });
        cx.notify();
    }

    fn stop_run(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = &self.runner {
            r.cancel();
        }
        self.notice = "正在停止…".into();
        cx.notify();
    }

    // ---------- 坐标与命中 ----------

    fn out_port_screen(&self, n: &Node) -> (f32, f32) {
        (
            self.view.sx(n.x + NODE_W),
            self.view.sy(n.y + NODE_H / 2.0),
        )
    }

    fn in_port_screen(&self, n: &Node) -> (f32, f32) {
        (self.view.sx(n.x), self.view.sy(n.y + NODE_H / 2.0))
    }

    /// 屏幕坐标落在哪个节点卡片里（后加的在上层）
    fn hit_node_at(&self, x: f32, y: f32) -> Option<u64> {
        let w = NODE_W * self.view.scale;
        let h = NODE_H * self.view.scale;
        self.config.nodes.iter().rev().find_map(|n| {
            let l = self.view.sx(n.x);
            let t = self.view.sy(n.y);
            if x >= l && x <= l + w && y >= t && y <= t + h {
                Some(n.id)
            } else {
                None
            }
        })
    }

    fn hit_out_port_at(&self, x: f32, y: f32) -> Option<u64> {
        self.config.nodes.iter().rev().find_map(|n| {
            let (px_, py_) = self.out_port_screen(n);
            if (x - px_).abs() <= PORT_HIT && (y - py_).abs() <= PORT_HIT {
                Some(n.id)
            } else {
                None
            }
        })
    }

    fn hit_in_port_at(&self, x: f32, y: f32) -> Option<u64> {
        self.config.nodes.iter().rev().find_map(|n| {
            let (px_, py_) = self.in_port_screen(n);
            if (x - px_).abs() <= PORT_HIT && (y - py_).abs() <= PORT_HIT {
                Some(n.id)
            } else {
                None
            }
        })
    }

    /// 拉线松手时的目标：入口圆点优先，其次落在卡片任意位置
    fn link_target_at(&self, x: f32, y: f32) -> Option<u64> {
        self.hit_in_port_at(x, y)
            .or_else(|| self.hit_node_at(x, y))
    }

    // ---------- 画布交互 ----------

    fn add_dropped(&mut self, paths: &[std::path::PathBuf], at: Point<Pixels>, cx: &mut Context<Self>) {
        let (wx, wy) = self.view.to_world(at);
        let mut x = wx - NODE_W / 2.0;
        let mut y = wy - NODE_H / 2.0;
        for p in paths {
            if self
                .config
                .nodes
                .iter()
                .any(|n| n.task.program.eq_ignore_ascii_case(&p.display().to_string()))
            {
                continue;
            }
            let task = task_from_path(p);
            let id = self.config.next_id();
            self.config.nodes.push(Node {
                id,
                kind: NodeKind::Launch,
                task,
                secs: None,
                x: x.max(8.0),
                y: y.max(8.0),
            });
            self.statuses.insert(id, TaskStatus::Pending);
            self.selected = Some(id);
            y += NODE_H + 24.0;
            x += 22.0;
        }
        self.notice = "拖入即成节点，右侧圆点拖到另一个节点上完成连接".into();
        let _ = self.config.save();
        cx.notify();
    }

    /// 输入框里显示的文字（按当前单位）
    fn secs_display(&self, node: &Node) -> String {
        if let Some(buf) = &self.secs_buf {
            let caret = if self.secs_editing { "▏" } else { "" };
            return format!("{buf}{caret}");
        }
        let (v, dec) = if self.secs_unit_min {
            (node.wait_secs() / 60.0, 100.0)
        } else {
            (node.wait_secs(), 10.0)
        };
        fmt_secs((v * dec).round() / dec)
    }

    /// 把输入框文本写回节点
    fn commit_secs(&mut self, id: u64) {
        let Some(buf) = self.secs_buf.clone() else {
            return;
        };
        let Ok(v) = buf.trim().parse::<f32>() else {
            return;
        };
        if v <= 0.0 {
            return;
        }
        let secs = if self.secs_unit_min { v * 60.0 } else { v };
        let secs = secs.clamp(0.1, 86400.0);
        if let Some(n) = self.config.node_mut(id) {
            n.secs = Some(secs);
            n.task.name = format!("等待 {} 秒", fmt_secs(secs));
        }
        let _ = self.config.save();
    }

    /// 添加一个「等待 N 秒」事件节点，接在最后一个节点右边
    fn add_wait_node(&mut self, cx: &mut Context<Self>) {
        let (x, y) = match self.config.nodes.last() {
            Some(n) => (n.x + NODE_W + 80.0, n.y),
            None => (230.0, 210.0),
        };
        let id = self.config.next_id();
        self.config.nodes.push(Node {
            id,
            kind: NodeKind::Wait,
            task: Task {
                name: "等待 3 秒".into(),
                program: String::new(),
                args: Vec::new(),
                working_dir: None,
                wait: false,
                on_failure: FailurePolicy::Skip,
                timeout_secs: None,
                show_console: false,
            },
            secs: Some(3.0),
            x: x.max(210.0),
            y: y.max(8.0),
        });
        self.statuses.insert(id, TaskStatus::Pending);
        self.selected = Some(id);
        self.secs_buf = None;
        self.secs_editing = false;
        self.notice = "已添加事件节点：等待 3 秒，点卡片里的数字改时长".into();
        let _ = self.config.save();
        cx.notify();
    }

    fn delete_node(&mut self, id: u64, cx: &mut Context<Self>) {
        self.config.remove_node(id);
        self.statuses.remove(&id);
        if self.selected == Some(id) {
            self.selected = None;
        }
        self.notice = "已删除节点（Backspace）".into();
        let _ = self.config.save();
        cx.notify();
    }

    fn toggle_autostart(&mut self, cx: &mut Context<Self>) {
        let target = !self.autostart_on;
        match autostart::set_enabled(target) {
            Ok(()) => {
                self.autostart_on = target;
                self.config.autostart = target;
                let _ = self.config.save();
                self.notice = if target {
                    "已开启开机自启".into()
                } else {
                    "已关闭开机自启".into()
                };
            }
            Err(e) => self.notice = format!("自启设置失败：{e}"),
        }
        cx.notify();
    }

    fn toggle_run_on_boot(&mut self, cx: &mut Context<Self>) {
        self.config.run_on_boot = !self.config.run_on_boot;
        let _ = self.config.save();
        self.notice = if self.config.run_on_boot {
            "开机自启后会自动跑一遍".into()
        } else {
            "开机自启后仅待命".into()
        };
        cx.notify();
    }

    // ---------- 视图：网格 ----------

    fn canvas_layer(&self) -> impl IntoElement {
        let s = self.view.scale;
        let (pan_x, pan_y) = (self.view.pan_x, self.view.pan_y);
        let shift = self.view.ox();

        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let w = f(bounds.size.width);
                let h = f(bounds.size.height);
                let step = 26.0 * s;

                if step > 6.0 {
                    let mut grid = PathBuilder::stroke(px(1.0));
                    let ox = (pan_x + shift).rem_euclid(step);
                    let mut x = ox - step;
                    while x < w {
                        grid.move_to(point(px(x), px(0.0)));
                        grid.line_to(point(px(x), px(h)));
                        x += step;
                    }
                    let oy = (pan_y + TOP_H).rem_euclid(step);
                    let mut y = oy - step;
                    while y < h {
                        grid.move_to(point(px(0.0), px(y)));
                        grid.line_to(point(px(w), px(y)));
                        y += step;
                    }
                    if let Ok(path) = grid.build() {
                        window.paint_path(path, rgb(GRID));
                    }
                }
            },
        )
        .absolute()
        .inset_0()
    }

    // ---------- 视图：连线（画在卡片之上，保证端点始终贴着圆点） ----------

    fn wires_layer(&self) -> impl IntoElement {
        let s = self.view.scale;
        let (pan_x, pan_y) = (self.view.pan_x, self.view.pan_y);
        let ox = self.view.ox();

        let mut segs: Vec<(f32, f32, f32, f32, bool)> = Vec::new();
        for e in &self.config.edges {
            if let (Some(a), Some(b)) = (self.config.node(e.from), self.config.node(e.to)) {
                let active = self
                    .statuses
                    .get(&e.from)
                    .map(|s| *s == TaskStatus::Running)
                    .unwrap_or(false);
                segs.push((
                    ox + a.x * s + pan_x + NODE_W * s,
                    TOP_H + (a.y + NODE_H / 2.0) * s + pan_y,
                    ox + b.x * s + pan_x,
                    TOP_H + (b.y + NODE_H / 2.0) * s + pan_y,
                    active,
                ));
            }
        }

        let rubber = if let Mode::Link { from } = self.mode {
            self.config.node(from).map(|n| {
                (
                    ox + n.x * s + pan_x + NODE_W * s,
                    TOP_H + (n.y + NODE_H / 2.0) * s + pan_y,
                )
            })
        } else {
            None
        };
        let cursor = (f(self.cursor.x), f(self.cursor.y));
        let has_target = matches!(self.mode, Mode::Link { .. })
            && self.link_target_at(cursor.0, cursor.1).is_some();
        let style = self.config.wire_style.min(WIRE_STYLES as u8 - 1);

        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                for (ax, ay, bx, by, active) in segs {
                    if let Some(path) =
                        wire_path(ax, ay, bx, by, if active { 2.8 } else { 2.2 }, style)
                    {
                        window.paint_path(path, rgb(if active { ACCENT } else { WIRE }));
                    }
                }

                if let Some((ax, ay)) = rubber {
                    let (bx, by) = cursor;
                    if let Some(path) = wire_path(ax, ay, bx, by, 2.2, style) {
                        window.paint_path(path, rgb(if has_target { GREEN } else { ACCENT }));
                    }
                }
            },
        )
        .absolute()
        .inset_0()
    }

    // ---------- 视图：端口圆点（画在卡片之上，坐标与连线同源） ----------

    fn ports_layer(&self) -> impl IntoElement {
        let s = self.view.scale;
        let r = (PORT_R * s).clamp(3.5, 9.0);
        let mut ports: Vec<(f32, f32, u32)> = Vec::new();
        for n in &self.config.nodes {
            let (ox, oy) = self.out_port_screen(n);
            let (ix, iy) = self.in_port_screen(n);
            let linked_out = self.config.edges.iter().any(|e| e.from == n.id);
            ports.push((ix, iy, PORT));
            ports.push((ox, oy, if linked_out { ACCENT } else { PORT }));
        }

        // 悬停高亮位置（在闭包外算好，闭包必须 'static）
        let (cx_, cy_) = (f(self.cursor.x), f(self.cursor.y));
        let hover_out_pos = self.hit_out_port_at(cx_, cy_).and_then(|id| {
            self.config
                .node(id)
                .map(|n| self.out_port_screen(n))
        });
        let hover_in_pos = if matches!(self.mode, Mode::Link { .. }) {
            self.link_target_at(cx_, cy_)
                .and_then(|id| self.config.node(id).map(|n| self.in_port_screen(n)))
        } else {
            None
        };

        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                for (x, y, color) in ports {
                    if let Some(p) = circle_path(x, y, r) {
                        window.paint_path(p, rgb(0xffffff));
                    }
                    if let Some(sp) = ring_path(x, y, r) {
                        window.paint_path(sp, rgb(color));
                    }
                }
                if let Some((x, y)) = hover_out_pos {
                    if let Some(hp) = ring_path(x, y, r + 5.0) {
                        window.paint_path(hp, rgb(ACCENT_SOFT));
                    }
                }
                if let Some((x, y)) = hover_in_pos {
                    if let Some(hp) = ring_path(x, y, r + 5.0) {
                        window.paint_path(hp, rgb(0xd1fae5));
                    }
                }
            },
        )
        .absolute()
        .inset_0()
    }

    // ---------- 节点卡片 ----------

    fn node_view(&self, node: &Node, order_no: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let s = self.view.scale;
        let id = node.id;
        let status = self.statuses.get(&id).cloned().unwrap_or(TaskStatus::Pending);
        let (dot, status_text) = match &status {
            TaskStatus::Success => (GREEN, status.label()),
            TaskStatus::Failed(_) | TaskStatus::Timeout => (RED, status.label()),
            TaskStatus::Running => (ACCENT, status.label()),
            TaskStatus::Canceled | TaskStatus::Skipped => (MUTED, status.label()),
            _ => (0xc7ccd6, status.label()),
        };
        let selected = self.selected == Some(id);
        let is_target = matches!(self.mode, Mode::Link { .. })
            && self
                .link_target_at(f(self.cursor.x), f(self.cursor.y))
                .map(|t| t == id)
                .unwrap_or(false);
        let is_wait = node.kind == NodeKind::Wait;
        let detail = if is_wait {
            "事件节点 · 到时自动继续".to_string()
        } else {
            node.task
                .program
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(&node.task.program)
                .to_string()
        };
        let card_bg = if is_wait { 0xf4f8ff } else { CARD };
        let border = if selected || is_target {
            ACCENT
        } else if status == TaskStatus::Running {
            ACCENT
        } else {
            LINE
        };

        let title_size = (13.0 * s).max(7.5);
        let small_size = (10.0 * s).max(6.5);
        let badge = (18.0 * s).max(13.0);

        div()
            .absolute()
            .left(px(self.view.sx(node.x)))
            .top(px(self.view.sy(node.y)))
            .w(px(NODE_W * s))
            .h(px(NODE_H * s))
            .rounded(px((11.0 * s).max(4.0)))
            .bg(rgb(card_bg))
            .border(px((1.0 * s).max(0.8)))
            .border_color(rgb(border))
            .shadow_sm()
            .child(
                // 序号徽标
                div()
                    .absolute()
                    .left(px(-badge * 0.42))
                    .top(px(-badge * 0.42))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(badge))
                    .rounded_full()
                    .bg(rgb(if selected { ACCENT } else { 0x9db6dd }))
                    .text_size(px((9.5 * s).max(6.0)))
                    .text_color(rgb(0xffffff))
                    .child(text(
                        order_no
                            .map(|n| (n + 1).to_string())
                            .unwrap_or_else(|| "–".into()),
                    )),
            )
            .child(
                // 删除
                div()
                    .id(("del", id))
                    .absolute()
                    .right(px(5.0 * s))
                    .top(px(3.0 * s))
                    .px(px(4.0 * s))
                    .rounded(px(4.0 * s))
                    .text_size(px((11.0 * s).max(7.0)))
                    .text_color(rgb(0xc5cbd6))
                    .cursor_pointer()
                    .hover(|st| st.text_color(rgb(RED)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete_node(id, cx);
                        }),
                    )
                    .child(text("×")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .h_full()
                    .pl(px(12.0 * s))
                    .pr(px(20.0 * s))
                    .gap(px(3.0 * s))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0 * s))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_size(px(title_size))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(TEXT))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(text(node.title())),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.0 * s))
                                    .child(
                                        div()
                                            .size(px((5.5 * s).max(3.0)))
                                            .rounded_full()
                                            .bg(rgb(dot)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(small_size))
                                            .text_color(rgb(dot))
                                            .child(text(status_text)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(small_size))
                            .text_color(rgb(SUB))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(text(detail)),
                    )
                    .child(if is_wait {
                        self.wait_row(node, s, cx)
                    } else {
                        self.launch_row(node, s, cx)
                    }),
            )
            .into_any_element()
    }

    // ---------- 左侧节点库 ----------

    fn library(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .bottom(px(0.0))
            .w(px(RAIL_W))
            .flex()
            .flex_col()
            .gap_2()
            .pt(px(TOP_H + 12.0))
            .pb(px(STATUS_H + 12.0))
            .px_3()
            .bg(rgb(0xfbfcfe))
            .border_r_1()
            .border_color(rgb(LINE))
            .shadow_md()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.root_focus);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(SUB))
                            .child(text("节点库")),
                    )
                    .child(
                        div()
                            .id("lib_close")
                            .px_1()
                            .rounded(px(4.0))
                            .text_size(px(11.0))
                            .text_color(rgb(0x9aa4b2))
                            .cursor_pointer()
                            .hover(|st| st.text_color(rgb(RED)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    window.focus(&this.root_focus);
                                    this.library_open = false;
                                    cx.notify();
                                }),
                            )
                            .child(text("✕")),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0xa3acb9))
                    .child(text("事件")),
            )
            .child(
                div()
                    .id("lib_wait")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(0xf4f8ff))
                    .border_1()
                    .border_color(rgb(0xd9e6ff))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0xe8f1ff)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.root_focus);
                            this.add_wait_node(cx);
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(20.0))
                            .rounded(px(5.0))
                            .bg(rgb(ACCENT))
                            .text_size(px(11.0))
                            .text_color(rgb(0xffffff))
                            .child(text("⏱")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(rgb(TEXT))
                            .child(text("等待")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x9aa4b2))
                            .child(text("＋")),
                    ),
            )
            .child(div().h(px(1.0)).bg(rgb(LINE)).my_1())
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0xa3acb9))
                    .child(text("程序")),
            )
            .child(
                div()
                    .px_2()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_dashed()
                    .border_color(rgb(0xd8dee8))
                    .text_size(px(10.0))
                    .text_color(rgb(0x98a2b1))
                    .child(text("把 exe / 快捷方式拖进画布")),
            )
    }

    // ---------- 工具栏 / 参数条 ----------
    // ---------- 顶栏：设置 / 目录 / 视图 ----------

    fn topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let run_label: SharedString = if self.running {
            "执行中…".into()
        } else {
            "▶ 开始".into()
        };
        let can_run = !self.running && !self.config.nodes.is_empty();
        let zoom = format!("{}%", (self.view.scale * 100.0).round() as i32);

        div()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .right(px(0.0))
            .h(px(TOP_H))
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .bg(rgb(CARD))
            .border_b_1()
            .border_color(rgb(LINE))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.root_focus);
                }),
            )
            .child(self.chip(
                "set_open",
                "设置".into(),
                cx.listener(|this, _, _, cx| {
                    this.settings_open = !this.settings_open;
                    this.menu_open = false;
                    cx.notify();
                }),
            ))
            .child(self.chip(
                "dir_open",
                "目录".into(),
                cx.listener(|this, _, _, cx| {
                    this.menu_open = !this.menu_open;
                    this.settings_open = false;
                    cx.notify();
                }),
            ))
            .child(div().w(px(1.0)).h(px(18.0)).bg(rgb(LINE)).mx_2())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(TEXT))
                            .child(text("Proqh")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x9aa4b2))
                            .child(text("拖入程序 · 圆点拉线 · Backspace 删除")),
                    ),
            )
            .child(div().flex_1())
            .child(self.chip("zoom_out", "−".into(), cx.listener(|this, _, _, cx| {
                let (mx, my) = (f(this.cursor.x), f(this.cursor.y));
                this.view.zoom_by(mx, my, 0.8);
                cx.notify();
            })))
            .child(self.chip("zoom_reset", zoom.into(), cx.listener(|this, _, _, cx| {
                this.view = View::default();
                this.notice = "视图已复位".into();
                cx.notify();
            })))
            .child(self.chip("zoom_in", "＋".into(), cx.listener(|this, _, _, cx| {
                let (mx, my) = (f(this.cursor.x), f(this.cursor.y));
                this.view.zoom_by(mx, my, 1.25);
                cx.notify();
            })))
            .child(self.chip(
                "wire",
                format!("连线：{}", wire_style_name(self.config.wire_style)).into(),
                cx.listener(|this, _, _, cx| {
                    this.config.wire_style =
                        (this.config.wire_style as usize % WIRE_STYLES + 1) as u8 % WIRE_STYLES as u8;
                    let _ = this.config.save();
                    this.notice = format!("连线样式：{}", wire_style_name(this.config.wire_style));
                    cx.notify();
                }),
            ))
            .child(self.chip(
                "stop",
                "停止".into(),
                cx.listener(|this, _, _, cx| this.stop_run(cx)),
            ))
            .child(self.primary_btn(
                run_label,
                can_run,
                cx.listener(|this, _, _, cx| this.start_run(cx)),
            ))
    }

    /// 「目录」下拉：目前只有节点库，插件占位
    fn dir_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .left(px(60.0))
            .top(px(TOP_H + 4.0))
            .w(px(212.0))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_lg()
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(LINE))
            .shadow_md()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.root_focus);
                }),
            )
            .child(
                div()
                    .id("dir_library")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|st| st.bg(rgb(0xeef4ff)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.root_focus);
                            this.library_open = true;
                            this.menu_open = false;
                            this.notice = "节点库已打开，点 ✕ 收起".into();
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(TEXT))
                            .child(text("节点库")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb(0x9aa4b2))
                            .child(text("事件 · 等待")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_2()
                    .rounded_md()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xaab2be))
                            .child(text("插件")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(rgb(0xc2c9d4))
                            .child(text("即将支持")),
                    ),
            )
    }

    /// 「设置」下拉
    fn settings_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let wire = format!("连线样式：{}", wire_style_name(self.config.wire_style));
        let auto = format!("开机自启：{}", if self.autostart_on { "开" } else { "关" });
        let boot = format!(
            "自启即跑：{}",
            if self.config.run_on_boot { "开" } else { "关" }
        );

        div()
            .absolute()
            .left(px(8.0))
            .top(px(TOP_H + 4.0))
            .w(px(272.0))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(LINE))
            .shadow_md()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.root_focus);
                }),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(SUB))
                    .child(text("设置")),
            )
            .child(self.chip(
                "s_wire",
                wire.into(),
                cx.listener(|this, _, _, cx| {
                    this.config.wire_style =
                        (this.config.wire_style as usize % WIRE_STYLES + 1) as u8 % WIRE_STYLES as u8;
                    let _ = this.config.save();
                    cx.notify();
                }),
            ))
            .child(self.chip(
                "s_auto",
                auto.into(),
                cx.listener(|this, _, _, cx| this.toggle_autostart(cx)),
            ))
            .child(self.chip(
                "s_boot",
                boot.into(),
                cx.listener(|this, _, _, cx| this.toggle_run_on_boot(cx)),
            ))
            .child(div().h(px(1.0)).bg(rgb(LINE)).my_1())
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(rgb(0x9aa4b2))
                    .child(text("快捷键  选中节点后按 Backspace 删除")),
            )
    }

    // ---------- 底部：实时监测 ----------

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let total = self.config.nodes.len();
        let edges = self.config.edges.len();
        let zoom = format!("{}%", (self.view.scale * 100.0).round() as i32);
        let done = self
            .statuses
            .values()
            .filter(|s| matches!(s, TaskStatus::Success))
            .count();
        let run_txt = if self.running {
            format!("执行中 · 成功 {done}/{total}")
        } else {
            "就绪".to_string()
        };
        let dot = if self.running { ACCENT } else { 0x22c55e };
        let sel = self
            .selected
            .and_then(|id| self.config.node(id))
            .map(|n| n.title())
            .unwrap_or_else(|| "未选中节点".into());

        div()
            .absolute()
            .left(px(0.0))
            .right(px(0.0))
            .bottom(px(0.0))
            .h(px(STATUS_H))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .bg(rgb(CARD))
            .border_t_1()
            .border_color(rgb(LINE))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.root_focus);
                }),
            )
            .child(div().size(px(6.0)).rounded_full().bg(rgb(dot)))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(SUB))
                    .child(text(run_txt)),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(0xc2c9d4))
                    .child(text("·")),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(0x9aa4b2))
                    .child(text(format!("选中：{sel}"))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(0x9aa4b2))
                    .child(text(format!("节点 {total} · 连线 {edges} · 缩放 {zoom}"))),
            )
    }


    /// 等待节点卡片内：单位切换 + 时长输入
    fn wait_row(&self, node: &Node, s: f32, cx: &mut Context<Self>) -> AnyElement {
        let id = node.id;
        let shown = self.secs_display(node);
        let editing = self.secs_editing;
        let unit = if self.secs_unit_min { "单位：分" } else { "单位：秒" };

        div()
            .flex()
            .items_center()
            .gap(px((5.0 * s).max(3.0)))
            .mt(px((2.0 * s).max(1.0)))
            .child(self.mini_chip(
                ("unit", id),
                unit.into(),
                s,
                cx.listener(|this, _, _, cx| {
                    this.secs_unit_min = !this.secs_unit_min;
                    this.secs_buf = None;
                    this.secs_editing = false;
                    this.secs_fresh = false;
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .id(("secs_input", id))
                    .track_focus(&self.secs_focus)
                    .w(px((62.0 * s).max(26.0)))
                    .px(px((5.0 * s).max(2.0)))
                    .py(px((2.0 * s).max(1.0)))
                    .rounded(px((5.0 * s).max(2.0)))
                    .bg(rgb(if editing { 0xffffff } else { 0xeef4ff }))
                    .border(px((1.0 * s).max(0.8)))
                    .border_color(rgb(if editing { ACCENT } else { 0xe3e7ee }))
                    .text_size(px((10.0 * s).max(6.0)))
                    .text_color(rgb(TEXT))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            let cur = this
                                .config
                                .node(id)
                                .map(|n| {
                                    let (v, dec) = if this.secs_unit_min {
                                        (n.wait_secs() / 60.0, 100.0)
                                    } else {
                                        (n.wait_secs(), 10.0)
                                    };
                                    fmt_secs((v * dec).round() / dec)
                                })
                                .unwrap_or_default();
                            this.secs_buf = Some(cur);
                            this.secs_editing = true;
                            this.secs_fresh = true;
                            window.focus(&this.secs_focus);
                            cx.notify();
                        }),
                    )
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _window, cx| {
                        if !this.secs_editing {
                            return;
                        }
                        let key = ev
                            .keystroke
                            .key_char
                            .clone()
                            .unwrap_or_else(|| ev.keystroke.key.clone());
                        match key.as_str() {
                            "backspace" => {
                                if let Some(b) = this.secs_buf.as_mut() {
                                    b.pop();
                                }
                                this.secs_fresh = false;
                                this.commit_secs(id);
                                cx.notify();
                            }
                            "enter" | "escape" => {
                                this.secs_editing = false;
                                this.secs_buf = None;
                                this.secs_fresh = false;
                                cx.notify();
                            }
                            k if k.len() == 1
                                && k.chars().all(|c| c.is_ascii_digit() || c == '.') =>
                            {
                                if this.secs_fresh {
                                    this.secs_buf = Some(k.to_string());
                                    this.secs_fresh = false;
                                } else if let Some(b) = this.secs_buf.as_mut() {
                                    if b.len() < 7 {
                                        b.push_str(k);
                                    }
                                }
                                this.commit_secs(id);
                                cx.notify();
                            }
                            _ => {}
                        }
                    }))
                    .child(text(shown)),
            )
            .into_any_element()
    }

    /// 程序节点卡片内：等待方式 / 失败策略 / 超时
    fn launch_row(&self, node: &Node, s: f32, cx: &mut Context<Self>) -> AnyElement {
        let id = node.id;
        let wait = node.task.wait;
        let policy = node.task.on_failure;
        let timeout_label = node
            .task
            .timeout_secs
            .map(|t| format!("超时 {t}s"))
            .unwrap_or_else(|| "不限时".into());

        div()
            .flex()
            .items_center()
            .gap(px((5.0 * s).max(3.0)))
            .mt(px((2.0 * s).max(1.0)))
            .child(self.mini_chip(
                ("waitmode", id),
                if wait {
                    "等待退出".to_string()
                } else {
                    "后台启动".to_string()
                }
                .into(),
                s,
                cx.listener(move |this, _, _, cx| {
                    if let Some(n) = this.config.node_mut(id) {
                        n.task.wait = !n.task.wait;
                    }
                    let _ = this.config.save();
                    cx.notify();
                }),
            ))
            .child(self.mini_chip(
                ("policy", id),
                policy_label(policy).into(),
                s,
                cx.listener(move |this, _, _, cx| {
                    if let Some(n) = this.config.node_mut(id) {
                        n.task.on_failure = next_policy(n.task.on_failure);
                    }
                    let _ = this.config.save();
                    cx.notify();
                }),
            ))
            .child(self.mini_chip(
                ("timeout", id),
                timeout_label.into(),
                s,
                cx.listener(move |this, _, _, cx| {
                    if let Some(n) = this.config.node_mut(id) {
                        n.task.timeout_secs = match n.task.timeout_secs {
                            None => Some(30),
                            Some(30) => Some(60),
                            Some(60) => Some(120),
                            Some(120) => Some(300),
                            _ => None,
                        };
                    }
                    let _ = this.config.save();
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    /// 卡片里的小按钮（跟随画布缩放）
    fn mini_chip(
        &self,
        key: (&'static str, u64),
        label: SharedString,
        s: f32,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        div()
            .id(key)
            .px(px((6.0 * s).max(3.0)))
            .py(px((2.0 * s).max(1.0)))
            .rounded(px((5.0 * s).max(2.0)))
            .bg(rgb(0xeef4ff))
            .text_size(px((10.0 * s).max(6.0)))
            .text_color(rgb(0x2f4f86))
            .cursor_pointer()
            .hover(|st| st.bg(rgb(0xdfeaff)))
            .on_click(on_click)
            .child(text(label))
            .into_any_element()
    }

    fn chip(
        &self,
        key: &'static str,
        label: SharedString,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        div()
            .id(key)
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(0xeef4ff))
            .text_xs()
            .text_color(rgb(0x2f4f86))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0xdfeaff)))
            .on_click(on_click)
            .child(text(label))
    }

    fn primary_btn(
        &self,
        label: SharedString,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let (bg, fg) = if enabled {
            (ACCENT, 0xffffff)
        } else {
            (0xe5e7eb, 0x9ca3af)
        };
        div()
            .id("run")
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgb(bg))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(fg))
            .cursor_pointer()
            .hover(|s| s.opacity(0.88))
            .on_click(move |ev, window, cx| {
                if enabled {
                    on_click(ev, window, cx);
                }
            })
            .child(text(label))
    }
}

/// 画一条从出口（卡片右侧）到入口（卡片左侧）的连线
fn wire_path(ax: f32, ay: f32, bx: f32, by: f32, width: f32, style: u8) -> Option<Path<Pixels>> {
    let dx = bx - ax;
    let dy = by - ay;

    let mut b = PathBuilder::stroke(px(width));
    b.move_to(point(px(ax), px(ay)));

    match style {
        // 0 贝塞尔·横S：水平出入，像 ComfyUI
        0 => {
            let d = (dx.abs() * 0.5 + dy.abs() * 0.3).clamp(50.0, 220.0);
            b.cubic_bezier_to(
                point(px(bx), px(by)),
                point(px(ax + d), px(ay)),
                point(px(bx - d), px(by)),
            );
        }
        // 1 / 2 正交折线：右出 → 竖走 → 横走 → 从左侧进端口
        1 | 2 => {
            let stub = 22.0;
            let round: f32 = if style == 1 { 12.0 } else { 0.0 };
            let mut pts: Vec<(f32, f32)> = vec![(ax, ay)];
            let x_out = ax + stub;
            if bx >= ax + stub * 2.0 {
                pts.push((x_out, ay));
                pts.push((x_out, by));
                pts.push((bx, by));
            } else {
                let x_in = bx - stub;
                let mid = (ay + by) / 2.0;
                pts.push((x_out, ay));
                pts.push((x_out, mid));
                pts.push((x_in, mid));
                pts.push((x_in, by));
                pts.push((bx, by));
            }

            let k: f32 = 0.5523;
            let mut prev = pts[0];
            let n = pts.len();
            for i in 1..n - 1 {
                let v = pts[i];
                let next = pts[i + 1];
                let (ix, iy) = (v.0 - prev.0, v.1 - prev.1);
                let (ox, oy) = (next.0 - v.0, next.1 - v.1);
                let il = (ix * ix + iy * iy).sqrt();
                let ol = (ox * ox + oy * oy).sqrt();
                if round <= 0.5 || il < 0.01 || ol < 0.01 {
                    b.line_to(point(px(v.0), px(v.1)));
                    prev = v;
                    continue;
                }
                let rr = round.min(il * 0.5).min(ol * 0.5);
                let p1 = (v.0 - ix / il * rr, v.1 - iy / il * rr);
                let p2 = (v.0 + ox / ol * rr, v.1 + oy / ol * rr);
                b.line_to(point(px(p1.0), px(p1.1)));
                b.cubic_bezier_to(
                    point(px(p2.0), px(p2.1)),
                    point(px(p1.0 + ix / il * k * rr), px(p1.1 + iy / il * k * rr)),
                    point(px(p2.0 - ox / ol * k * rr), px(p2.1 - oy / ol * k * rr)),
                );
                prev = v;
            }
            let last = pts[n - 1];
            b.line_to(point(px(last.0), px(last.1)));
        }
        // 4 直线
        _ => {
            b.line_to(point(px(bx), px(by)));
        }
    }

    b.build().ok()
}

/// 圆形填充路径
fn circle_path(cx: f32, cy: f32, r: f32) -> Option<Path<Pixels>> {
    let k = 0.5523 * r;
    let mut b = PathBuilder::fill();
    b.move_to(point(px(cx + r), px(cy)));
    b.cubic_bezier_to(
        point(px(cx), px(cy + r)),
        point(px(cx + r), px(cy + k)),
        point(px(cx + k), px(cy + r)),
    );
    b.cubic_bezier_to(
        point(px(cx - r), px(cy)),
        point(px(cx - k), px(cy + r)),
        point(px(cx - r), px(cy + k)),
    );
    b.cubic_bezier_to(
        point(px(cx), px(cy - r)),
        point(px(cx - r), px(cy - k)),
        point(px(cx - k), px(cy - r)),
    );
    b.cubic_bezier_to(
        point(px(cx + r), px(cy)),
        point(px(cx + k), px(cy - r)),
        point(px(cx + r), px(cy - k)),
    );
    b.close();
    b.build().ok()
}

/// 圆形描边路径
fn ring_path(cx: f32, cy: f32, r: f32) -> Option<Path<Pixels>> {
    let k = 0.5523 * r;
    let mut b = PathBuilder::stroke(px(1.8));
    b.move_to(point(px(cx + r), px(cy)));
    b.cubic_bezier_to(
        point(px(cx), px(cy + r)),
        point(px(cx + r), px(cy + k)),
        point(px(cx + k), px(cy + r)),
    );
    b.cubic_bezier_to(
        point(px(cx - r), px(cy)),
        point(px(cx - k), px(cy + r)),
        point(px(cx - r), px(cy + k)),
    );
    b.cubic_bezier_to(
        point(px(cx), px(cy - r)),
        point(px(cx - r), px(cy - k)),
        point(px(cx - k), px(cy - r)),
    );
    b.cubic_bezier_to(
        point(px(cx + r), px(cy)),
        point(px(cx + k), px(cy - r)),
        point(px(cx + r), px(cy - k)),
    );
    b.close();
    b.build().ok()
}

impl Render for ProqhApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus_init {
            self.focus_init = true;
            window.focus(&self.root_focus);
        }
        self.view.rail = if self.library_open { RAIL_W } else { 0.0 };
        let order = self.config.execution_order().unwrap_or_default();
        let order_of: HashMap<u64, usize> = order
            .iter()
            .enumerate()
            .filter_map(|(step, &idx)| self.config.nodes.get(idx).map(|n| (n.id, step)))
            .collect();

        let mut layer = div().absolute().inset_0();
        for node in &self.config.nodes {
            layer = layer.child(self.node_view(node, order_of.get(&node.id).copied(), cx));
        }

        let empty_hint = self.config.nodes.is_empty();

        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(BG))
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.to_lowercase();
                match key.as_str() {
                    "backspace" | "delete" if !this.secs_editing => {
                        if let Some(id) = this.selected {
                            window.focus(&this.root_focus);
                            this.delete_node(id, cx);
                        }
                    }
                    "escape" => {
                        this.selected = None;
                        this.menu_open = false;
                        this.settings_open = false;
                        this.library_open = false;
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.cursor = ev.position;
                    this.secs_buf = None;
                    this.secs_editing = false;
                    this.secs_fresh = false;
                    this.menu_open = false;
                    this.settings_open = false;
                    window.focus(&this.root_focus);
                    let (x, y) = (f(ev.position.x), f(ev.position.y));

                    // 1) 出口圆点 → 开始拉线
                    if let Some(id) = this.hit_out_port_at(x, y) {
                        this.mode = Mode::Link { from: id };
                        this.selected = Some(id);
                        this.notice = "拖到目标节点上松手即可连接".into();
                        cx.notify();
                        return;
                    }
                    // 2) 节点卡片 → 拖动节点
                    if let Some(id) = this.hit_node_at(x, y) {
                        let (wx, wy) = this.view.to_world(ev.position);
                        let (nx, ny) = this
                            .config
                            .node(id)
                            .map(|n| (n.x, n.y))
                            .unwrap_or((0.0, 0.0));
                        this.mode = Mode::Drag {
                            id,
                            ox: wx - nx,
                            oy: wy - ny,
                        };
                        this.selected = Some(id);
                        cx.notify();
                        return;
                    }
                    // 3) 空白处 → 取消选择并平移画布
                    this.selected = None;
                    this.mode = Mode::Pan {
                        x0: x,
                        y0: y,
                        px: this.view.pan_x,
                        py: this.view.pan_y,
                    };
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                this.cursor = ev.position;
                let (x, y) = (f(ev.position.x), f(ev.position.y));
                match this.mode {
                    Mode::Drag { id, ox, oy } => {
                        let (wx, wy) = this.view.to_world(ev.position);
                        if let Some(n) = this.config.node_mut(id) {
                            n.x = wx - ox;
                            n.y = wy - oy;
                        }
                    }
                    Mode::Pan { x0, y0, px: sx0, py: sy0 } => {
                        this.view.pan_x = sx0 + (x - x0);
                        this.view.pan_y = sy0 + (y - y0);
                    }
                    _ => {}
                }
                // 兜底：按键已松开但没收到 mouse_up（例如在工具栏上松手）
                if ev.pressed_button.is_none() && !matches!(this.mode, Mode::Idle) {
                    if matches!(this.mode, Mode::Drag { .. }) {
                        let _ = this.config.save();
                    }
                    this.mode = Mode::Idle;
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                    this.cursor = ev.position;
                    let (x, y) = (f(ev.position.x), f(ev.position.y));
                    if let Mode::Link { from } = this.mode {
                        if let Some(to) = this.link_target_at(x, y) {
                            if to != from {
                                match this.config.connect(from, to) {
                                    Ok(()) => {
                                        this.notice = "已连接".into();
                                        let _ = this.config.save();
                                    }
                                    Err(e) => this.notice = e,
                                }
                            }
                        } else {
                            this.notice = "松手位置不在节点上，未连接".into();
                        }
                    }
                    if matches!(this.mode, Mode::Drag { .. }) {
                        let _ = this.config.save();
                    }
                    this.mode = Mode::Idle;
                    cx.notify();
                }),
            )
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                // 向上滚 = 放大
                let step = match ev.delta {
                    ScrollDelta::Pixels(p) => f(p.y) / 40.0,
                    ScrollDelta::Lines(l) => l.y,
                };
                if step.abs() < 0.01 {
                    return;
                }
                let factor = (step * 0.05).exp();
                this.view
                    .zoom_by(f(ev.position.x), f(ev.position.y), factor);
                cx.notify();
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let at = window.mouse_position();
                let list: Vec<std::path::PathBuf> = paths.paths().to_vec();
                this.add_dropped(&list, at, cx);
            }))
            .child(self.canvas_layer())
            .child(self.wires_layer())
            .child(layer)
            .child(self.ports_layer())
            .child(if self.library_open {
                self.library(cx).into_any_element()
            } else {
                div().into_any_element()
            })
            .child(self.topbar(cx))
            .child(self.status_bar(cx))
            .child(if self.menu_open {
                self.dir_menu(cx).into_any_element()
            } else {
                div().into_any_element()
            })
            .child(if self.settings_open {
                self.settings_menu(cx).into_any_element()
            } else {
                div().into_any_element()
            })
            .child(if empty_hint {
                div()
                    .absolute()
                    .top(px(TOP_H))
                    .bottom(px(STATUS_H))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .text_lg()
                            .text_color(rgb(0x9aa4b2))
                            .child(text("把 exe 或快捷方式拖到这里")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xaab2be))
                            .child(text("拖入即生成节点 · 右侧圆点拉线决定先后 · 滚轮缩放 · 拖空白平移")),
                    )
                    .into_any_element()
            } else {
                div().into_any_element()
            })
            .child(
                div()
                    .absolute()
                    .top(px(TOP_H + 8.0))
                    .right(px(18.0))
                    .text_size(px(11.0))
                    .text_color(rgb(0x9aa4b2))
                    .child(text(self.notice.clone())),
            )
    }
}


