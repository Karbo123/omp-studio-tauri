// 每个会话的自动压缩阈值：userData/compaction-overlays/<taskId>.yml 是给该任务 omp 进程的 `--config` 覆盖层。
// 全局设置（~/.omp/config.yml、项目 .omp/config.yml）不改；omp 启动时读这个覆盖层，运行中改文件会被 omp 的
// settings-file-watcher 重读（500ms 轮询 + 200ms 防抖），当前会话的自动压缩判定即时按新设置生效，不需要重启 omp。
// （omp 19.6.1 的输入框卡片 mark 有个缓存：只追踪 auto-compact 开关，阈值变化要等下一次会话事件才重算；
// Studio 自己的刻度/文字按覆盖值或全局设置算，不等 omp 的 mark，见 docs/architecture/compaction-threshold.md。）
//
// 约定：None = 跟随全局（空覆盖层）；0 = 本会话不压缩；5..=100（5 的倍数）= 本会话阈值百分比。
// 自定义百分比时关掉 omp 的独立 idle compaction（否则闲置时可能早于阈值压缩），并清掉全局固定 token 阈值和
// 按模型阈值，让滑块选的百分比成为该会话唯一的自动压缩触发点。100 交给 omp 的 thresholdPercent 配置
// （omp 接受 100；内部计算比例时会夹到 99%，与全局设置里的同一上限一致）。
use std::path::{Path, PathBuf};

use serde_json::Value;

pub const MIN_PERCENT: i64 = 5;
pub const MAX_PERCENT: i64 = 100;
pub const STEP_PERCENT: i64 = 5;

pub fn validate(threshold: i64) -> Result<(), String> {
    if threshold == 0
        || (threshold >= MIN_PERCENT && threshold <= MAX_PERCENT && threshold % STEP_PERCENT == 0)
    {
        Ok(())
    } else {
        Err(format!(
            "autoCompactThreshold 必须是 0（不压缩）或 {MIN_PERCENT}–{MAX_PERCENT} 的 {STEP_PERCENT} 的倍数"
        ))
    }
}

/// IPC 参数：null = 跟随全局，0 = 不压缩，5–100 的 5 的倍数 = 本会话阈值。
pub fn parse_threshold(value: &Value) -> Result<Option<i64>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Number(number) => {
            let value = number
                .as_i64()
                .ok_or_else(|| "autoCompactThreshold 必须是整数或 null".to_string())?;
            validate(value)?;
            Ok(Some(value))
        }
        _ => Err("autoCompactThreshold 必须是整数或 null".into()),
    }
}

pub fn overlay_path(user_data: &Path, task_id: &str) -> PathBuf {
    user_data
        .join("compaction-overlays")
        .join(format!("{task_id}.yml"))
}

pub fn overlay_yaml(threshold: Option<i64>) -> Result<String, String> {
    match threshold {
        None => Ok("{}\n".into()),
        Some(value) => {
            validate(value)?;
            if value == 0 {
                // 不只关 threshold 自动压缩：omp 的 idle compaction 是独立开关，也关掉。
                Ok("compaction:\n  enabled: false\n  idleEnabled: false\n".into())
            } else {
                Ok(format!(
                    "compaction:\n  enabled: true\n  thresholdPercent: {value}\n  thresholdTokens: -1\n  modelThresholdsEnabled: false\n  idleEnabled: false\n"
                ))
            }
        }
    }
}

/// 写覆盖层（原子写；omp 的轮询只看 mtime/size/ino，替换文件会触发重读）。
pub fn write_overlay(
    user_data: &Path,
    task_id: &str,
    threshold: Option<i64>,
) -> Result<(), String> {
    let text = overlay_yaml(threshold)?;
    crate::settings::write_text_atomic(&overlay_path(user_data, task_id), &text)
        .map_err(|error| format!("写入自动压缩覆盖层失败: {error}"))
}

pub fn remove_overlay(user_data: &Path, task_id: &str) {
    let _ = std::fs::remove_file(overlay_path(user_data, task_id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn threshold_validation_matches_the_5_step_range() {
        for value in [0, 5, 10, 50, 95, 100] {
            assert!(validate(value).is_ok(), "{value}");
        }
        for value in [-5, 1, 4, 6, 49, 99, 101, 105] {
            assert!(validate(value).is_err(), "{value}");
        }
    }

    #[test]
    fn parse_threshold_accepts_null_zero_and_steps() {
        assert_eq!(parse_threshold(&Value::Null).unwrap(), None);
        assert_eq!(parse_threshold(&json!(0)).unwrap(), Some(0));
        assert_eq!(parse_threshold(&json!(5)).unwrap(), Some(5));
        assert_eq!(parse_threshold(&json!(100)).unwrap(), Some(100));
        assert!(parse_threshold(&json!(6)).is_err());
        assert!(parse_threshold(&json!(50.5)).is_err());
        assert!(parse_threshold(&json!("50")).is_err());
    }

    #[test]
    fn overlay_yaml_follows_global_or_overrides_for_the_session() {
        assert_eq!(overlay_yaml(None).unwrap(), "{}\n");
        let off = overlay_yaml(Some(0)).unwrap();
        assert!(off.contains("enabled: false"), "{off}");
        assert!(off.contains("idleEnabled: false"), "{off}");
        let custom = overlay_yaml(Some(90)).unwrap();
        assert!(custom.contains("enabled: true"), "{custom}");
        assert!(custom.contains("thresholdPercent: 90"), "{custom}");
        assert!(custom.contains("thresholdTokens: -1"), "{custom}");
        assert!(custom.contains("modelThresholdsEnabled: false"), "{custom}");
        assert!(custom.contains("idleEnabled: false"), "{custom}");
        assert!(overlay_yaml(Some(7)).is_err());
    }

    #[test]
    fn write_overlay_creates_compaction_overlays_directory() {
        let dir = std::env::temp_dir().join(format!(
            "omp-studio-compaction-overlay-{}",
            uuid::Uuid::new_v4()
        ));
        write_overlay(&dir, "task-1", Some(80)).unwrap();
        let file = overlay_path(&dir, "task-1");
        assert!(file.ends_with(Path::new("compaction-overlays").join("task-1.yml")));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("thresholdPercent: 80"), "{text}");
        write_overlay(&dir, "task-1", None).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}\n");
        remove_overlay(&dir, "task-1");
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
