// 侧栏的纯数据整理：路径 / 语义 / 标签 / 最近四种视图、分叉嵌套与展平、多选纯函数、等待中的任务。不依赖 React 和 window，可直接单测。
import {
  limits,
  type Project,
  type ProjectId,
  type SemanticFolder,
  type SessionSummary,
  type SidebarOrganize,
  type TaskId,
  type TaskState,
} from "../ipc.ts";
import { hasRunningWorkflow } from "../workflows.ts";
import { stripIconGlyphs } from "./clean-title.ts";
import { lastActivityAt } from "./task-time.ts";

function parentName(projectPath: string): string {
  const parts = projectPath.split(/[\\/]+/).filter((part) => part !== "");
  return parts.length >= 2 ? (parts[parts.length - 2] as string) : "";
}

export function projectLabels(projects: readonly Project[]): Map<ProjectId, string> {
  const nameCount = new Map<string, number>();
  for (const project of projects) nameCount.set(project.name, (nameCount.get(project.name) ?? 0) + 1);
  return new Map(
    projects.map((project) => {
      const parent = (nameCount.get(project.name) ?? 0) > 1 ? parentName(project.path) : "";
      return [project.id, parent === "" ? project.name : `${parent}/${project.name}`];
    }),
  );
}

/**
 * 侧栏列表里的一行：studio 任务或还没挂在任务上的历史会话。depth：分叉出来的会话缩进在原会话下面的层数（0 = 顶层）；
 * parent：缩进在哪一行下面（那一行的 key，顶层为 null）。
 */
export type SidebarItem =
  | { kind: "task"; key: string; at: number; depth: number; parent: string | null; pinned: boolean; task: TaskState }
  | {
      kind: "session";
      key: string;
      at: number;
      depth: number;
      parent: string | null;
      pinned: boolean;
      session: SessionSummary;
    };

export interface SidebarFolder {
  /** 分组键：规范化后的路径（斜杠统一、去尾斜杠、小写），同一文件夹不同写法归一组。 */
  key: string;
  /** 悬停提示用的原始路径：项目的路径，纯历史文件夹取其中一条会话的 cwd。 */
  cwd: string;
  /** 文件夹名；重名时带上级目录 `上级/名称`。 */
  label: string;
  /** 这个文件夹是 studio 项目时给出；只在历史会话里出现的文件夹为 null。 */
  project: Project | null;
  /** 任务和会话混排，按置顶优先、最近活动从新到旧。 */
  items: SidebarItem[];
  /** 默认文件夹（AppInfo.chatsDir）：固定排第一，不写进 folderOrder，不可拖动 / 键盘移动。 */
  isDefault: boolean;
}

/** 侧栏文件夹 / 排序键使用的规范化路径（斜杠统一、去尾斜杠、小写）。 */
export function folderKey(cwd: string): string {
  return cwd.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
}

/** 两个目录在侧栏里是不是同一个文件夹（不分斜杠方向、大小写，忽略末尾斜杠）。 */
export function sameFolder(a: string, b: string): boolean {
  return folderKey(a) === folderKey(b);
}

function folderName(cwd: string): string {
  const parts = cwd.split(/[\\/]+/).filter((part) => part !== "");
  return parts[parts.length - 1] ?? cwd;
}

/** 任务标题：去掉图标字形；空串表示还没有标题。 */
export function taskTitle(task: Pick<TaskState, "title">): string {
  return stripIconGlyphs(task.title);
}

/** 历史会话标题：会话标题，没有就用第一条消息；都没有时为 null。 */
export function sessionTitle(session: Pick<SessionSummary, "title" | "firstPrompt">): string | null {
  for (const raw of [session.title, session.firstPrompt]) {
    const clean = raw === null ? "" : stripIconGlyphs(raw);
    if (clean !== "") return clean;
  }
  return null;
}

/** omp 置顶（`/pin`，`session-pins.json`）的行排在最前，其余按最近活动：历史会话看自己，任务看挂在它上面的会话。 */
function pinRank(item: SidebarItem): number {
  return item.pinned ? 0 : 1;
}

function byRecentItem(a: SidebarItem, b: SidebarItem): number {
  return pinRank(a) - pinRank(b) || b.at - a.at || (a.kind === b.kind ? 0 : a.kind === "task" ? -1 : 1);
}

/** 手动顺序的分组键：路径文件夹、语义文件夹（含未分类）、标签视图各用一组。 */
export function pathOrderGroup(folderKey: string): string {
  return `path:${folderKey}`;
}
export function semanticOrderGroup(folderId: string): string {
  return `semantic:${folderId}`;
}
export const semanticUnclassifiedOrderGroup = "semantic:__uncategorized";
export const tagsOrderGroup = "tags:all";

/** 一行在手动顺序里的 key：有会话用会话 id（sid:），还没会话的任务用任务 id（tid:）。 */
export function orderKeyOfItem(
  item: SidebarItem,
  taskSessions: ReadonlyMap<TaskId, SessionSummary>,
): string {
  const sessionId = sessionIdOfItem(item, taskSessions);
  if (sessionId !== null) return `sid:${sessionId}`;
  return `tid:${item.kind === "task" ? item.task.id : item.key}`;
}

/** 把 source 移到 target 前 / 后，保持其余相对顺序。target 不在列表里时原样返回。 */
export function moveKeyInOrder(
  order: readonly string[],
  source: string,
  target: string,
  edge: "before" | "after",
): string[] {
  if (source === target) return order.slice();
  const rest = order.filter((key) => key !== source);
  const at = rest.indexOf(target);
  if (at === -1) return order.slice();
  rest.splice(at + (edge === "after" ? 1 : 0), 0, source);
  return rest;
}

type OrderRank = (item: SidebarItem) => number | undefined;

/** 把存盘的 key 列表变成按行查 rank 的函数；未记录的组 / 空列表返回 null（按默认排序）。 */
function orderRanker(
  order: readonly string[] | undefined,
  sessions: readonly SessionSummary[],
): OrderRank | null {
  if (order === undefined || order.length === 0) return null;
  const index = new Map<string, number>();
  for (let at = 0; at < order.length; at += 1) {
    const key = order[at];
    if (key !== undefined && !index.has(key)) index.set(key, at);
  }
  if (index.size === 0) return null;
  const byTask = taskSessionMap(sessions);
  return (item) => {
    const sessionId = sessionIdOfItem(item, byTask);
    const key =
      sessionId !== null ? `sid:${sessionId}` : item.kind === "task" ? `tid:${item.task.id}` : item.key;
    return index.get(key);
  };
}

/** 有手动顺序时：记录了优先于没记录（新行排最前），两边都有记录按 index；都没有返回 null 走默认比较。 */
function compareManual(rank: OrderRank | null, a: SidebarItem, b: SidebarItem): number | null {
  if (rank === null) return null;
  const ra = rank(a);
  const rb = rank(b);
  if (ra === undefined && rb === undefined) return null;
  if (ra === undefined) return -1;
  if (rb === undefined) return 1;
  return ra === rb ? null : ra - rb;
}

export interface SidebarInput {
  /** 全部项目，含移出列表的（hidden）：它们的任务和同一目录的历史会话都不列出。 */
  projects: readonly Project[];
  tasks: readonly TaskState[];
  /**
   * listSessions 的全部会话：挂在任务上的（taskId）不单列（它们就是任务行），只用来查任务的会话 id 和分叉关系；
   * 已归档的（archived）不列出。
   */
  sessions: readonly SessionSummary[];
  hidden: ReadonlySet<TaskId>;
  /** 标题搜索；空串不过滤。 */
  query: string;
  /** 默认文件夹（AppInfo.chatsDir）；路径视图里固定排第一。 */
  defaultCwd?: string | null;
  /** 用户拖出来的文件夹顺序（文件夹 key，ShellState.folderOrder）；不在里面的是新文件夹，排在默认文件夹后面。 */
  folderOrder?: readonly string[];
  /** 正在等待撤销归档的历史会话 id（侧栏先藏起来）。 */
  hiddenSessions?: ReadonlySet<string>;
  /** 分组内展平子会话：不按分叉缩进（默认 false）。 */
  flatten?: boolean;
  /** 分组手动顺序（SidebarOrganize.itemOrder）；没记录的组按默认排序。 */
  itemOrder?: Readonly<Record<string, readonly string[]>>;
}

function matches(needle: string, title: string | null): boolean {
  return needle === "" || (title ?? "").toLowerCase().includes(needle);
}

/** 历史里单独列一行的会话：没挂在任务上、没归档。命令面板的会话列表也用它。 */
export function isListedSession(session: Pick<SessionSummary, "taskId" | "archived">): boolean {
  return session.taskId === null && !session.archived;
}

/** 侧栏所有视图共用的候选行：显示着的项目的任务 + 列出的历史会话（不在移出列表的文件夹里），按最近活动从新到旧，还没缩进。 */
export function collectSidebarItems(input: SidebarInput): SidebarItem[] {
  const needle = input.query.trim().toLowerCase();
  const shown = new Set(input.projects.filter((project) => !project.hidden).map((project) => project.id));
  const hiddenFolders = new Set(input.projects.filter((project) => project.hidden).map((p) => folderKey(p.path)));
  const items: SidebarItem[] = [];
  const pinnedTasks = new Set(
    input.sessions.flatMap((session) => (session.taskId !== null && session.pinned ? [session.taskId] : [])),
  );
  for (const task of input.tasks) {
    if (input.hidden.has(task.id) || !shown.has(task.projectId) || !matches(needle, taskTitle(task))) continue;
    items.push({
      kind: "task",
      key: `task:${task.id}`,
      at: lastActivityAt(task),
      depth: 0,
      parent: null,
      pinned: pinnedTasks.has(task.id),
      task,
    });
  }
  for (const session of input.sessions) {
    if (!isListedSession(session) || hiddenFolders.has(folderKey(session.cwd))) continue;
    if (input.hiddenSessions?.has(session.id) === true) continue;
    if (!matches(needle, sessionTitle(session))) continue;
    items.push({
      kind: "session",
      key: `session:${session.id}`,
      at: session.modifiedAt,
      depth: 0,
      parent: null,
      pinned: session.pinned,
      session,
    });
  }
  return items.sort(byRecentItem);
}

/** 缩进最多几层：再深的分叉和这一层对齐，侧栏不被挤窄。 */
const MAX_DEPTH = 3;

/**
 * 分叉的会话排在原会话后面、缩进一层（同一个列表里能找到原会话时；原会话被搜索过滤掉、在别的文件夹、没有会话文件时照常顶层）。
 * 任务的会话 id 和父会话从 `sessions` 里挂在它上面的那一条取。一组（原会话和它下面的分叉）按组里最新的一行排位，
 * 兄弟之间也按各自那一组最新的一行，新的在前：一直在用的分叉连同原会话排在前面，不被旧的原会话拖到后面。有环时环上的都按顶层画。
 */
function nestForks(
  items: readonly SidebarItem[],
  sessions: readonly SessionSummary[],
  order?: readonly string[],
): SidebarItem[] {
  const rank = orderRanker(order, sessions);
  const byTask = new Map<TaskId, SessionSummary>();
  for (const session of sessions) if (session.taskId !== null) byTask.set(session.taskId, session);
  const summaryOf = (item: SidebarItem) => (item.kind === "session" ? item.session : byTask.get(item.task.id));
  const bySession = new Map<string, SidebarItem>();
  for (const item of items) {
    const id = summaryOf(item)?.id;
    if (id !== undefined && !bySession.has(id)) bySession.set(id, item);
  }
  const parentOf = (item: SidebarItem): SidebarItem | undefined => {
    const parentId = summaryOf(item)?.parentId;
    const parent = parentId == null ? undefined : bySession.get(parentId);
    return parent === item ? undefined : parent;
  };
  const children = new Map<SidebarItem, SidebarItem[]>();
  for (const item of items) {
    const parent = parentOf(item);
    if (parent !== undefined) children.set(parent, [...(children.get(parent) ?? []), item]);
  }
  const latest = new Map<SidebarItem, number>();
  const latestOf = (item: SidebarItem): number => {
    const known = latest.get(item);
    if (known !== undefined) return known;
    latest.set(item, item.at); // 先记自己：有环时不无限递归
    const value = (children.get(item) ?? []).reduce((max, child) => Math.max(max, latestOf(child)), item.at);
    latest.set(item, value);
    return value;
  };
  // 置顶照旧在最前；有手动顺序先按顺序；否则按组里最新的一行，一样新保持原来的顺序（sort 稳定）。
  const byLatest = (a: SidebarItem, b: SidebarItem) => {
    const pin = pinRank(a) - pinRank(b);
    if (pin !== 0) return pin;
    const manual = compareManual(rank, a, b);
    if (manual !== null) return manual;
    return latestOf(b) - latestOf(a);
  };
  const out: SidebarItem[] = [];
  const placed = new Set<SidebarItem>();
  const place = (item: SidebarItem, depth: number, parent: string | null): void => {
    if (placed.has(item)) return;
    placed.add(item);
    out.push(item.depth === depth && item.parent === parent ? item : { ...item, depth, parent });
    for (const child of [...(children.get(item) ?? [])].sort(byLatest))
      place(child, Math.min(depth + 1, MAX_DEPTH), item.key);
  };
  for (const item of items.filter((item) => parentOf(item) === undefined).sort(byLatest)) place(item, 0, null);
  for (const item of items) place(item, 0, null);
  return out;
}

/** 展平：按置顶优先、手动顺序（有的话）或最近活动排序，全部回到顶层（depth 0、parent null），不看分叉父子关系。 */
export function flattenItems(
  items: readonly SidebarItem[],
  order?: readonly string[],
  sessions: readonly SessionSummary[] = [],
): SidebarItem[] {
  const rank = orderRanker(order, sessions);
  return items
    .slice()
    .sort((a, b) => {
      const pin = pinRank(a) - pinRank(b);
      if (pin !== 0) return pin;
      const manual = compareManual(rank, a, b);
      if (manual !== null) return manual;
      return b.at - a.at || (a.kind === b.kind ? 0 : a.kind === "task" ? -1 : 1);
    })
    .map((item) => (item.depth === 0 && item.parent === null ? item : { ...item, depth: 0, parent: null }));
}

function organizeForks(
  items: readonly SidebarItem[],
  sessions: readonly SessionSummary[],
  flatten: boolean,
  order?: readonly string[],
): SidebarItem[] {
  return flatten ? flattenItems(items, order, sessions) : nestForks(items, sessions, order);
}

/**
 * "路径"视图：真实文件夹分组。默认文件夹（defaultCwd）固定排第一、标 isDefault，不写进 folderOrder；
 * 其余文件夹由 studio 项目和历史会话的 cwd 按文件夹键合并，顺序由用户拖动决定（folderOrder），任务跑完、发消息都不挪文件夹：
 * folderOrder 里没有的新文件夹排在最前（按最新一行从新到旧，空项目在它们最后）；其余按 folderOrder。
 * 搜索时没有匹配行的文件夹不显示；默认文件夹无会话也显示（搜索时无匹配则隐藏）；没有行、但有归档会话的项目也不列。
 * 分叉只在同一个文件夹里缩进（flatten 开启时全部平铺）。
 */
export function buildPathFolders(input: SidebarInput): SidebarFolder[] {
  const needle = input.query.trim().toLowerCase();
  const flatten = input.flatten === true;
  const universe = collectSidebarItems(input);
  const folders = new Map<string, SidebarFolder>();
  const projectKey = new Map<ProjectId, string>();
  for (const project of input.projects) {
    if (project.hidden) continue;
    const key = folderKey(project.path);
    projectKey.set(project.id, key);
    if (!folders.has(key)) {
      folders.set(key, {
        key,
        cwd: project.path,
        label: project.name,
        project,
        items: [],
        isDefault: false,
      });
    }
  }
  for (const item of universe) {
    if (item.kind === "task") {
      folders.get(projectKey.get(item.task.projectId) ?? "")?.items.push(item);
      continue;
    }
    const key = folderKey(item.session.cwd);
    const folder = folders.get(key);
    if (folder) folder.items.push(item);
    else {
      folders.set(key, {
        key,
        cwd: item.session.cwd,
        label: folderName(item.session.cwd),
        project: null,
        items: [item],
        isDefault: false,
      });
    }
  }
  for (const folder of folders.values()) {
    folder.items = organizeForks(
      folder.items,
      input.sessions,
      flatten,
      input.itemOrder?.[pathOrderGroup(folder.key)],
    );
  }

  const fixed = input.defaultCwd == null ? null : folderKey(input.defaultCwd);
  let defaultFolder: SidebarFolder | null = null;
  if (fixed !== null && input.defaultCwd != null) {
    const existing = folders.get(fixed);
    const raw = universe.filter(
      (item) =>
        folderKey(item.kind === "task" ? (projectKey.get(item.task.projectId) ?? "") : item.session.cwd) === fixed,
    );
    defaultFolder = {
      key: fixed,
      cwd: input.defaultCwd,
      label: folderName(input.defaultCwd),
      project: existing?.project ?? null,
      items: organizeForks(raw, input.sessions, flatten, input.itemOrder?.[pathOrderGroup(fixed)]),
      isDefault: true,
    };
    folders.delete(fixed);
  }

  const archivedFolders = new Set(
    input.sessions.filter((session) => session.archived).map((session) => folderKey(session.cwd)),
  );
  const list = [...folders.values()].filter(
    (folder) => folder.items.length > 0 || (needle === "" && !archivedFolders.has(folder.key)),
  );
  const nameCount = new Map<string, number>();
  for (const folder of list) nameCount.set(folder.label, (nameCount.get(folder.label) ?? 0) + 1);
  for (const folder of list) {
    const parent = (nameCount.get(folder.label) ?? 0) > 1 ? parentName(folder.cwd) : "";
    if (parent !== "") folder.label = `${parent}/${folder.label}`;
  }
  const newest = (folder: SidebarFolder) => folder.items.reduce((latest, item) => Math.max(latest, item.at), -1);
  const position = new Map((input.folderOrder ?? []).map((key, index) => [key, index]));
  const rank = (folder: SidebarFolder) => (position.has(folder.key) ? 1 : 0);
  list.sort(
    (a, b) => rank(a) - rank(b) || (position.get(a.key) ?? 0) - (position.get(b.key) ?? 0) || newest(b) - newest(a),
  );
  const defaultShown = defaultFolder !== null && (needle === "" || defaultFolder.items.length > 0);
  return defaultShown && defaultFolder !== null ? [defaultFolder, ...list] : list;
}

// ───────── 语义视图（自建嵌套文件夹） ─────────

export interface SemanticFolderView {
  id: string;
  name: string;
  /** 树深度：顶层 0。调用方按层缩进。 */
  depth: number;
  /** 直接属于这个文件夹的会话 / 任务。 */
  items: SidebarItem[];
  folders: SemanticFolderView[];
}

export interface SemanticTree {
  folders: SemanticFolderView[];
  /** 没有归属、指向不存在文件夹或成环归属的会话，平铺在底部「未分类」组。 */
  unclassified: SidebarItem[];
}

function taskSessionMap(sessions: readonly SessionSummary[]): Map<TaskId, SessionSummary> {
  const byTask = new Map<TaskId, SessionSummary>();
  for (const session of sessions) if (session.taskId !== null) byTask.set(session.taskId, session);
  return byTask;
}

/** 任务 id → 挂在它上面的会话 id；没有会话为 null。 */
export function sessionIdForTask(sessions: readonly SessionSummary[], taskId: TaskId): string | null {
  for (const session of sessions) if (session.taskId === taskId) return session.id;
  return null;
}

/** 行对应的会话 id：历史会话就是它自己；任务看挂在它上面的会话，还没有会话时为 null。 */
export function sessionIdOfItem(
  item: SidebarItem,
  taskSessions: ReadonlyMap<TaskId, SessionSummary>,
): string | null {
  if (item.kind === "session") return item.session.id;
  return taskSessions.get(item.task.id)?.id ?? null;
}

function validSemanticFolders(organize: SidebarOrganize): {
  byId: Map<string, SemanticFolder>;
  ordered: SemanticFolder[];
  valid: Set<string>;
} {
  const byId = new Map<string, SemanticFolder>();
  const ordered: SemanticFolder[] = [];
  for (const folder of organize.folders) {
    if (byId.has(folder.id)) continue;
    byId.set(folder.id, folder);
    ordered.push(folder);
  }
  const memo = new Map<string, boolean>();
  const isValid = (folder: SemanticFolder, seen: Set<string>): boolean => {
    const known = memo.get(folder.id);
    if (known !== undefined) return known;
    if (seen.has(folder.id)) return false;
    seen.add(folder.id);
    let ok = true;
    if (folder.parentId !== null) {
      const parent = byId.get(folder.parentId);
      ok = parent !== undefined && parent.id !== folder.id && isValid(parent, seen);
    }
    seen.delete(folder.id);
    memo.set(folder.id, ok);
    return ok;
  };
  const valid = new Set<string>();
  for (const folder of ordered) if (isValid(folder, new Set())) valid.add(folder.id);
  return { byId, ordered, valid };
}

function countSemanticItems(view: SemanticFolderView): number {
  return view.items.length + view.folders.reduce((sum, child) => sum + countSemanticItems(child), 0);
}

/**
 * "语义"视图：自建文件夹树（创建顺序，最多 5 层由主进程保证）；每个文件夹内部按设置 nestForks 或展平，
 * 分叉缩进只在同一个文件夹里生效。搜索时剪掉整棵无匹配的分支。未知 / 指向不存在 / 成环的归属落入 unclassified。
 */
export function buildSemanticFolders(
  input: SidebarInput,
  organize: SidebarOrganize,
  sessions: readonly SessionSummary[],
  flatten: boolean,
): SemanticTree {
  const needle = input.query.trim().toLowerCase();
  const universe = collectSidebarItems({ ...input, sessions });
  const byTask = taskSessionMap(sessions);
  const { byId, ordered, valid } = validSemanticFolders(organize);
  const rawItems = new Map<string, SidebarItem[]>();
  const unclassifiedRaw: SidebarItem[] = [];
  for (const item of universe) {
    const sessionId = sessionIdOfItem(item, byTask);
    const folderId = sessionId === null ? undefined : organize.sessionFolders[sessionId];
    const folder = folderId === undefined ? undefined : byId.get(folderId);
    if (folder === undefined || !valid.has(folder.id)) {
      unclassifiedRaw.push(item);
      continue;
    }
    const list = rawItems.get(folder.id);
    if (list === undefined) rawItems.set(folder.id, [item]);
    else list.push(item);
  }
  const children = new Map<string | null, SemanticFolder[]>();
  for (const folder of ordered) {
    if (!valid.has(folder.id)) continue;
    const parentKey = folder.parentId === null ? null : folder.parentId;
    const list = children.get(parentKey);
    if (list === undefined) children.set(parentKey, [folder]);
    else list.push(folder);
  }
  const build = (folder: SemanticFolder, depth: number): SemanticFolderView => ({
    id: folder.id,
    name: folder.name,
    depth,
    items: organizeForks(
      rawItems.get(folder.id) ?? [],
      sessions,
      flatten,
      organize.itemOrder?.[semanticOrderGroup(folder.id)],
    ),
    folders: (children.get(folder.id) ?? []).map((child) => build(child, depth + 1)),
  });
  const prune = (views: SemanticFolderView[]): SemanticFolderView[] =>
    views
      .map((view) => ({ ...view, folders: prune(view.folders) }))
      .filter((view) => needle === "" || countSemanticItems(view) > 0);
  return {
    folders: prune((children.get(null) ?? []).map((folder) => build(folder, 0))),
    unclassified: organizeForks(
      unclassifiedRaw,
      sessions,
      flatten,
      organize.itemOrder?.[semanticUnclassifiedOrderGroup],
    ),
  };
}

// ───────── 标签视图 ─────────

/** 标签展示写法：去首尾空白、去开头 `#`、合并空白。空串表示无效。 */
export function normalizeTag(raw: string): string {
  return raw.trim().replace(/^#+/, "").replace(/\s+/g, " ").trim();
}

/** 标签身份：规范化后小写（和后端 Unicode 小写一致）。 */
export function tagKey(raw: string): string {
  return normalizeTag(raw).toLowerCase();
}

/** 标签色相围绕当前主题强调色展开的半宽（度）：±60° 的邻近色范围，既保留标签区分度又跟主题同色系。 */
export const TAG_HUE_SPREAD = 60;

/**
 * 标签相对主题强调色的色相偏移：对规范化后的标签名做 FNV-1a 32 位哈希，映射到 [-60, 60]。
 * 只由内容决定（同一标签在同一主题下颜色一致）；主题强调色变化时整体随主题平移，大小写 / # 不影响偏移。
 */
export function tagHueOffset(raw: string): number {
  let hash = 0x811c9dc5;
  for (const char of tagKey(raw)) {
    hash ^= char.codePointAt(0) ?? 0;
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  const span = TAG_HUE_SPREAD * 2 + 1;
  return ((hash >>> 0) % span) - TAG_HUE_SPREAD;
}

/**
 * "标签"视图：按选中标签取交集（未选 = 全部），再按设置 nestForks 或展平。
 * 会话标签名字按后端规范化后的名字比较，大小写不敏感。
 */
export function buildTagsItems(
  input: SidebarInput,
  organize: SidebarOrganize,
  selectedTags: readonly string[],
  sessions: readonly SessionSummary[],
  flatten: boolean,
): SidebarItem[] {
  const selected = new Set(selectedTags.map(tagKey).filter((key) => key !== ""));
  const universe = collectSidebarItems({ ...input, sessions });
  const order = organize.itemOrder?.[tagsOrderGroup];
  if (selected.size === 0) return organizeForks(universe, sessions, flatten, order);
  const byTask = taskSessionMap(sessions);
  const filtered = universe.filter((item) => {
    const sessionId = sessionIdOfItem(item, byTask);
    if (sessionId === null) return false;
    const keys = new Set((organize.sessionTags[sessionId] ?? []).map(tagKey));
    for (const key of selected) if (!keys.has(key)) return false;
    return true;
  });
  return organizeForks(filtered, sessions, flatten, order);
}

/** 当前 universe 里至少被一个会话用到的标签，保持 organize.tags 的字典顺序。 */
export function usedTags(
  input: SidebarInput,
  organize: SidebarOrganize,
  sessions: readonly SessionSummary[],
): string[] {
  const byTask = taskSessionMap(sessions);
  const used = new Set<string>();
  for (const item of collectSidebarItems({ ...input, sessions })) {
    const sessionId = sessionIdOfItem(item, byTask);
    if (sessionId === null) continue;
    for (const tag of organize.sessionTags[sessionId] ?? []) used.add(tagKey(tag));
  }
  return organize.tags.filter((tag) => used.has(tagKey(tag)));
}

// ───────── 最近视图 / 归档 ─────────

/** "最近"：全部 universe 的会话 / 任务平铺一列，置顶优先、其次最近活动，无缩进、无分叉。 */
export function buildRecentItems(input: SidebarInput): SidebarItem[] {
  return flattenItems(collectSidebarItems(input));
}

/** "已归档"：归档了的会话（任务归档后它的会话，和归档的历史会话），按最近活动从新到旧；点开恢复。 */
export function buildArchived(input: Pick<SidebarInput, "sessions" | "query">): SidebarItem[] {
  const needle = input.query.trim().toLowerCase();
  return input.sessions
    .filter((session) => session.archived && matches(needle, sessionTitle(session)))
    .map((session): SidebarItem => ({
      kind: "session",
      key: `session:${session.id}`,
      at: session.modifiedAt,
      depth: 0,
      parent: null,
      pinned: session.pinned,
      session,
    }))
    .sort(byRecentItem);
}

// ───────── 多选纯函数 ─────────

/** Ctrl / Shift 多选：当前可见行区间（两端含）。锚点不在可见行里时只选目标行。 */
export function rangeKeys(keys: readonly string[], anchor: string | null, target: string): string[] {
  if (anchor === null) return [target];
  const from = keys.indexOf(anchor);
  const to = keys.indexOf(target);
  if (from === -1 || to === -1) return [target];
  const [start, end] = from <= to ? [from, to] : [to, from];
  return keys.slice(start, end + 1);
}

/** 切换一行的选中状态（返回新集合，不改原集合）。 */
export function toggleKey(set: ReadonlySet<string>, key: string): ReadonlySet<string> {
  const next = new Set(set);
  if (!next.delete(key)) next.add(key);
  return next;
}

/** 批量置顶的目标状态：全部已置顶 → 取消置顶，否则置顶。 */
export function pinTarget(items: readonly SidebarItem[]): "pin" | "unpin" {
  return items.length > 0 && items.every((item) => item.pinned) ? "unpin" : "pin";
}

/** 批量置顶是否可用：所选任务必须都已有会话 id（历史会话本身有 id）。 */
export function canPinItems(items: readonly SidebarItem[], taskSessions: ReadonlyMap<TaskId, SessionSummary>): boolean {
  return items.every((item) => sessionIdOfItem(item, taskSessions) !== null);
}

// ───────── 文件夹顺序 ─────────

/**
 * 把显示着的文件夹里还没记下的（新文件夹）记进顺序：放在最前面，保持它们现在的显示顺序。
 * 默认文件夹不写进顺序；没有新的返回 null。移出列表、删掉的目录也留在顺序里，超过 limits.folderOrderMax 个时从末尾丢。
 */
export function adoptNewFolders(stored: readonly string[], shown: readonly SidebarFolder[]): string[] | null {
  const known = new Set(stored);
  const added = shown
    .filter((folder) => !folder.isDefault)
    .map((folder) => folder.key)
    .filter((key) => !known.has(key));
  return added.length === 0 ? null : [...added, ...stored].slice(0, limits.folderOrderMax);
}

/**
 * 把文件夹 key 移到 shown（同一段里显示着的文件夹）的第 to 个位置（0 起，按移走之后的列表算），返回新的存储顺序：
 * 显示着的按新顺序填回它们在 stored 里原来占的位置，没显示的（移出列表的项目、"更早"里的、别的段的）原地不动，
 * 所以"更早"里的文件夹有了活动回到原来的位置。stored 里还没有的（没来得及记下的新文件夹）接在后面。
 * 默认文件夹不参与排序。ShellState.folderOrder 和 pinnedFolders 都用它。
 */
export function moveFolder(
  stored: readonly string[],
  shown: readonly SidebarFolder[],
  key: string,
  to: number,
): string[] {
  const keys = shown.filter((folder) => !folder.isDefault).map((folder) => folder.key);
  if (!keys.includes(key)) return [...stored];
  const rest = keys.filter((candidate) => candidate !== key);
  rest.splice(Math.max(0, Math.min(rest.length, to)), 0, key);
  const visible = new Set(keys);
  const next = rest.values();
  const out = stored.map((candidate) => (visible.has(candidate) ? (next.next().value as string) : candidate));
  for (const left of next) out.push(left);
  return out.slice(0, limits.folderOrderMax);
}

/** 多久没有活动的文件夹收进"更早"（2026-12-18 仓库所有者定）。 */
export const OLDER_FOLDER_DAYS = 14;
const olderFolderMs = OLDER_FOLDER_DAYS * 24 * 60 * 60 * 1000;

/** 路径视图（不含默认文件夹）的三段：置顶（按 pinnedFolders 的顺序）、中间（按 folderOrder）、更早（默认收起）。 */
export interface FolderSections {
  pinned: SidebarFolder[];
  recent: SidebarFolder[];
  older: SidebarFolder[];
}

/**
 * 把路径文件夹分成三段（2026-12-18 仓库所有者定）：pinnedKeys 里的排最前、按 pinnedKeys 的顺序；
 * 其余超过 OLDER_FOLDER_DAYS 天没有活动、没有在跑 / 等你确认的任务、也不含选中任务的进"更早"；空文件夹（新加的项目）留在中间。
 * 默认文件夹固定排第一，不属于任何一段；"更早"里的在 folderOrder 里的位置不变，有了活动就回到中间原来的位置。
 * 搜索时不分"更早"。
 */
export function sectionFolders(
  folders: readonly SidebarFolder[],
  pinnedKeys: readonly string[],
  now: number,
  selectedTaskId: TaskId | null,
  searching: boolean,
): FolderSections {
  const pinRankOf = new Map(pinnedKeys.map((key, index) => [key, index]));
  const sections: FolderSections = { pinned: [], recent: [], older: [] };
  for (const folder of folders) {
    if (folder.isDefault) continue;
    if (pinRankOf.has(folder.key)) sections.pinned.push(folder);
    else if (!searching && isOlderFolder(folder, now, selectedTaskId)) sections.older.push(folder);
    else sections.recent.push(folder);
  }
  sections.pinned.sort((a, b) => (pinRankOf.get(a.key) ?? 0) - (pinRankOf.get(b.key) ?? 0));
  return sections;
}

/** 文件夹最近一次活动看里面各行（任务的 lastActivityAt、会话文件的修改时间）里最新的。 */
function isOlderFolder(folder: SidebarFolder, now: number, selectedTaskId: TaskId | null): boolean {
  if (folder.items.length === 0) return false;
  const activity = folder.items.reduce((latest, item) => Math.max(latest, item.at), -Infinity);
  if (now - activity <= olderFolderMs) return false;
  return !folder.items.some((item) => pinnedItem(item, selectedTaskId));
}

/** 置顶 / 取消置顶一个文件夹：置顶的接在置顶段最后，取消的从列表里拿掉（回到 folderOrder 里原来的位置）。 */
export function togglePinnedFolder(pinned: readonly string[], key: string): string[] {
  return pinned.includes(key)
    ? pinned.filter((candidate) => candidate !== key)
    : [...pinned, key].slice(0, limits.folderOrderMax);
}

/** 选中的任务、正在跑或等你确认的任务：不能被"显示更多"或收起的分叉藏起来。 */
export function pinnedItem(item: SidebarItem, selectedTaskId: TaskId | null): boolean {
  return (
    item.kind === "task" &&
    (item.task.id === selectedTaskId ||
      item.task.status === "running" ||
      item.task.status === "starting" ||
      item.task.status === "needs_you" ||
      // 和 dotKind / 关闭守卫同一套：后台工作流在跑时，收起的分叉里也得留着这一行。
      (item.task.status !== "stopped" &&
        item.task.status !== "error" &&
        hasRunningWorkflow(item.task.workflows)))
  );
}

/** 一行下面的分叉：total = 全部后代行数，hidden = 因为收起没画出来的后代行数（展开着为 0）。 */
export interface ForkInfo {
  total: number;
  hidden: number;
}

/**
 * 收起分叉（issue #9，2026-11-09）：`collapsed` 里的行把它下面的整棵分叉藏起来；默认都展开。
 * 选中 / 在跑 / 等你确认的行（pinnedItem）照常显示，通往它的上级也显示（等于自动展开那一条路）；同一个收起行下面别的分叉照样藏着。
 * 返回要画的行（顺序不变）和每个有分叉的行的 ForkInfo；搜索时调用方传空集合。
 */
export function foldForks(
  items: readonly SidebarItem[],
  collapsed: ReadonlySet<string>,
  selectedTaskId: TaskId | null,
): { items: readonly SidebarItem[]; forks: ReadonlyMap<string, ForkInfo> } {
  const byKey = new Map(items.map((item) => [item.key, item]));
  const ancestors = (item: SidebarItem): SidebarItem[] => {
    const chain: SidebarItem[] = [];
    for (let up = item.parent === null ? undefined : byKey.get(item.parent); up !== undefined && !chain.includes(up);) {
      chain.push(up);
      up = up.parent === null ? undefined : byKey.get(up.parent);
    }
    return chain;
  };
  const chains = new Map(items.map((item) => [item, ancestors(item)]));
  const keep = new Set<SidebarItem>();
  for (const item of items) {
    if (!pinnedItem(item, selectedTaskId)) continue;
    keep.add(item);
    for (const up of chains.get(item) ?? []) keep.add(up);
  }
  const forks = new Map<string, ForkInfo>();
  const shown: SidebarItem[] = [];
  for (const item of items) {
    const chain = chains.get(item) ?? [];
    for (const up of chain) {
      const info = forks.get(up.key) ?? { total: 0, hidden: 0 };
      info.total += 1;
      forks.set(up.key, info);
    }
    const folded = chain.filter((up) => collapsed.has(up.key));
    if (folded.length === 0 || keep.has(item)) {
      shown.push(item);
      continue;
    }
    for (const up of folded) {
      const info = forks.get(up.key);
      if (info !== undefined) info.hidden += 1;
    }
  }
  return { items: collapsed.size === 0 ? items : shown, forks };
}

/** 一个列表最后画哪些行：先去掉收起的分叉（foldForks），再取前 limit 行（"显示更多"只数看得见的行）；limit 之后有需要露出的行时，上限抬到它为止。 */
export function visibleItems(
  items: readonly SidebarItem[],
  limit: number,
  selectedTaskId: TaskId | null,
  collapsed: ReadonlySet<string>,
): { shown: readonly SidebarItem[]; remaining: number; forks: ReadonlyMap<string, ForkInfo> } {
  const folded = foldForks(items, collapsed, selectedTaskId);
  let last = -1;
  folded.items.forEach((item, index) => {
    if (pinnedItem(item, selectedTaskId)) last = index;
  });
  const shown = folded.items.slice(0, Math.max(limit, last + 1));
  return { shown, remaining: folded.items.length - shown.length, forks: folded.forks };
}

/** 等你确认的任务，等得最久的在前。移出列表的文件夹（Project.hidden）里的不算：侧栏不画它们，"下一个" / Ctrl J 不会选中看不到的任务。 */
export function waitingTasks(
  tasks: readonly TaskState[],
  projects: readonly Pick<Project, "id" | "hidden">[],
  hidden: ReadonlySet<TaskId>,
): TaskState[] {
  const shown = new Set(projects.filter((project) => !project.hidden).map((project) => project.id));
  return tasks
    .filter((task) => task.status === "needs_you" && shown.has(task.projectId) && !hidden.has(task.id))
    .sort((a, b) => a.updatedAt - b.updatedAt);
}

/** 点"等你确认"条依次跳转：当前选中的就是等待任务时跳到它的下一个（循环），否则跳到最早的。 */
export function nextWaitingTask(waiting: readonly TaskState[], current: TaskId | null): TaskState | null {
  if (waiting.length === 0) return null;
  const at = waiting.findIndex((task) => task.id === current);
  return waiting[at === -1 ? 0 : (at + 1) % waiting.length] ?? null;
}

export type DotKind = "running" | "waiting" | "error" | "interrupted" | "unread" | "none";

/**
 * 状态点的形状：形状是第二信号（色盲友好）。只画要留意的状态；从没跑过、被停止的、看过的正常结束都不画（槽位留着让标题对齐）。
 * 不在前台时正常结束、还没点开看过（主进程的 `unread`）画一个 accent 小圆点（2026-11-11 仓库所有者定；看过的照旧不画）。
 */
export function dotKind(task: TaskState): DotKind {
  if (task.status === "needs_you") return "waiting";
  if (task.status === "error" || (task.status === "idle" && task.lastTurn?.status === "error")) return "error";
  if (
    task.status === "running" ||
    task.status === "starting" ||
    (task.status !== "stopped" && hasRunningWorkflow(task.workflows))
  )
    return "running";
  if (task.unread && task.lastTurn?.status === "completed") return "unread";
  return "none";
}

/**
 * 历史会话（还没挂在任务上）的状态点：没有进程，只看会话文件最后一条消息的状态（session-index 的口径，同 omp session-listing）。
 * 画"失败"和"中断"（轮次中途断掉：停在工具调用 / 长度上限上，可以继续）；正常答完、被用户停止、最后一条是用户消息、认不出的不画。
 */
export function sessionDotKind(session: Pick<SessionSummary, "lastTurn">): DotKind {
  switch (session.lastTurn) {
    case "error":
      return "error";
    case "interrupted":
      return "interrupted";
    default:
      return "none";
  }
}
