// 冒烟测试隔离 omp 的共享 __omp_worker_daemon：每个测试进程用独立 OMP_DAEMON_DIR，
// 避免测试强杀 app 进程树时按 PPID 连带结束仓库所有者正在用的共享 daemon（issue #22618）。
// 退出时给 daemon 一个很短的 idle grace，让它尽快自己退出，再删除临时目录。
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

let envOnce = null;

export function smokeDaemonEnv() {
  if (envOnce) return envOnce;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "omp-studio-smoke-daemon-"));
  envOnce = {
    OMP_DAEMON_DIR: dir,
    OMP_DAEMON_IDLE_GRACE_MS: "200",
  };
  process.on("exit", () => {
    try {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 });
    } catch {
      // daemon 还在关文件时留给系统临时目录清理
    }
  });
  return envOnce;
}
