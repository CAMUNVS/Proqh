//! 把拖进来的文件/快捷方式翻译成一个任务。

use crate::config::Task;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 解析拖入的路径，生成可直接执行的任务
pub fn task_from_path(path: &Path) -> Task {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());

    match ext.as_str() {
        // 快捷方式：解析出真实目标、参数和起始位置
        "lnk" => match resolve_lnk(path) {
            Some((target, args, workdir)) => {
                let mut task = wrap_by_ext(&target, args, workdir, &stem);
                task.name = stem;
                task
            }
            None => Task {
                name: stem,
                program: path.display().to_string(),
                ..default_task()
            },
        },
        "exe" => Task {
            name: stem,
            program: path.display().to_string(),
            ..default_task()
        },
        "bat" | "cmd" => Task {
            name: stem,
            program: "cmd.exe".into(),
            args: vec!["/C".into(), path.display().to_string()],
            working_dir: parent_dir(path),
            wait: true,
            on_failure: crate::FailurePolicy::Abort,
            ..default_task()
        },
        "ps1" => Task {
            name: stem,
            program: "powershell.exe".into(),
            args: vec![
                "-NoProfile".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                path.display().to_string(),
            ],
            working_dir: parent_dir(path),
            wait: true,
            on_failure: crate::FailurePolicy::Abort,
            ..default_task()
        },
        // 目录或其它文件：用资源管理器打开
        _ => Task {
            name: stem,
            program: "explorer.exe".into(),
            args: vec![path.display().to_string()],
            ..default_task()
        },
    }
}

fn default_task() -> Task {
    Task {
        name: String::new(),
        program: String::new(),
        args: Vec::new(),
        working_dir: None,
        wait: false,
        on_failure: crate::FailurePolicy::Skip,
        timeout_secs: None,
        show_console: false,
    }
}

fn parent_dir(path: &Path) -> Option<String> {
    path.parent().map(|p| p.display().to_string())
}

/// 解析 lnk 指向的目标，得到 (目标, 参数, 工作目录)
#[cfg(windows)]
fn resolve_lnk(path: &Path) -> Option<(PathBuf, Vec<String>, Option<String>)> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let quoted = path.display().to_string().replace('\'', "''");
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{quoted}');\
         $s.TargetPath; $s.Arguments; $s.WorkingDirectory"
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let target = lines.next()?.trim().to_string();
    if target.is_empty() {
        return None;
    }
    let args = lines
        .next()
        .unwrap_or("")
        .split_whitespace()
        .map(|s| s.to_string())
        .collect();
    let workdir = lines
        .next()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Some((PathBuf::from(target), args, workdir))
}

#[cfg(not(windows))]
fn resolve_lnk(_path: &Path) -> Option<(PathBuf, Vec<String>, Option<String>)> {
    None
}

/// 根据真实目标的扩展名套上合适的宿主程序
fn wrap_by_ext(
    target: &PathBuf,
    mut args: Vec<String>,
    workdir: Option<String>,
    name: &str,
) -> Task {
    let ext = target
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "bat" | "cmd" => Task {
            name: name.into(),
            program: "cmd.exe".into(),
            args: {
                let mut v = vec!["/C".into(), target.display().to_string()];
                v.append(&mut args);
                v
            },
            working_dir: workdir,
            ..default_task()
        },
        "ps1" => Task {
            name: name.into(),
            program: "powershell.exe".into(),
            args: {
                let mut v = vec![
                    "-NoProfile".into(),
                    "-ExecutionPolicy".into(),
                    "Bypass".into(),
                    "-File".into(),
                    target.display().to_string(),
                ];
                v.append(&mut args);
                v
            },
            working_dir: workdir,
            ..default_task()
        },
        _ => Task {
            name: name.into(),
            program: target.display().to_string(),
            args,
            working_dir: workdir,
            ..default_task()
        },
    }
}
