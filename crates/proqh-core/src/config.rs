use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn default_true() -> bool {
    true
}

/// 单个失败处理策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FailurePolicy {
    /// 失败后中断整条链
    #[default]
    Abort,
    /// 跳过，继续下一个
    Skip,
    /// 重试指定次数（失败后仍中断）
    Retry(u32),
}

/// 一个待执行的程序任务
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub name: String,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub working_dir: Option<String>,
    /// true = 等待程序退出再继续；false = 启动后立刻继续
    #[serde(default = "default_true")]
    pub wait: bool,
    #[serde(default)]
    pub on_failure: FailurePolicy,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// 是否给该程序显示控制台窗口
    #[serde(default)]
    pub show_console: bool,
}

/// 节点类型：启动程序 / 事件（等待等）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// 启动一个程序（默认，兼容旧配置）
    #[default]
    Launch,
    /// 等待若干秒后继续
    Wait,
}

/// 画布上的一个节点：任务 + 位置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Node {
    pub id: u64,
    #[serde(default)]
    pub kind: NodeKind,
    #[serde(flatten)]
    pub task: Task,
    /// Wait 节点的等待秒数
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secs: Option<f32>,
    pub x: f32,
    pub y: f32,
}

impl Node {
    /// 卡片标题
    pub fn title(&self) -> String {
        match self.kind {
            NodeKind::Launch => self.task.name.clone(),
            NodeKind::Wait => format!("等待 {} 秒", fmt_secs(self.secs.unwrap_or(3.0))),
        }
    }

    /// Wait 节点的秒数（至少 0.1 秒）
    pub fn wait_secs(&self) -> f32 {
        self.secs.unwrap_or(3.0).max(0.1)
    }
}

/// 3.0 → "3"，2.5 → "2.5"
pub fn fmt_secs(v: f32) -> String {
    if (v - v.round()).abs() < 0.01 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

/// 一条连线：from 的出口接到 to 的入口
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    pub from: u64,
    pub to: u64,
}

/// 全局配置
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default)]
    pub run_on_boot: bool,
    /// 连线样式索引（见 proqh-ui 的 WireStyle）
    #[serde(default)]
    pub wire_style: u8,
}

impl Config {
    pub fn config_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Proqh")
            .join("config.json")
    }

    pub fn load() -> anyhow::Result<Self> {
        let path = Self::config_path();
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)?;
        let value: serde_json::Value = serde_json::from_str(&text)?;

        // 兼容旧版：只有 tasks 数组的配置自动迁移成竖排节点
        if value.get("nodes").is_none() {
            if let Some(tasks) = value.get("tasks") {
                let mut cfg = Self::default();
                if let Ok(list) = serde_json::from_value::<Vec<Task>>(tasks.clone()) {
                    for (i, task) in list.into_iter().enumerate() {
                        cfg.nodes.push(Node {
                            id: i as u64 + 1,
                            kind: NodeKind::Launch,
                            task,
                            secs: None,
                            x: 120.0,
                            y: 110.0 + i as f32 * 110.0,
                        });
                    }
                }
                cfg.autostart = value
                    .get("autostart")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                cfg.run_on_boot = value
                    .get("run_on_boot")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let _ = cfg.save();
                return Ok(cfg);
            }
        }
        Ok(serde_json::from_value(value)?)
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::config_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn next_id(&self) -> u64 {
        self.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1
    }

    pub fn node(&self, id: u64) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: u64) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn remove_node(&mut self, id: u64) {
        self.nodes.retain(|n| n.id != id);
        self.edges.retain(|e| e.from != id && e.to != id);
    }

    /// 连接 from → to，自动顶替两端已有的连线，拒绝成环
    pub fn connect(&mut self, from: u64, to: u64) -> Result<(), String> {
        if from == to {
            return Err("不能连到自己".into());
        }
        if self.node(from).is_none() || self.node(to).is_none() {
            return Err("节点不存在".into());
        }
        // 若连接会造成环，则拒绝
        let mut cursor = Some(to);
        while let Some(cur) = cursor {
            if cur == from {
                return Err("这样会连成环".into());
            }
            cursor = self.edges.iter().find(|e| e.from == cur).map(|e| e.to);
        }
        self.edges.retain(|e| e.from != from && e.to != to);
        self.edges.push(Edge { from, to });
        Ok(())
    }

    /// 该节点的前驱 / 后继
    pub fn pred_of(&self, id: u64) -> Option<u64> {
        self.edges.iter().find(|e| e.to == id).map(|e| e.from)
    }

    pub fn succ_of(&self, id: u64) -> Option<u64> {
        self.edges.iter().find(|e| e.from == id).map(|e| e.to)
    }

    /// 计算执行顺序，返回 nodes 的下标序列。
    /// 未连接的节点各自成为一条链，按拖入先后依次执行。
    pub fn execution_order(&self) -> Result<Vec<usize>, String> {
        let n = self.nodes.len();
        if n == 0 {
            return Ok(Vec::new());
        }
        let index_of = |id: u64| self.nodes.iter().position(|x| x.id == id);

        let mut succ: Vec<Option<usize>> = vec![None; n];
        let mut pred: Vec<Option<usize>> = vec![None; n];
        for e in &self.edges {
            let (Some(a), Some(b)) = (index_of(e.from), index_of(e.to)) else {
                continue;
            };
            if a == b {
                continue;
            }
            if succ[a].is_some() {
                return Err(format!(
                    "「{}」接出了多条线，只能一条",
                    self.nodes[a].title()
                ));
            }
            if pred[b].is_some() {
                return Err(format!(
                    "「{}」接了多条线进来，只能一条",
                    self.nodes[b].title()
                ));
            }
            succ[a] = Some(b);
            pred[b] = Some(a);
        }

        let mut order = Vec::with_capacity(n);
        let mut visited = vec![false; n];
        for head in (0..n).filter(|&i| pred[i].is_none()) {
            let mut cur = Some(head);
            while let Some(c) = cur {
                if visited[c] {
                    break;
                }
                visited[c] = true;
                order.push(c);
                cur = succ[c];
            }
        }
        if order.len() != n {
            return Err("连线里存在环路".into());
        }
        Ok(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(name: &str) -> Task {
        Task {
            name: name.into(),
            program: "notepad.exe".into(),
            args: vec![],
            working_dir: None,
            wait: true,
            on_failure: FailurePolicy::Abort,
            timeout_secs: None,
            show_console: false,
        }
    }

    fn cfg(n: usize) -> Config {
        let mut c = Config::default();
        for i in 0..n {
            c.nodes.push(Node {
                id: i as u64 + 1,
                kind: NodeKind::Launch,
                task: task(&format!("t{i}")),
                secs: None,
                x: 0.0,
                y: 0.0,
            });
        }
        c
    }

    #[test]
    fn unconnected_runs_in_drop_order() {
        let c = cfg(3);
        assert_eq!(c.execution_order().unwrap(), vec![0, 1, 2]);
    }

    #[test]
    fn chain_follows_edges() {
        let mut c = cfg(3);
        c.connect(3, 1).unwrap();
        c.connect(1, 2).unwrap();
        assert_eq!(c.execution_order().unwrap(), vec![2, 0, 1]);
    }

    #[test]
    fn rejects_cycle() {
        let mut c = cfg(2);
        c.connect(1, 2).unwrap();
        assert!(c.connect(2, 1).is_err());
    }

    #[test]
    fn connect_replaces_existing_edges() {
        let mut c = cfg(3);
        c.connect(1, 2).unwrap();
        c.connect(1, 3).unwrap();
        assert_eq!(c.pred_of(2), None);
        assert_eq!(c.succ_of(1), Some(3));
    }
}
