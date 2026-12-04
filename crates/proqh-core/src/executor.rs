use crate::config::{FailurePolicy, Node, NodeKind, Task};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 任务执行状态
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    Running,
    Success,
    Failed(String),
    Timeout,
    Skipped,
    Canceled,
}

impl TaskStatus {
    pub fn is_error(&self) -> bool {
        matches!(self, Self::Failed(_) | Self::Timeout)
    }

    pub fn label(&self) -> String {
        match self {
            Self::Pending => "待执行".into(),
            Self::Running => "运行中…".into(),
            Self::Success => "成功".into(),
            Self::Failed(m) => format!("失败：{m}"),
            Self::Timeout => "超时终止".into(),
            Self::Skipped => "已跳过".into(),
            Self::Canceled => "已取消".into(),
        }
    }
}

/// 执行过程事件（index 对应传入的 tasks 顺序）
#[derive(Debug, Clone)]
pub enum Event {
    RunStarted,
    TaskStarted(usize),
    TaskFinished(usize, TaskStatus),
    RunFinished,
}

/// 串行执行器
pub struct Runner {
    cancel: Arc<AtomicBool>,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new()
    }
}

impl Runner {
    pub fn new() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 请求取消（当前任务会被终止，链停止）
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// 按给定顺序依次执行节点，同步阻塞；建议在后台线程调用。
    pub fn run_all(&self, nodes: &[Node], mut on_event: impl FnMut(Event)) {
        self.cancel.store(false, Ordering::SeqCst);
        on_event(Event::RunStarted);
        'chain: for (i, node) in nodes.iter().enumerate() {
            if self.cancel.load(Ordering::SeqCst) {
                break;
            }
            on_event(Event::TaskStarted(i));

            let mut attempt = 0u32;
            let status = loop {
                let status = self.run_node(node);
                let retry_n = match node.task.on_failure {
                    FailurePolicy::Retry(n) => n,
                    _ => 0,
                };
                if status.is_error() && attempt < retry_n && !self.cancel.load(Ordering::SeqCst) {
                    attempt += 1;
                    continue;
                }
                break status;
            };

            on_event(Event::TaskFinished(i, status.clone()));
            if status.is_error() && node.task.on_failure == FailurePolicy::Abort {
                for j in (i + 1)..nodes.len() {
                    on_event(Event::TaskFinished(j, TaskStatus::Skipped));
                }
                break 'chain;
            }
        }
        on_event(Event::RunFinished);
    }

    fn run_node(&self, node: &Node) -> TaskStatus {
        match node.kind {
            NodeKind::Launch => self.run_one(&node.task),
            NodeKind::Wait => self.run_wait(node.wait_secs()),
        }
    }

    /// 事件节点：等待若干秒（可被取消打断）
    fn run_wait(&self, secs: f32) -> TaskStatus {
        let deadline = Instant::now() + Duration::from_secs_f32(secs);
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return TaskStatus::Canceled;
            }
            let now = Instant::now();
            if now >= deadline {
                return TaskStatus::Success;
            }
            let left = deadline - now;
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
    }

    fn run_one(&self, task: &Task) -> TaskStatus {
        let mut cmd = Command::new(&task.program);
        cmd.args(&task.args);
        if let Some(dir) = &task.working_dir {
            cmd.current_dir(dir);
        }
        if task.wait {
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        }
        // Windows：默认不给子进程分配控制台，避免执行时闪黑框
        #[cfg(windows)]
        if !task.show_console {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return TaskStatus::Failed(format!("无法启动：{e}")),
        };

        if !task.wait {
            // 后台模式：启动即视为成功
            return TaskStatus::Success;
        }

        let timeout = task.timeout_secs.map(Duration::from_secs);
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return if status.success() {
                        TaskStatus::Success
                    } else {
                        TaskStatus::Failed(format!(
                            "退出码 {}",
                            status
                                .code()
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "?".into())
                        ))
                    };
                }
                Ok(None) => {
                    if self.cancel.load(Ordering::SeqCst) {
                        let _ = child.kill();
                        let _ = child.wait();
                        return TaskStatus::Canceled;
                    }
                    if let Some(t) = timeout {
                        if start.elapsed() > t {
                            let _ = child.kill();
                            let _ = child.wait();
                            return TaskStatus::Timeout;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(120));
                }
                Err(e) => return TaskStatus::Failed(format!("等待退出失败：{e}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{FailurePolicy, NodeKind};

    fn wait_node(secs: f32) -> Node {
        Node {
            id: 1,
            kind: NodeKind::Wait,
            task: Task {
                name: format!("等待 {secs} 秒"),
                program: String::new(),
                args: vec![],
                working_dir: None,
                wait: false,
                on_failure: FailurePolicy::Abort,
                timeout_secs: None,
                show_console: false,
            },
            secs: Some(secs),
            x: 0.0,
            y: 0.0,
        }
    }

    #[test]
    fn wait_nodes_run_in_order() {
        let runner = Runner::new();
        let nodes = [wait_node(0.12), wait_node(0.12)];
        let mut log: Vec<String> = Vec::new();
        let start = Instant::now();
        runner.run_all(&nodes, |ev| match ev {
            Event::RunStarted => log.push("start".into()),
            Event::TaskStarted(i) => log.push(format!("s{i}")),
            Event::TaskFinished(i, st) => log.push(format!("f{i}:{}", st.label())),
            Event::RunFinished => log.push("end".into()),
        });
        assert_eq!(log, vec!["start", "s0", "f0:成功", "s1", "f1:成功", "end"]);
        assert!(start.elapsed() >= Duration::from_millis(200));
    }

    #[test]
    fn wait_can_be_canceled() {
        let runner = Arc::new(Runner::new());
        let r2 = runner.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            r2.cancel();
        });
        let nodes = [wait_node(5.0)];
        let mut canceled = false;
        let start = Instant::now();
        runner.run_all(&nodes, |ev| {
            if let Event::TaskFinished(_, st) = ev {
                canceled = st == TaskStatus::Canceled;
            }
        });
        assert!(canceled);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
