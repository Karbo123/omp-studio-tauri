// Chat Graph 画布的本地编辑状态（移除的线条）：按项目目录存在 localStorage，不写任何会话文件。
// 删除 / 合并 / 压缩后的源线节点记在这里，只影响 Studio 画布的显示；「恢复已移除线条」清空即可让源会话重新出现。
const STORAGE_PREFIX = "omp-studio.chat-graph.hidden:";

function key(cwd: string): string {
  return `${STORAGE_PREFIX}${cwd}`;
}

export function loadHiddenNodeKeys(cwd: string): ReadonlySet<string> {
  try {
    const raw = localStorage.getItem(key(cwd));
    if (raw === null) return new Set();
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return new Set();
    return new Set(parsed.filter((value): value is string => typeof value === "string" && value.length > 0));
  } catch {
    return new Set();
  }
}

export function saveHiddenNodeKeys(cwd: string, hidden: ReadonlySet<string>): void {
  try {
    if (hidden.size === 0) localStorage.removeItem(key(cwd));
    else localStorage.setItem(key(cwd), JSON.stringify([...hidden]));
  } catch {
    // 隐私模式 / 配额满：隐藏列表存不下不影响图本身。
  }
}
