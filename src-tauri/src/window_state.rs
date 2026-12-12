// 窗口位置和尺寸记忆：userData/window-state.json 的 bounds / maximized（和 Electron 版同一个文件、同样字段）。
// Electron 存的是 DIP；Tauri 的窗口坐标是物理像素，读写时按窗口的 scale factor 换算。
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::{PhysicalPosition, PhysicalSize, WebviewWindow};

use crate::settings::{read_json_file, write_json_atomic};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

struct Tracker {
    file: PathBuf,
    last_normal: Mutex<Option<Bounds>>,
    last_write: Mutex<Option<Instant>>,
    maximized: AtomicBool,
}

static TRACKER: Mutex<Option<Tracker>> = Mutex::new(None);

fn parse_bounds(value: Option<&Value>) -> Option<Bounds> {
    let record = value?.as_object()?;
    let read = |key: &str| record.get(key).and_then(Value::as_i64);
    let x = read("x")?;
    let y = read("y")?;
    let width = read("width")?;
    let height = read("height")?;
    if !(-100_000..=100_000).contains(&x) || !(-100_000..=100_000).contains(&y) {
        return None;
    }
    if !(1..=100_000).contains(&width) || !(1..=100_000).contains(&height) {
        return None;
    }
    Some(Bounds {
        x: x as i32,
        y: y as i32,
        width: width as u32,
        height: height as u32,
    })
}

fn intersects(a: Bounds, b: Bounds) -> bool {
    a.x < b.x.saturating_add(b.width as i32).saturating_sub(40)
        && a.x.saturating_add(a.width as i32) > b.x.saturating_add(40)
        && a.y < b.y.saturating_add(b.height as i32).saturating_sub(40)
        && a.y.saturating_add(a.height as i32) > b.y
}

fn overlap_area(a: Bounds, b: Bounds) -> u64 {
    let x = (a.x + a.width as i32).min(b.x + b.width as i32) - a.x.max(b.x);
    let y = (a.y + a.height as i32).min(b.y + b.height as i32) - a.y.max(b.y);
    if x <= 0 || y <= 0 {
        0
    } else {
        x as u64 * y as u64
    }
}

/// 保存的 bounds 是 DIP。混合 DPI 时不能拿当前窗口的 scale factor 一把乘完：
/// 先把每个显示器的工作区按它自己的 scale 换成 DIP，再看窗口落在哪个显示器上。
fn scale_for_saved(bounds: Bounds, monitors: &[(Bounds, f64)]) -> Option<f64> {
    monitors
        .iter()
        .filter_map(|(area, scale)| {
            let overlap = overlap_area(bounds, *area);
            (overlap > 0).then_some((overlap, *scale))
        })
        .max_by_key(|(overlap, _)| *overlap)
        .map(|(_, scale)| scale)
}

fn scaled(value: i32, scale: f64) -> i32 {
    (value as f64 * scale).round() as i32
}

fn scaled_size(value: u32, scale: f64) -> u32 {
    ((value as f64 * scale).round() as u32).max(1)
}

/// Electron 存 DIP，Tauri 的窗口坐标是物理像素。
fn to_physical(bounds: Bounds, scale: f64) -> Bounds {
    Bounds {
        x: scaled(bounds.x, scale),
        y: scaled(bounds.y, scale),
        width: scaled_size(bounds.width, scale),
        height: scaled_size(bounds.height, scale),
    }
}

fn to_dip(bounds: Bounds, scale: f64) -> Bounds {
    if scale <= 0.0 {
        return bounds;
    }
    Bounds {
        x: (bounds.x as f64 / scale).round() as i32,
        y: (bounds.y as f64 / scale).round() as i32,
        width: ((bounds.width as f64 / scale).round() as u32).max(1),
        height: ((bounds.height as f64 / scale).round() as u32).max(1),
    }
}

/// 读上次的 bounds / maximized；位置不在任何显示器工作区里时丢弃位置（和 Electron 版一致）。
pub fn load(window: &WebviewWindow, user_data: &Path) -> (Option<Bounds>, bool) {
    let file = user_data.join("window-state.json");
    let value = read_json_file(&file).unwrap_or_else(|| json!({}));
    let monitors = window.available_monitors().unwrap_or_default();
    let dip_monitors: Vec<(Bounds, f64)> = monitors
        .iter()
        .map(|monitor| {
            let area = monitor.work_area();
            (
                to_dip(
                    Bounds {
                        x: area.position.x,
                        y: area.position.y,
                        width: area.size.width,
                        height: area.size.height,
                    },
                    monitor.scale_factor(),
                ),
                monitor.scale_factor(),
            )
        })
        .collect();
    let saved = parse_bounds(value.get("bounds"));
    let scale = saved
        .and_then(|bounds| scale_for_saved(bounds, &dip_monitors))
        .unwrap_or_else(|| window.scale_factor().unwrap_or(1.0));
    let bounds = saved.map(|bounds| to_physical(bounds, scale));
    let maximized = value
        .get("maximized")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let visible = bounds.map(|bounds| {
        monitors.is_empty()
            || monitors.iter().any(|monitor| {
                // 任务栏等被占的区域不算；窗口至少要有一块落在某个工作区里。
                let area = monitor.work_area();
                intersects(
                    bounds,
                    Bounds {
                        x: area.position.x,
                        y: area.position.y,
                        width: area.size.width,
                        height: area.size.height,
                    },
                )
            })
    });
    let bounds = match visible {
        Some(true) => bounds,
        _ => None,
    };
    let tracker = Tracker {
        file,
        last_normal: Mutex::new(bounds.map(|bounds| to_dip(bounds, scale))),
        last_write: Mutex::new(None),
        maximized: AtomicBool::new(maximized),
    };
    *TRACKER.lock() = Some(tracker);
    (bounds, maximized)
}

pub fn apply(window: &WebviewWindow, bounds: Option<Bounds>, maximized: bool) {
    if let Some(bounds) = bounds {
        let _ = window.set_position(PhysicalPosition::new(bounds.x, bounds.y));
        let _ = window.set_size(PhysicalSize::new(bounds.width, bounds.height));
    }
    // maximize() 会立刻显示窗口（tao 走 ShowWindow(SW_MAXIMIZE)），首帧前不能调；
    // 记下来，等 windowReady 真正要显示时再恢复。
    PENDING_MAXIMIZE.store(maximized, Ordering::SeqCst);
}

/// windowReady 显示窗口后恢复上次的最大化状态。
pub fn apply_pending(window: &WebviewWindow) {
    if PENDING_MAXIMIZE.swap(false, Ordering::SeqCst) {
        let _ = window.maximize();
    }
}

/// window-state.json 是窗口位置和外壳状态（侧栏宽度 / 标签 / 颜色）共用的文件：
/// 两个模块读改写前都要拿这把锁，避免后写的把先写的字段还原。
pub(crate) fn file_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

static PENDING_MAXIMIZE: AtomicBool = AtomicBool::new(false);

fn current_bounds(window: &WebviewWindow) -> Option<Bounds> {
    let position = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;
    Some(Bounds {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
    })
}

/// 移动 / 缩放 / 最大化后调用；400ms 内最多写一次盘，最大化时记还原后的尺寸。
pub fn track(window: &WebviewWindow, force: bool) {
    // 最小化时窗口的位置是屏幕外的填充值，不能拿它覆盖记住的尺寸。
    if window.is_minimized().unwrap_or(false) {
        return;
    }
    let maximized = window.is_maximized().unwrap_or(false);
    let now = Instant::now();
    let (file, bounds) = {
        let guard = TRACKER.lock();
        let Some(tracker) = guard.as_ref() else {
            return;
        };
        tracker.maximized.store(maximized, Ordering::SeqCst);
        if !maximized {
            if let Some(bounds) = current_bounds(window) {
                let scale = window.scale_factor().unwrap_or(1.0);
                *tracker.last_normal.lock() = Some(to_dip(bounds, scale));
            }
        }
        {
            let mut last = tracker.last_write.lock();
            if !force
                && last
                    .map(|at| now.duration_since(at) < Duration::from_millis(400))
                    .unwrap_or(false)
            {
                return;
            }
            *last = Some(now);
        }
        let result = (tracker.file.clone(), *tracker.last_normal.lock());
        result
    };
    let _guard = file_lock().lock();
    let mut value = read_json_file(&file).unwrap_or_else(|| json!({}));
    let Some(record) = value.as_object_mut() else {
        return;
    };
    record.insert(
        "bounds".into(),
        bounds
            .map(|bounds| {
                json!({
                    "x": bounds.x,
                    "y": bounds.y,
                    "width": bounds.width,
                    "height": bounds.height,
                })
            })
            .unwrap_or(Value::Null),
    );
    record.insert("maximized".into(), json!(maximized));
    if let Err(error) = write_json_atomic(&file, &value) {
        log::warn!("保存 window-state.json 失败: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_scale_of_the_saved_monitor() {
        let monitors = [
            (
                Bounds {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                1.0,
            ),
            (
                Bounds {
                    x: 1920,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                2.0,
            ),
        ];
        let saved = Bounds {
            x: 2000,
            y: 100,
            width: 800,
            height: 600,
        };
        assert_eq!(scale_for_saved(saved, &monitors), Some(2.0));
        assert_eq!(
            to_physical(saved, 2.0),
            Bounds {
                x: 4000,
                y: 200,
                width: 1600,
                height: 1200,
            }
        );
    }
}
