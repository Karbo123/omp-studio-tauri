// CI / 本地调试用的启动探针：先写 marker，再加载真正的假 omp。
// 用来区分“PTY 里根本没跑起来”和“脚本自身报错/握手没发生”。
import { appendFileSync } from "node:fs";

const marker = process.env["FAKE_TSP_START_FILE"];
const note = (line: string): void => {
  if (!marker) return;
  try {
    appendFileSync(marker, `${line}\n`);
  } catch {
    // marker 写不了就算了，别影响回放
  }
};

note(`start pid=${process.pid} argv=${process.argv.slice(2).join(" ")}`);
try {
  await import("./fake-tsp-omp.ts");
} catch (error) {
  note(`import failed: ${error instanceof Error ? (error.stack ?? error.message) : String(error)}`);
  process.exit(1);
}
