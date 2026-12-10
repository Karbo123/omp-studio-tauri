// 斜杠命令的使用频率（Composer 和 DraftComposer 共用）：按规范命令名记次数和最近使用时间，存在 localStorage，
// 菜单按「前缀 / 包含」两个桶、桶内频率降序排序（slash-match.ts）。只是 Studio 的界面偏好，不进会话文件。
// 别名也记到规范命令上：记录前先用命令表（菜单里见过的完整列表）把别名换回 command.name。
// 这里不直接用 localStorage 的全局类型：主进程的 tsc 不带 DOM lib，测试里也没有真的 localStorage（globalThis 上取，取不到就只记内存）。

const STORAGE_KEY = "omp-studio.slash-usage.v1";
/** 超过这么多条时按「用得少、放得久」淘汰，localStorage 不无限长。 */
const MAX_ENTRIES = 200;

export interface SlashUsageEntry {
  count: number;
  lastUsedAt: number;
}

/** 键是小写的规范命令名（`command.name`）。 */
export type SlashUsage = Readonly<Record<string, SlashUsageEntry>>;

/** 记录 / 换名只用到命令表的这两列（AvailableSlashCommand 和 StudioSlashCommand 都满足）。 */
export interface SlashCommandIdentity {
  name: string;
  aliases?: readonly string[];
}

/** 只取 localStorage 的两个方法。 */
interface SlashUsageStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function isStorage(value: unknown): value is SlashUsageStorage {
  if (value === null || typeof value !== "object") return false;
  if (!("getItem" in value) || typeof value.getItem !== "function") return false;
  if (!("setItem" in value) || typeof value.setItem !== "function") return false;
  return true;
}

function storage(): SlashUsageStorage | null {
  try {
    const candidate: unknown = Reflect.get(globalThis, "localStorage");
    return isStorage(candidate) ? candidate : null;
  } catch {
    // 隐私模式里访问 localStorage 本身就可能抛错。
    return null;
  }
}

function sanitizeEntry(value: unknown): SlashUsageEntry | null {
  if (typeof value !== "object" || value === null) return null;
  const record = value as Record<string, unknown>;
  const count = record["count"];
  const lastUsedAt = record["lastUsedAt"];
  if (typeof count !== "number" || !Number.isFinite(count) || count < 0) return null;
  if (typeof lastUsedAt !== "number" || !Number.isFinite(lastUsedAt) || lastUsedAt < 0) return null;
  return { count: Math.floor(count), lastUsedAt };
}

function load(): Record<string, SlashUsageEntry> {
  try {
    const raw = storage()?.getItem(STORAGE_KEY);
    if (raw === null || raw === undefined) return {};
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) return {};
    const usage: Record<string, SlashUsageEntry> = {};
    for (const [name, value] of Object.entries(parsed as Record<string, unknown>)) {
      const entry = sanitizeEntry(value);
      if (entry !== null) usage[name.toLowerCase()] = entry;
    }
    return usage;
  } catch {
    // 损坏的 JSON / 隐私模式：当作没用过，不拦菜单。
    return {};
  }
}

/** 缓存的是同一个对象：useSyncExternalStore 的快照要稳定引用，只有记录时才换新对象。 */
let cached: Record<string, SlashUsageEntry> | null = null;
const listeners = new Set<() => void>();

export function readSlashUsage(): SlashUsage {
  if (cached === null) cached = load();
  return cached;
}

/** useSyncExternalStore 的 getSnapshot：记录后对象换新，菜单立刻按新频率排序。 */
export function getSlashUsageSnapshot(): SlashUsage {
  return readSlashUsage();
}

export function subscribeSlashUsage(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** 命令表里见过的名字：小写名 / 别名 → 小写规范名。 */
const canonicalNames = new Map<string, string>();

/** 菜单拿到完整命令表时调一次（use-slash-menu.ts）：提交时敲的是别名也能记到 command.name 上。 */
export function registerSlashCommands(commands: readonly SlashCommandIdentity[]): void {
  // 先登记所有真名：别名撞上别的命令的真名时，敲这个词实际执行的是那条命令。
  for (const command of commands) {
    const canonical = command.name.toLowerCase();
    canonicalNames.set(canonical, canonical);
  }
  for (const command of commands) {
    const canonical = command.name.toLowerCase();
    for (const alias of command.aliases ?? []) {
      const lower = alias.toLowerCase();
      if (canonicalNames.get(lower) === lower) continue;
      canonicalNames.set(lower, canonical);
    }
  }
}

/** 别名换回规范命令名（小写，去掉开头的 `/`）；没见过的名字原样返回。 */
function canonicalSlashName(name: string): string {
  const lower = name.trim().replace(/^\//, "").toLowerCase();
  return canonicalNames.get(lower) ?? lower;
}

function evict(usage: Record<string, SlashUsageEntry>): void {
  const names = Object.keys(usage);
  if (names.length <= MAX_ENTRIES) return;
  names.sort((left, right) => {
    const byCount = (usage[left]?.count ?? 0) - (usage[right]?.count ?? 0);
    if (byCount !== 0) return byCount;
    return (usage[left]?.lastUsedAt ?? 0) - (usage[right]?.lastUsedAt ?? 0);
  });
  for (const name of names.slice(0, names.length - MAX_ENTRIES)) delete usage[name];
}

/**
 * 记一次成功的执行 / 发送。`commands` 给了就先登记别名（提交路径手上只有 studio 命令表时用）；
 * 没给时用菜单登记过的列表。空名字、带空白或斜杠的名字不记。
 */
export function recordSlashUsage(commandName: string, commands?: readonly SlashCommandIdentity[]): void {
  if (commands !== undefined) registerSlashCommands(commands);
  const name = canonicalSlashName(commandName);
  if (name === "" || name.includes("/") || /\s/.test(name)) return;
  const current = readSlashUsage();
  const next: Record<string, SlashUsageEntry> = {
    ...current,
    [name]: { count: (current[name]?.count ?? 0) + 1, lastUsedAt: Date.now() },
  };
  evict(next);
  cached = next;
  try {
    storage()?.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    // 隐私模式 / 配额满：记不住频率不影响命令本身。
  }
  for (const listener of listeners) listener();
}

/**
 * 一段提交文字里真正发出的斜杠命令（小写、按出现顺序去重）：
 * 行首的 `/名称`（后面是空白或行尾；`/usr/bin` 这类路径不算）和正文里的 `/skill:名字`。
 */
const SUBMITTED_SLASH = /^[ \t]*\/([^\s/]+)(?=[ \t]|$)|(?:^|\s)\/skill:([A-Za-z0-9_.-]+)/gm;

export function extractSubmittedSlashCommands(text: string): string[] {
  const names: string[] = [];
  const seen = new Set<string>();
  for (const match of text.matchAll(SUBMITTED_SLASH)) {
    // 第一个分支是行首的 `/名称`（原样），第二个分支是正文的 `/skill:名字`（补回前缀）。
    const name = (match[1] ?? (match[2] === undefined ? "" : `skill:${match[2]}`)).toLowerCase();
    if (name === "" || seen.has(name)) continue;
    seen.add(name);
    names.push(name);
  }
  return names;
}

/** 提交成功后调一次（sendDraft / DraftComposer）：一段文字里的所有斜杠命令各记一次，不会重复计数。 */
export function recordSubmittedSlashCommands(text: string, commands?: readonly SlashCommandIdentity[]): void {
  for (const name of extractSubmittedSlashCommands(text)) recordSlashUsage(name, commands);
}

/**
 * 桶内排序：次数多的在前，同次数最近用过的在前，没用过的（和都一样时的其余项）保持原来的顺序。
 * 用法表的键是规范命令名（别名在记录时已经换回 command.name）。
 */
export function sortSlashMatches<T extends { name: string }>(
  matches: readonly T[],
  usage: SlashUsage = readSlashUsage(),
): T[] {
  return matches
    .map((command, index) => ({ command, index, entry: usage[command.name.toLowerCase()] }))
    .sort((left, right) => {
      const byCount = (right.entry?.count ?? 0) - (left.entry?.count ?? 0);
      if (byCount !== 0) return byCount;
      const byRecency = (right.entry?.lastUsedAt ?? 0) - (left.entry?.lastUsedAt ?? 0);
      if (byRecency !== 0) return byRecency;
      return left.index - right.index;
    })
    .map((item) => item.command);
}
