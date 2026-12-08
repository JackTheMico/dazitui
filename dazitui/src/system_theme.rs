//! 跟随桌面深色模式（niri 下由 Noctalia 等主题服务广播）。
//!
//! niri 本身不暴露「主题模式」接口；本机主题服务切换明暗时会写入
//! `org.gnome.desktop.interface color-scheme`（`prefer-dark` / `prefer-light`），
//! 这也是 GTK / XDG Desktop Portal 判断深色模式的标准信号。
//!
//! 组件只在后台线程里低频轮询该 GSettings 键（不启动长驻子进程，退出即无残留），
//! 值变化时通过通道回传给主循环，由界面按当前模式切换暗色/亮色主题。

use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

/// 轮询间隔：夜间切换/手动切换无需秒级响应，3 秒足够且开销可忽略。
const POLL_INTERVAL: Duration = Duration::from_secs(3);

/// 系统明暗模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorScheme {
    Dark,
    Light,
}

/// 系统主题监视器：启动时同步读取一次当前值，之后在后台线程轮询变化。
pub struct SystemThemeWatcher {
    receiver: Receiver<ColorScheme>,
    initial: Option<ColorScheme>,
}

impl SystemThemeWatcher {
    /// 创建监视器。`gsettings` 不可用或读取失败时 `initial()` 返回 `None`，
    /// 监视线程也会静默结束（不影响程序其余功能）。
    pub fn new() -> Self {
        let initial = query();
        let (sender, receiver) = mpsc::channel();
        let seed = initial;
        thread::Builder::new()
            .name("dazitui-theme-watch".into())
            .spawn(move || watch(seed, sender))
            .ok();
        Self { initial, receiver }
    }

    /// 启动时读取到的系统模式。
    pub fn initial(&self) -> Option<ColorScheme> {
        self.initial
    }

    /// 非阻塞获取最近一次变化；无新变化时返回 `None`。
    pub fn try_recv(&self) -> Option<ColorScheme> {
        self.receiver.try_recv().ok()
    }
}

/// 后台轮询：仅当模式发生变化时投递，避免每 3 秒刷一次重绘。
fn watch(mut last: Option<ColorScheme>, sender: Sender<ColorScheme>) {
    loop {
        thread::sleep(POLL_INTERVAL);
        if let Some(scheme) = query()
            && Some(scheme) != last
        {
            last = Some(scheme);
            if sender.send(scheme).is_err() {
                break;
            }
        }
    }
}

/// 读取当前 GSettings `color-scheme`。
fn query() -> Option<ColorScheme> {
    let output = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_scheme(&String::from_utf8_lossy(&output.stdout))
}

/// 解析 `'prefer-dark'` / `'prefer-light'`；`default`（无偏好）返回 `None`。
fn parse_scheme(raw: &str) -> Option<ColorScheme> {
    match raw.trim().trim_matches('\'') {
        "prefer-dark" => Some(ColorScheme::Dark),
        "prefer-light" => Some(ColorScheme::Light),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scheme_values() {
        assert_eq!(parse_scheme("'prefer-dark'\n"), Some(ColorScheme::Dark));
        assert_eq!(parse_scheme("prefer-light"), Some(ColorScheme::Light));
        assert_eq!(parse_scheme("'default'"), None);
        assert_eq!(parse_scheme(""), None);
    }
}
