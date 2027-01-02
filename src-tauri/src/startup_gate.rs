//! 启动准备门：账号扩展部署（client_accounts::deploy）和登录 shell PATH 补全（login_path::fix）完成前，
//! 所有会起子进程的地方先等它。参考版 src/main/platform/spawn-gate.ts。
//!
//! 准备失败（包括线程 panic）也放行：只记日志，不让一个失败的准备步骤把整个应用卡死。
//! 默认是放行的（单元测试和独立模块不经过 setup）。
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};

/// 一个可等待的开关。测试用独立的实例，不碰全局门。
struct SpawnGate {
    ready: Mutex<bool>,
    wake: Condvar,
}

impl SpawnGate {
    fn ready() -> Self {
        Self {
            ready: Mutex::new(true),
            wake: Condvar::new(),
        }
    }

    #[cfg(test)]
    fn held() -> Self {
        Self {
            ready: Mutex::new(false),
            wake: Condvar::new(),
        }
    }

    fn wait(&self) {
        let mut ready = self
            .ready
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while !*ready {
            ready = self
                .wake
                .wait(ready)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn hold(&self) {
        let mut ready = self
            .ready
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *ready = false;
    }

    fn release(&self) {
        let mut ready = self
            .ready
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *ready = true;
        self.wake.notify_all();
    }
}

static GATE: LazyLock<SpawnGate> = LazyLock::new(SpawnGate::ready);

fn gate() -> &'static SpawnGate {
    &GATE
}

/// 起子进程之前等启动准备做完；准备没开始或已经完成时立即返回。
pub fn spawns_ready() {
    gate().wait();
}

/// 让之后的子进程等 `work` 结束（成功、失败、panic 都算结束）。启动时只调用一次。
pub fn hold_spawns_until<F>(work: F)
where
    F: FnOnce() + Send + 'static,
{
    static HELD: AtomicBool = AtomicBool::new(false);
    if HELD.swap(true, Ordering::SeqCst) {
        log::warn!("startup gate held twice; the second hold is ignored");
        return;
    }
    gate().hold();
    struct ReleaseOnDrop;
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            gate().release();
        }
    }
    let spawned = std::thread::Builder::new()
        .name("startup-prep".into())
        .spawn(move || {
            let _release = ReleaseOnDrop;
            work();
        });
    if let Err(error) = spawned {
        log::error!("startup preparation thread failed to start: {error}");
        gate().release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn spawns_wait_until_preparation_finishes() {
        let gate = std::sync::Arc::new(SpawnGate::held());
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker = {
            let gate = std::sync::Arc::clone(&gate);
            std::thread::spawn(move || {
                gate.wait();
                let _ = ready_tx.send(());
            })
        };
        assert!(
            ready_rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "spawns ran before the preparation finished"
        );
        gate.release();
        ready_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("spawns never resumed after release");
        worker.join().unwrap();
    }

    #[test]
    fn an_unheld_gate_is_released_immediately() {
        let gate = std::sync::Arc::new(SpawnGate::ready());
        gate.wait();
        gate.hold();
        let (tx, rx) = mpsc::channel();
        let worker = {
            let gate = std::sync::Arc::clone(&gate);
            std::thread::spawn(move || {
                gate.wait();
                let _ = tx.send(());
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        gate.release();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        worker.join().unwrap();
    }
}
