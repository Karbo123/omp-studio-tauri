// 防的失败：侧栏里任务跑到错的项目下、重名项目分不清、等你确认的任务跳转错乱、状态点形状不对，
// 以及命令面板搜不到中文任务或把斜杠命令当成搜索；四种视图（路径 / 语义 / 标签 / 最近）、展平和多选纯函数。
import { describe, expect, it } from "vitest";
import type {
  Project,
  ProjectId,
  SessionSummary,
  SidebarOrganize,
  TaskId,
  TaskState,
} from "../src/shared/ipc.ts";
import type { AvailableSlashCommand } from "../src/shared/omp-wire/rpc-wire.generated.ts";
import { fuzzyMatch } from "../src/shared/ui/fuzzy.ts";
import { buildSections, type CommandEntry } from "../src/shared/ui/palette-model.ts";
import {
  adoptNewFolders,
  buildArchived,
  buildPathFolders,
  buildRecentItems,
  buildSemanticFolders,
  buildTagsItems,
  canPinItems,
  collectSidebarItems,
  dotKind,
  flattenItems,
  foldForks,
  moveFolder,
  moveKeyInOrder,
  nextWaitingTask,
  OLDER_FOLDER_DAYS,
  orderKeyOfItem,
  pathOrderGroup,
  pinTarget,
  projectLabels,
  rangeKeys,
  sectionFolders,
  semanticOrderGroup,
  sessionDotKind,
  sessionIdForTask,
  sessionIdOfItem,
  sessionTitle,
  tagsOrderGroup,
  taskTitle,
  tagHueOffset,
  tagKey,
  toggleKey,
  togglePinnedFolder,
  usedTags,
  waitingTasks,
  visibleItems,
  type SidebarInput,
  type SidebarItem,
} from "../src/shared/ui/sidebar-model.ts";
import type { WorkflowRunView } from "../src/shared/workflows.ts";

const project = (id: string, path: string, name: string, hidden = false): Project => ({
  id: id as ProjectId,
  path,
  name,
  hidden,
});
const task = (id: string, projectId: string, patch: Partial<TaskState> = {}): TaskState =>
  ({
    id: id as TaskId,
    projectId: projectId as ProjectId,
    title: id,
    status: "idle",
    unread: false,
    lastTurn: null,
    createdAt: 1,
    updatedAt: 1,
    runningSubagents: 0,
    ...patch,
  }) as TaskState;
const past = (id: string, cwd: string, modifiedAt: number, patch: Partial<SessionSummary> = {}): SessionSummary => ({
  id,
  title: id,
  firstPrompt: null,
  lastTurn: null,
  cwd,
  projectId: null,
  modifiedAt,
  taskId: null,
  archived: false,
  parentId: null,
  pinned: false,
  ...patch,
});
const organize = (patch: Partial<SidebarOrganize> = {}): SidebarOrganize => ({
  folders: [],
  sessionFolders: {},
  tags: [],
  sessionTags: {},
  itemOrder: {},
  ...patch,
});
const ids = (items: readonly SidebarItem[]) => items.map((item) => item.key);
const depths = (items: readonly SidebarItem[]) => items.map((item) => [item.key, item.depth]);

describe("projectLabels", () => {
  it("重名项目带上级目录，不重名的保持原名；路径可含空格、中文和两种斜杠", () => {
    const labels = projectLabels([
      project("a", "E:\\工作 区\\app", "app"),
      project("b", "E:/个人/app", "app"),
      project("c", "E:\\other", "other"),
    ]);
    expect([labels.get("a" as ProjectId), labels.get("b" as ProjectId), labels.get("c" as ProjectId)]).toEqual([
      "工作 区/app",
      "个人/app",
      "other",
    ]);
  });
});

describe("等你确认", () => {
  const tasks = [
    task("a", "p", { status: "needs_you", updatedAt: 5 }),
    task("b", "p", { status: "needs_you", updatedAt: 2 }),
    task("c", "p", { status: "running" }),
  ];

  it("等得最久的在前；依次跳转并循环；当前不在等待列表时跳到最早的", () => {
    const waiting = waitingTasks(tasks, [{ id: "p" as ProjectId, hidden: false }], new Set());
    expect(waiting.map((x) => x.id)).toEqual(["b", "a"]);
    expect(nextWaitingTask(waiting, null)?.id).toBe("b");
    expect(nextWaitingTask(waiting, "b" as TaskId)?.id).toBe("a");
    expect(nextWaitingTask(waiting, "a" as TaskId)?.id).toBe("b");
    expect(nextWaitingTask(waiting, "c" as TaskId)?.id).toBe("b");
    expect(nextWaitingTask([], null)).toBeNull();
  });

  it("移出列表的文件夹里的任务不算在等你", () => {
    const others = [...tasks, task("d", "q", { status: "needs_you", updatedAt: 1 })];
    const projects = [
      { id: "p" as ProjectId, hidden: false },
      { id: "q" as ProjectId, hidden: true },
    ];
    expect(waitingTasks(others, projects, new Set()).map((x) => x.id)).toEqual(["b", "a"]);
  });
});

describe("dotKind", () => {
  it("等你 > 出错 > 进行中 > 跑完没看；看过的正常结束、被停止和从没跑过的不画", () => {
    expect(dotKind(task("t", "p", { status: "needs_you", unread: true }))).toBe("waiting");
    expect(dotKind(task("t", "p", { status: "error" }))).toBe("error");
    expect(dotKind(task("t", "p", { lastTurn: { status: "error", endedAt: 1 } }))).toBe("error");
    expect(dotKind(task("t", "p", { status: "running" }))).toBe("running");
    // 后台正常结束、还没点开看：绿点；又开始跑了就是进行中；看过（unread 清掉）不画。
    expect(dotKind(task("t", "p", { unread: true, lastTurn: { status: "completed", endedAt: 1 } }))).toBe("unread");
    expect(
      dotKind(task("t", "p", { status: "running", unread: true, lastTurn: { status: "completed", endedAt: 1 } })),
    ).toBe("running");
    expect(dotKind(task("t", "p", { lastTurn: { status: "completed", endedAt: 1 } }))).toBe("none");
    expect(dotKind(task("t", "p", { unread: true, lastTurn: { status: "aborted", endedAt: 1 } }))).toBe("none");
    expect(dotKind(task("t", "p", { lastTurn: { status: "aborted", endedAt: 1 } }))).toBe("none");
    expect(dotKind(task("t", "p"))).toBe("none");
    expect(dotKind(task("t", "p", { status: "stopped" }))).toBe("none");
  });
});

describe("sessionDotKind（历史会话行）", () => {
  it("失败 / 中断各一个形状；正常答完、被用户停止、最后是用户消息、认不出的不画", () => {
    expect(sessionDotKind({ lastTurn: "completed" })).toBe("none");
    expect(sessionDotKind({ lastTurn: "error" })).toBe("error");
    expect(sessionDotKind({ lastTurn: "interrupted" })).toBe("interrupted");
    expect(sessionDotKind({ lastTurn: "aborted" })).toBe("none");
    expect(sessionDotKind({ lastTurn: "pending" })).toBe("none");
    expect(sessionDotKind({ lastTurn: null })).toBe("none");
  });
});

describe("fuzzyMatch", () => {
  it("中文子串和英文大小写都能匹配，并给出高亮下标；多个词都要命中", () => {
    expect(fuzzyMatch("修复", "登录 修复 bug")?.indices).toEqual([3, 4]);
    expect(fuzzyMatch("LOGIN", "fix login bug")?.indices).toEqual([4, 5, 6, 7, 8]);
    expect(fuzzyMatch("fix bug", "fix login bug")).not.toBeNull();
    expect(fuzzyMatch("fix deploy", "fix login bug")).toBeNull();
  });

  it("连续命中比零散命中得分高；空查询匹配一切", () => {
    expect((fuzzyMatch("abc", "xx abc")?.score ?? 0) > (fuzzyMatch("abc", "a-b-c")?.score ?? 0)).toBe(true);
    expect(fuzzyMatch("  ", "anything")).toEqual({ score: 0, indices: [] });
  });
});

describe("buildSections", () => {
  const command = (id: string, label: string): CommandEntry => ({ id, label, run: () => {} });
  const session: SessionSummary = past("s1", "E:\\未加入 项目", 1, { title: "整理 日志" });
  const tasks = Array.from({ length: 7 }, (_, i) => task(`t${i}`, "p1", { title: `任务 ${i}`, updatedAt: i }));
  const base = {
    tasks,
    sessions: [session],
    commands: [command("settings", "设置"), command("archive", "归档当前任务")],
    projectLabel: () => "项目甲",
    taskTitle: (x: TaskState) => x.title,
    sessionTitle: (x: SessionSummary) => x.title ?? "",
    hasCurrentTask: true,
    slashCommands: [] as AvailableSlashCommand[],
  };

  it("空查询：最近 5 个任务（最近的在前）+ 全部命令", () => {
    const sections = buildSections({ ...base, query: "" });
    expect(sections.map((s) => s.id)).toEqual(["recent", "commands"]);
    expect(sections[0]?.rows.map((r) => r.title)).toEqual(["任务 6", "任务 5", "任务 4", "任务 3", "任务 2"]);
  });

  it("有查询：任务、历史会话（标终端来源）、命令各自分组，没有命中的分组不出现", () => {
    expect(buildSections({ ...base, query: "日志" }).map((s) => s.id)).toEqual(["sessions"]);
    expect(buildSections({ ...base, query: "任务" }).map((s) => s.id)).toEqual(["tasks", "commands"]);
    expect(buildSections({ ...base, query: "项目甲" })[0]?.rows).toHaveLength(7);
  });

  it("斜杠开头只给 omp 的斜杠命令：需要参数的先放进输入框，无参数或已写参数的直接发送；列表里没有时原样发送", () => {
    const slashCommands = [
      { name: "compact", source: "builtin" as const, description: "压缩上下文" },
      { name: "model", source: "builtin" as const, description: "选模型", input: { hint: "<模型>" } },
    ];
    const rows = (query: string, extra = {}) => buildSections({ ...base, slashCommands, query, ...extra })[0]?.rows;
    expect(rows("/comp")).toEqual([
      expect.objectContaining({ kind: "slash", text: "/compact", send: true, subtitle: "压缩上下文" }),
    ]);
    expect(rows("/model")).toEqual([expect.objectContaining({ text: "/model", send: false })]);
    expect(rows("/model gpt-5")).toEqual([expect.objectContaining({ text: "/model gpt-5", send: true })]);
    expect(rows("/zzz")).toEqual([expect.objectContaining({ text: "/zzz", send: true })]);
    expect(rows("/", {})?.length).toBe(2);
    expect(buildSections({ ...base, slashCommands, query: "/compact", hasCurrentTask: false })).toEqual([]);
    expect(buildSections({ ...base, query: "zzzz" })).toEqual([]);
  });
});

describe("路径视图（buildPathFolders）", () => {
  const projects = [project("p1", "C:\\work\\app", "app"), project("p2", "C:\\work\\empty", "empty")];
  const input = (patch: Partial<SidebarInput> = {}): SidebarInput => ({
    projects,
    tasks: [],
    sessions: [],
    hidden: new Set(),
    query: "",
    ...patch,
  });

  it("同一文件夹的任务和会话合进一个文件夹（路径写法不同也归一），按最近活动混排", () => {
    const folders = buildPathFolders(
      input({
        tasks: [task("t-old", "p1", { updatedAt: 10 }), task("t-new", "p1", { updatedAt: 50 })],
        sessions: [past("s-mid", "c:/work/app/", 30), past("s-new", "C:\\work\\APP", 70)],
      }),
    );
    expect(folders.map((folder) => [folder.label, folder.project?.id ?? null, folder.isDefault, ids(folder.items)])).toEqual([
      ["app", "p1", false, ["session:s-new", "task:t-new", "session:s-mid", "task:t-old"]],
      ["empty", "p2", false, []],
    ]);
  });

  it("默认文件夹固定排第一、标 isDefault；混排它的任务和会话，无会话也显示，搜索无匹配则隐藏", () => {
    const chats = project("pc", "C:\\Users\\me\\omp-studio\\chats", "chats");
    const base = input({
      projects: [...projects, chats],
      tasks: [task("t", "p1", { updatedAt: 40 }), task("c", "pc", { updatedAt: 10 })],
      sessions: [
        past("a", "E:/other/lib", 90),
        past("s-old", "c:/users/me/omp-studio/chats/", 5, { title: "旧会话" }),
      ],
      defaultCwd: "C:/Users/me/omp-studio/chats",
    });
    const folders = buildPathFolders(base);
    expect(folders.map((folder) => [folder.label, folder.isDefault])).toEqual([
      ["chats", true],
      ["lib", false],
      ["app", false],
      ["empty", false],
    ]);
    expect(ids(folders[0]!.items)).toEqual(["task:c", "session:s-old"]);
    expect(folders[0]!.project?.id).toBe("pc");
    // 搜索命中默认文件夹：其他没有匹配行的文件夹隐藏。
    expect(ids(buildPathFolders({ ...base, query: "旧" })[0]!.items)).toEqual(["session:s-old"]);
    expect(buildPathFolders({ ...base, query: "旧" }).map((folder) => folder.label)).toEqual(["chats"]);
    // 搜索只命中别的文件夹：默认文件夹隐藏（搜索只匹配标题，不匹配文件夹名）。
    expect(buildPathFolders({ ...base, query: "a" }).map((folder) => folder.label)).toEqual(["lib"]);
    // 默认文件夹没有任何行（不搜索）也显示。
    const empty = buildPathFolders({
      ...base,
      tasks: [],
      sessions: [past("a", "E:/other/lib", 90)],
    });
    expect(empty[0]?.isDefault).toBe(true);
    expect(empty[0]?.items).toEqual([]);
  });

  it("只在历史里出现的 cwd 单独成文件夹（project 为 null）；文件夹按最新的一行排序，没有行的项目排最后", () => {
    const folders = buildPathFolders(
      input({
        tasks: [task("t", "p1", { updatedAt: 40 })],
        sessions: [past("a", "E:/other/lib", 90), past("b", "E:/other/lib", 20)],
      }),
    );
    expect(folders.map((folder) => [folder.label, folder.project === null, ids(folder.items)])).toEqual([
      ["lib", true, ["session:a", "session:b"]],
      ["app", false, ["task:t"]],
      ["empty", false, []],
    ]);
    expect(folders[0]?.cwd).toBe("E:/other/lib");
  });

  it("omp 置顶的行排在最前；文件夹本身不因为有置顶行而往前排", () => {
    const tasks = [task("old", "p1", { updatedAt: 5 }), task("new", "p1", { updatedAt: 80 })];
    const sessions = [
      past("s-old", "C:\\work\\app", 5, { taskId: "old" as TaskId, pinned: true }),
      past("lib", "E:/other/lib", 90),
    ];
    const folders = buildPathFolders(input({ tasks, sessions }));
    expect(folders.map((folder) => [folder.label, ids(folder.items)])).toEqual([
      ["lib", ["session:lib"]],
      ["app", ["task:old", "task:new"]],
      ["empty", []],
    ]);
    expect(folders[1]!.items[0]!.pinned).toBe(true);
  });

  it("文件夹按存下的顺序排，最近活动不挪它们；没记下的新文件夹排在最前；默认文件夹不写进顺序", () => {
    const chats = project("pc", "C:\\Users\\me\\omp-studio\\chats", "chats");
    const base = input({
      projects: [...projects, chats],
      tasks: [task("t", "p1", { updatedAt: 99 }), task("c", "pc", { updatedAt: 1 })],
      sessions: [past("lib", "E:/other/lib", 90), past("new", "D:/fresh", 10)],
      defaultCwd: "C:/Users/me/omp-studio/chats",
    });
    const folderOrder = ["c:/work/empty", "e:/other/lib", "c:/work/app"];
    expect(buildPathFolders({ ...base, folderOrder }).map((f) => f.label)).toEqual(["chats", "fresh", "empty", "lib", "app"]);
    // app 刚跑完一轮（最新）也不往前挪。
    const busier = { ...base, folderOrder, tasks: [task("t", "p1", { updatedAt: 500 }), task("c", "pc")] };
    expect(buildPathFolders(busier).map((f) => f.label)).toEqual(["chats", "fresh", "empty", "lib", "app"]);
  });

  it("新文件夹记进顺序的最前面（不含默认文件夹）；拖动只重排显示着的非默认文件夹，藏着的留在原位", () => {
    const chats = project("pc", "C:\\Users\\me\\omp-studio\\chats", "chats");
    const defaultCwd = "C:/Users/me/omp-studio/chats";
    const shown = buildPathFolders(
      input({
        projects: [...projects, chats],
        sessions: [past("lib", "E:/other/lib", 90), past("new", "D:/fresh", 10), past("c", "c:/users/me/omp-studio/chats", 5)],
        folderOrder: ["e:/other/lib", "c:/gone", "c:/work/app", "c:/work/empty"],
        defaultCwd,
      }),
    );
    expect(shown.map((f) => f.key)).toEqual(["c:/users/me/omp-studio/chats", "d:/fresh", "e:/other/lib", "c:/work/app", "c:/work/empty"]);
    const stored = ["e:/other/lib", "c:/gone", "c:/work/app", "c:/work/empty"];
    const adopted = adoptNewFolders(stored, shown);
    expect(adopted).toEqual(["d:/fresh", ...stored]);
    expect(adoptNewFolders(adopted!, shown)).toBeNull();
    // 把 empty 拖到最前；c:/gone 没显示，留在原来的位置；默认文件夹不算可移动项。
    expect(moveFolder(adopted!, shown, "c:/work/empty", 0)).toEqual([
      "c:/work/empty",
      "d:/fresh",
      "c:/gone",
      "e:/other/lib",
      "c:/work/app",
    ]);
    expect(moveFolder(adopted!, shown, "c:/users/me/omp-studio/chats", 0)).toEqual(adopted);
  });

  describe("置顶和更早（sectionFolders）", () => {
    const day = 24 * 60 * 60 * 1000;
    const now = 100 * day;
    const stale = now - (OLDER_FOLDER_DAYS + 1) * day;
    const sectionProjects = [
      project("pa", "C:\\a", "a"),
      project("pb", "C:\\b", "b"),
      project("pc", "C:\\c", "c"),
      project("pd", "C:\\d", "d"),
      project("pchats", "C:\\chats", "chats"),
    ];
    const folderOrder = ["c:/a", "c:/b", "c:/c", "c:/d"];
    const build = (tasks: TaskState[], patch: Partial<SidebarInput> = {}) =>
      buildPathFolders(
        input({
          projects: sectionProjects,
          tasks,
          folderOrder,
          defaultCwd: "C:/chats",
          ...patch,
        }),
      );
    const keys = (folders: readonly { key: string }[]) => folders.map((folder) => folder.key);
    const staleTasks = (patch: Record<string, Partial<TaskState>> = {}) => [
      task("ta", "pa", { updatedAt: stale, ...patch["ta"] }),
      task("tb", "pb", { updatedAt: now - day, ...patch["tb"] }),
      task("tc", "pc", { updatedAt: stale, ...patch["tc"] }),
    ];

    it("置顶的按置顶顺序排最前；超过 14 天没动的进更早，空文件夹留在中间；默认文件夹不进任何一段", () => {
      const sections = sectionFolders(build(staleTasks()), ["c:/c", "c:/b"], now, null, false);
      expect(keys(sections.pinned)).toEqual(["c:/c", "c:/b"]);
      expect(keys(sections.recent)).toEqual(["c:/d"]);
      expect(keys(sections.older)).toEqual(["c:/a"]);
      const withDefaultPinned = sectionFolders(
        build(staleTasks()),
        ["c:/chats", "c:/c"],
        now,
        null,
        false,
      );
      expect(keys(withDefaultPinned.pinned)).toEqual(["c:/c"]);
      expect(keys(withDefaultPinned.recent)).toEqual(["c:/b", "c:/d"]);
      expect(keys(withDefaultPinned.older)).toEqual(["c:/a"]);
    });

    it("有在跑 / 等你确认的任务、或含选中任务的旧文件夹不进更早；搜索时不分更早", () => {
      const busy = staleTasks({ ta: { status: "running" }, tc: { status: "needs_you" } });
      expect(keys(sectionFolders(build(busy), [], now, null, false).older)).toEqual([]);
      const folders = build(staleTasks());
      expect(keys(sectionFolders(folders, [], now, null, false).older)).toEqual(["c:/a", "c:/c"]);
      expect(keys(sectionFolders(folders, [], now, "tc" as TaskId, false).older)).toEqual(["c:/a"]);
      const searching = sectionFolders(folders, [], now, null, true);
      expect(keys(searching.recent)).toEqual(folderOrder);
      expect(searching.older).toEqual([]);
    });

    it("更早里的有了活动回到中间原来的位置；中间拖动不挪更早里的存储位置", () => {
      const before = sectionFolders(build(staleTasks()), [], now, null, false);
      expect(keys(before.recent)).toEqual(["c:/b", "c:/d"]);
      // 把 d 拖到中间最前：a、c 在存储里原地不动。
      const order = moveFolder(folderOrder, before.recent, "c:/d", 0);
      expect(order).toEqual(["c:/a", "c:/d", "c:/c", "c:/b"]);
      const after = sectionFolders(
        build(staleTasks({ ta: { updatedAt: now } }), { folderOrder: order }),
        [],
        now,
        null,
        false,
      );
      expect(keys(after.recent)).toEqual(["c:/a", "c:/d", "c:/b"]);
      expect(keys(after.older)).toEqual(["c:/c"]);
    });

    it("置顶接在置顶段最后，取消置顶拿掉；置顶段里拖动只改置顶顺序，移出列表的留在原位", () => {
      const pinned = togglePinnedFolder(togglePinnedFolder([], "c:/a"), "c:/b");
      expect(pinned).toEqual(["c:/a", "c:/b"]);
      expect(togglePinnedFolder(pinned, "c:/a")).toEqual(["c:/b"]);
      const stored = ["c:/gone", ...pinned];
      const sections = sectionFolders(build(staleTasks()), stored, now, null, false);
      expect(moveFolder(stored, sections.pinned, "c:/b", 0)).toEqual(["c:/gone", "c:/b", "c:/a"]);
      // 超过上限时丢弃末尾。
      const full = Array.from({ length: 500 }, (_, index) => `k${index}`);
      expect(togglePinnedFolder(full, "overflow")).toEqual(full);
    });
  });

  it("文件夹重名时标签带上级目录；归档的任务、已挂任务的会话、指向未知项目的任务都不出现", () => {
    const folders = buildPathFolders(
      input({
        projects: [project("p1", "C:/one/src", "src")],
        tasks: [task("hid", "p1"), task("ghost", "nope")],
        sessions: [past("y", "C:/two/src", 1), past("attached", "C:/one/src", 9, { taskId: "t" as TaskId })],
        hidden: new Set(["hid" as TaskId]),
      }),
    );
    expect(folders.map((folder) => [folder.label, ids(folder.items)])).toEqual([
      ["two/src", ["session:y"]],
      ["one/src", []],
    ]);
  });

  it("搜索同时过滤任务和会话（标题里的图标字形不参与匹配），没有匹配行的文件夹（含空项目）不显示", () => {
    const query = "数据";
    const sessions = [past("s1", "E:/x", 5, { title: "\ue5fa 数据迁移" }), past("s2", "E:/x", 4, { title: "别的" })];
    const tasks = [task("t1", "p1", { title: "重构数据层" }), task("t2", "p1", { title: "文档" })];
    expect(buildPathFolders(input({ tasks, sessions, query })).map((f) => [f.label, ids(f.items)])).toEqual([
      ["x", ["session:s1"]],
      ["app", ["task:t1"]],
    ]);
  });

  it("标题去掉私用区图标字形；去完为空时会话退回第一条消息", () => {
    expect(sessionTitle(past("a", "E:/x", 1, { title: "\ue5fa\u{f0001} 修复 bug" }))).toBe("修复 bug");
    expect(sessionTitle(past("b", "E:/x", 1, { title: "\ue5fa", firstPrompt: "你好" }))).toBe("你好");
    expect(sessionTitle(past("c", "E:/x", 1, { title: null, firstPrompt: null }))).toBeNull();
    expect(taskTitle({ title: " \ue000 任务 " })).toBe("任务");
  });

  it("移出列表的项目：它的任务和同一目录（路径写法不同也算）的历史会话都不列，文件夹也不出现；别的文件夹不受影响", () => {
    const base = input({
      projects: [project("p1", "C:\\work\\app", "app", true), project("p2", "C:\\work\\lib", "lib")],
      tasks: [task("running", "p1", { status: "running", updatedAt: 9 }), task("t2", "p2", { updatedAt: 3 })],
      sessions: [past("s-app", "c:/work/APP/", 8), past("s-lib", "C:\\work\\lib", 7)],
    });
    expect(buildPathFolders(base).map((f) => [f.label, ids(f.items)])).toEqual([["lib", ["session:s-lib", "task:t2"]]]);
    // 默认文件夹指向被移出列表的项目目录：不列它的行（没有默认文件夹组以外的入口）。
    expect(buildPathFolders({ ...base, defaultCwd: "C:/work/app" }).map((f) => [f.label, ids(f.items)])).toEqual([
      ["app", []],
      ["lib", ["session:s-lib", "task:t2"]],
    ]);
  });

  it("归档的会话不出现在路径列表，只在归档视图里；撤销期隐藏的历史会话不列", () => {
    const sessions = [
      past("live", "E:/x", 5),
      past("arch-old", "E:/x", 1, { archived: true, title: "旧的 数据" }),
      past("arch-new", "E:/y", 9, { archived: true, title: "新的" }),
    ];
    expect(buildPathFolders(input({ sessions, defaultCwd: "E:/x" }))[0]?.items.map((i) => i.key)).toEqual(["session:live"]);
    expect(buildPathFolders(input({ sessions })).flatMap((f) => ids(f.items))).toEqual(["session:live"]);
    expect(ids(buildArchived({ sessions, query: "" }))).toEqual(["session:arch-new", "session:arch-old"]);
    expect(ids(buildArchived({ sessions, query: "数据" }))).toEqual(["session:arch-old"]);
    expect(
      buildPathFolders(input({ sessions, defaultCwd: "E:/x", hiddenSessions: new Set(["live"]) }))[0]?.items,
    ).toEqual([]);
  });

  it("分叉缩进在原会话后面（原会话是任务行或历史行都行），一组按组里最新的一行排位、兄弟也按各自一组最新的；原会话不在列表里就照常顶层", () => {
    const tasks = [task("root", "p1", { updatedAt: 10 }), task("fork-task", "p1", { updatedAt: 80 })];
    const sessions = [
      // 挂在任务上的会话不单列，只提供任务行的会话 id 和父会话。
      past("s-root", "C:\\work\\app", 10, { taskId: "root" as TaskId }),
      past("s-fork-task", "C:\\work\\app", 80, { taskId: "fork-task" as TaskId, parentId: "s-root" }),
      past("fork-a", "C:\\work\\app", 50, { parentId: "s-root" }),
      past("grand", "C:\\work\\app", 90, { parentId: "fork-a" }),
      past("orphan", "C:\\work\\app", 40, { parentId: "missing" }),
    ];
    // root 自己最旧（10），但它下面的 grand（90）最新：整组排在 orphan（40）前面；fork-a 一组（90）排在 fork-task（80）前面。
    const expected = [
      ["task:root", 0],
      ["session:fork-a", 1],
      ["session:grand", 2],
      ["task:fork-task", 1],
      ["session:orphan", 0],
    ];
    const app = "C:/work/app";
    const path = buildPathFolders(input({ tasks, sessions, defaultCwd: app }));
    expect(path[0]?.isDefault).toBe(true);
    expect(depths(path[0]!.items)).toEqual(expected);
    // 原会话被搜索过滤掉：分叉回到顶层。
    expect(depths(buildPathFolders(input({ tasks, sessions, query: "fork-a", defaultCwd: app }))[0]!.items)).toEqual([
      ["session:fork-a", 0],
    ]);
  });

  it("父子成环（会话文件被手改过）时每行仍只出现一次，不死循环", () => {
    const sessions = [past("a", "E:/x", 2, { parentId: "b" }), past("b", "E:/x", 1, { parentId: "a" })];
    expect(ids(buildPathFolders(input({ sessions, defaultCwd: "E:/x" }))[0]!.items).sort()).toEqual(["session:a", "session:b"]);
  });

  it("一直在用的分叉不被旧的原会话拖到后面：整组排在中间那些会话前面", () => {
    const sessions = [
      past("old", "E:/x", 1),
      ...Array.from({ length: 5 }, (_, i) => past(`mid${i}`, "E:/x", 2 + i)),
      past("fork", "E:/x", 100, { parentId: "old" }),
    ];
    expect(ids(buildPathFolders(input({ sessions, defaultCwd: "E:/x" }))[0]!.items).slice(0, 3)).toEqual([
      "session:old",
      "session:fork",
      "session:mid4",
    ]);
  });

  it("里面只剩归档会话的项目（归档一条历史会话时目录被加成项目）不列空文件夹；新打开的空项目照常列", () => {
    const notes = project("pn", "E:\\notes", "notes");
    const sessions = [past("gone", "e:/notes/", 3, { archived: true })];
    expect(buildPathFolders(input({ projects: [notes, ...projects], sessions })).map((f) => f.label)).toEqual([
      "app",
      "empty",
    ]);
    expect(buildPathFolders(input({ projects: [notes, ...projects], sessions: [] })).map((f) => f.label)).toEqual([
      "notes",
      "app",
      "empty",
    ]);
  });
});

describe("展平（flattenItems / flatten 选项）", () => {
  const tasks = [task("root", "p1", { updatedAt: 10 }), task("fork-task", "p1", { updatedAt: 80 })];
  const sessions = [
    past("s-root", "C:\\work\\app", 10, { taskId: "root" as TaskId }),
    past("s-fork-task", "C:\\work\\app", 80, { taskId: "fork-task" as TaskId, parentId: "s-root" }),
    past("fork-a", "C:\\work\\app", 50, { parentId: "s-root" }),
    past("grand", "C:\\work\\app", 90, { parentId: "fork-a" }),
    past("orphan", "C:\\work\\app", 40),
    past("pinned", "C:\\work\\app", 1, { pinned: true }),
  ];
  const base: SidebarInput = {
    projects: [project("p1", "C:\\work\\app", "app")],
    tasks,
    sessions,
    hidden: new Set(),
    query: "",
    defaultCwd: "C:\\work\\app",
  };

  it("flattenItems 按置顶优先、最近活动排序并把 depth/parent 清零", () => {
    const nested = buildPathFolders(base)[0]!.items;
    const flat = flattenItems(nested);
    expect(ids(flat)).toEqual(["session:pinned", "session:grand", "task:fork-task", "session:fork-a", "session:orphan", "task:root"]);
    expect(flat.every((item) => item.depth === 0 && item.parent === null)).toBe(true);
  });

  it("路径视图 flatten 开启后 fork 行全部同级；关闭时恢复缩进", () => {
    const flat = buildPathFolders({ ...base, flatten: true })[0]!.items;
    expect(flat.every((item) => item.depth === 0 && item.parent === null)).toBe(true);
    expect(depths(flat)).toEqual([
      ["session:pinned", 0],
      ["session:grand", 0],
      ["task:fork-task", 0],
      ["session:fork-a", 0],
      ["session:orphan", 0],
      ["task:root", 0],
    ]);
    const nested = buildPathFolders({ ...base, flatten: false })[0]!.items;
    expect(nested.some((item) => item.depth > 0)).toBe(true);
  });

  it("最近视图全部平铺：置顶优先、最近活动顺序、depth 0", () => {
    const recent = buildRecentItems(base);
    expect(ids(recent)).toEqual(["session:pinned", "session:grand", "task:fork-task", "session:fork-a", "session:orphan", "task:root"]);
    expect(recent.every((item) => item.depth === 0 && item.parent === null)).toBe(true);
  });
});

describe("语义视图（buildSemanticFolders）", () => {
  const projects = [project("p1", "C:\\work\\app", "app")];
  const folders = [
    { id: "f1", name: "工作", parentId: null },
    { id: "f2", name: "子", parentId: "f1" },
    { id: "f3", name: "空", parentId: null },
  ];
  const sessions = [
    past("s-root", "C:\\work\\app", 10, { taskId: "root" as TaskId }),
    past("s-fork", "C:\\work\\app", 80, { taskId: "fork-task" as TaskId, parentId: "s-root" }),
    past("a", "C:\\work\\app", 30),
    past("b", "C:\\work\\app", 40),
    past("c", "E:/other", 50),
  ];
  const tasks = [task("root", "p1", { updatedAt: 10 }), task("fork-task", "p1", { updatedAt: 80 })];
  const makeOrganize = (patch: Partial<SidebarOrganize> = {}) =>
    organize({
      folders,
      sessionFolders: { "s-root": "f1", "s-fork": "f2", a: "f2", b: "missing", c: "f1" },
      ...patch,
    });
  const base: SidebarInput = { projects, tasks, sessions, hidden: new Set(), query: "" };
  const view = (input: Partial<SidebarInput> = {}, org = makeOrganize(), flatten = false) =>
    buildSemanticFolders({ ...base, ...input }, org, sessions, flatten);

  it("嵌套树按创建顺序、depth 正确，会话按归属进文件夹，任务经它挂的会话归属；空文件夹保留", () => {
    const tree = view();
    expect(tree.folders.map((f) => [f.name, f.depth, f.folders.map((c) => c.name)])).toEqual([
      ["工作", 0, ["子"]],
      ["空", 0, []],
    ]);
    expect(ids(tree.folders[0]!.items)).toEqual(["session:c", "task:root"]);
    expect(ids(tree.folders[0]!.folders[0]!.items)).toEqual(["task:fork-task", "session:a"]);
    expect(tree.folders[0]!.folders[0]!.depth).toBe(1);
    expect(tree.folders[1]!.items).toEqual([]);
  });

  it("未知归属 / 指向不存在文件夹的会话落入未分类；没有归属的也进未分类", () => {
    const tree = view({}, makeOrganize({ sessionFolders: { "s-root": "f1", a: "nope" } }));
    // s-root → f1（root 任务在 f1）；a 指向不存在的文件夹、b/c/s-fork 没有归属，都进未分类。
    expect(ids(tree.folders[0]!.items)).toEqual(["task:root"]);
    expect(ids(tree.unclassified)).toEqual(["task:fork-task", "session:c", "session:b", "session:a"]);
  });

  it("文件夹成环时整支成环文件夹的归属落入未分类，不出现死循环", () => {
    const cyclic = organize({
      folders: [
        { id: "x", name: "甲", parentId: "y" },
        { id: "y", name: "乙", parentId: "x" },
      ],
      sessionFolders: { a: "x" },
    });
    const tree = view({}, cyclic);
    expect(tree.folders).toEqual([]);
    expect(ids(tree.unclassified)).toContain("session:a");
  });

  it("分叉缩进只在同一文件夹里生效；跨文件夹的父子不缩进", () => {
    const same = makeOrganize({ sessionFolders: { "s-root": "f1", "s-fork": "f1" } });
    const work = view({}, same, false).folders[0]!;
    // root（任务行）和 fork-task（挂在 s-fork 上）都在 f1：fork-task 缩进在 root 下面，组里 root 在前。
    expect(depths(work.items)).toEqual([
      ["task:root", 0],
      ["task:fork-task", 1],
    ]);
    // s-root 在 f1、s-fork 在空文件夹 f3：父会话不在同一文件夹，fork-task 在 f3 里照常顶层。
    const cross = makeOrganize({ sessionFolders: { "s-root": "f1", "s-fork": "f3", a: "f3" } });
    const tree = view({}, cross, false);
    expect(ids(tree.folders[0]!.items)).toEqual(["task:root"]);
    expect(tree.folders[1]!.items.every((item) => item.depth === 0 && item.parent === null)).toBe(true);
    expect(ids(tree.folders[1]!.items)).toContain("task:fork-task");
  });

  it("flatten 开启后文件夹内平铺（depth 0）", () => {
    const org = makeOrganize({ sessionFolders: { "s-root": "f1", "s-fork": "f1", a: "f3" } });
    const tree = view({}, org, true);
    expect(tree.folders[0]!.items.every((item) => item.depth === 0 && item.parent === null)).toBe(true);
  });

  it("搜索时剪掉整棵无匹配的分支；未分类也只剩匹配行", () => {
    const org = makeOrganize({ sessionFolders: { "s-root": "f1", a: "f2", b: "missing" } });
    const tree = view({ query: "b" }, org);
    expect(tree.folders).toEqual([]);
    expect(ids(tree.unclassified)).toEqual(["session:b"]);
    const tree2 = view({ query: "a" }, org);
    expect(tree2.folders.map((f) => f.name)).toEqual(["工作"]);
    expect(tree2.folders[0]!.folders.map((f) => f.name)).toEqual(["子"]);
  });
});

describe("标签视图（buildTagsItems / usedTags）", () => {
  const projects = [project("p1", "C:\\work\\app", "app")];
  const sessions = [
    past("s1", "C:\\work\\app", 10),
    past("s2", "C:\\work\\app", 20),
    past("s3", "C:\\work\\app", 30, { pinned: true }),
    past("s4", "C:\\work\\app", 40, { parentId: "s3" }),
    past("s5", "C:\\work\\app", 50, { taskId: "t" as TaskId }),
  ];
  const tasks = [task("t", "p1", { updatedAt: 50 })];
  const org = organize({
    tags: ["工作", "Bug", "Unused"],
    sessionTags: { s1: ["工作", "Bug"], s2: ["工作"], s3: ["BUG"], s4: ["bug"], s5: ["工作"] },
  });
  const base: SidebarInput = { projects, tasks, sessions, hidden: new Set(), query: "" };
  const items = (selected: readonly string[], flatten = false) => buildTagsItems(base, org, selected, sessions, flatten);

  it("单标签筛选、选中两个标签取交集、未选返回全部", () => {
    expect(ids(items(["工作"]))).toEqual(["task:t", "session:s2", "session:s1"]);
    expect(ids(items(["工作", "bug"]))).toEqual(["session:s1"]);
    expect(ids(items([])).sort()).toEqual(["session:s1", "session:s2", "session:s3", "session:s4", "task:t"].sort());
  });

  it("标签匹配忽略大小写与前后空白 / #（规范化）", () => {
    expect(tagKey("  #BUG ")).toBe("bug");
    expect(ids(items(["  #bug "]))).toEqual(["session:s3", "session:s4", "session:s1"]);
    expect(ids(items(["unused"]))).toEqual([]);
  });

  it("tagHueOffset 只由规范化内容决定，落在主题邻近色范围 ±60°", () => {
    for (const tag of ["工作", "Bug", "Alpha Tag", "Long Tag One", "Long Tag Two"]) {
      const offset = tagHueOffset(tag);
      expect(Number.isInteger(offset)).toBe(true);
      expect(offset).toBeGreaterThanOrEqual(-60);
      expect(offset).toBeLessThanOrEqual(60);
      expect(tagHueOffset(`  #${tag.toUpperCase()} `)).toBe(offset);
    }
    expect(tagHueOffset("Alpha Tag")).not.toBe(tagHueOffset("Long Tag One"));
  });

  it("置顶优先、最近活动排序；flatten 开启时平铺（默认也平铺当没有分叉时）", () => {
    expect(ids(items(["bug"], true))).toEqual(["session:s3", "session:s4", "session:s1"]);
    const nested = items(["bug"], false);
    // s3 置顶排最前；s4 是 s3 的分叉（在同一结果里）缩进在下面；s1 最后。
    expect(depths(nested)).toEqual([
      ["session:s3", 0],
      ["session:s4", 1],
      ["session:s1", 0],
    ]);
  });

  it("usedTags 只列当前 universe 里至少被一个会话用到的标签，保持字典顺序", () => {
    expect(usedTags(base, org, sessions)).toEqual(["工作", "Bug"]);
    expect(usedTags({ ...base, query: "s2" }, org, sessions)).toEqual(["工作"]);
    expect(usedTags({ ...base, query: "不存在" }, org, sessions)).toEqual([]);
  });
});

describe("手动行顺序（itemOrder）", () => {
  it("路径文件夹按手动顺序排列；没记录的组照旧按最近活动", () => {
    const app = "C:\\work\\app";
    const sessions = [
      past("s1", app, 1),
      past("s2", app, 2),
      past("s3", app, 3),
    ];
    const base = {
      projects: [project("p1", app, "app")],
      tasks: [],
      sessions,
      hidden: new Set<TaskId>(),
      query: "",
      defaultCwd: app,
    };
    expect(ids(buildPathFolders(base)[0]!.items)).toEqual(["session:s3", "session:s2", "session:s1"]);
    const ordered = buildPathFolders({
      ...base,
      itemOrder: { [pathOrderGroup("c:/work/app")]: ["sid:s1", "sid:s3", "sid:s2"] },
    });
    expect(ids(ordered[0]!.items)).toEqual(["session:s1", "session:s3", "session:s2"]);
  });

  it("语义文件夹内按手动顺序排列（含展平 / 未分类组）", () => {
    const app = "C:\\work\\app";
    const sessions = [past("s1", app, 1), past("s2", app, 2), past("s3", app, 3)];
    const org = organize({
      folders: [{ id: "f1", name: "工作", parentId: null }],
      sessionFolders: { s1: "f1", s2: "f1", s3: "f1" },
      itemOrder: { [semanticOrderGroup("f1")]: ["sid:s3", "sid:s1", "sid:s2"] },
    });
    const tree = buildSemanticFolders(
      { projects: [], tasks: [], sessions, hidden: new Set<TaskId>(), query: "" },
      org,
      sessions,
      false,
    );
    expect(ids(tree.folders[0]!.items)).toEqual(["session:s3", "session:s1", "session:s2"]);
  });

  it("标签视图按手动顺序排列，筛选后保留相对顺序", () => {
    const app = "C:\\work\\app";
    const sessions = [past("s1", app, 1), past("s2", app, 2), past("s3", app, 3)];
    const org = organize({
      tags: ["A", "B"],
      sessionTags: { s1: ["A", "B"], s2: ["A", "B"], s3: ["A"] },
      itemOrder: { [tagsOrderGroup]: ["sid:s2", "sid:s3", "sid:s1"] },
    });
    const input: SidebarInput = { projects: [], tasks: [], sessions, hidden: new Set<TaskId>(), query: "" };
    expect(ids(buildTagsItems(input, org, [], sessions, false))).toEqual([
      "session:s2",
      "session:s3",
      "session:s1",
    ]);
    expect(ids(buildTagsItems(input, org, ["A"], sessions, false))).toEqual([
      "session:s2",
      "session:s3",
      "session:s1",
    ]);
    expect(ids(buildTagsItems(input, org, ["B"], sessions, false))).toEqual([
      "session:s2",
      "session:s1",
    ]);
  });

  it("行 key：有会话用 sid，没会话的任务用 tid；moveKeyInOrder 只移动目标相对位置", () => {
    const t1 = task("t1", "p1");
    const byTask = new Map<TaskId, SessionSummary>([
      ["t1" as TaskId, past("s1", "C:\\app", 1, { taskId: "t1" as TaskId })],
    ]);
    const itemWithSession: SidebarItem = {
      kind: "task",
      key: "task:t1",
      at: 1,
      depth: 0,
      parent: null,
      pinned: false,
      task: t1,
    };
    const itemWithout: SidebarItem = {
      kind: "task",
      key: "task:t2",
      at: 1,
      depth: 0,
      parent: null,
      pinned: false,
      task: task("t2", "p1"),
    };
    expect(orderKeyOfItem(itemWithSession, byTask)).toBe("sid:s1");
    expect(orderKeyOfItem(itemWithout, byTask)).toBe("tid:t2");
    expect(moveKeyInOrder(["a", "b", "c"], "c", "a", "before")).toEqual(["c", "a", "b"]);
    expect(moveKeyInOrder(["a", "b", "c"], "a", "c", "after")).toEqual(["b", "c", "a"]);
    expect(moveKeyInOrder(["a", "b"], "a", "missing", "before")).toEqual(["a", "b"]);
  });
});

describe("行 → 会话 id", () => {
  const sessions = [
    past("s-task", "E:/x", 1, { taskId: "t" as TaskId }),
    past("s-history", "E:/x", 2),
  ];
  const byTask = new Map([[("t" as TaskId), sessions[0]!]]);
  const taskItem = (id: string): SidebarItem => ({
    kind: "task",
    key: `task:${id}`,
    at: 1,
    depth: 0,
    parent: null,
    pinned: false,
    task: task(id, "p", { updatedAt: 1 }),
  });
  const sessionItem = (id: string): SidebarItem => ({
    kind: "session",
    key: `session:${id}`,
    at: 1,
    depth: 0,
    parent: null,
    pinned: false,
    session: sessions.find((s) => s.id === id)!,
  });

  it("任务映射到挂在上面的 SessionSummary.id；没有会话为 null；历史会话用自身 id", () => {
    expect(sessionIdForTask(sessions, "t" as TaskId)).toBe("s-task");
    expect(sessionIdForTask(sessions, "none" as TaskId)).toBeNull();
    expect(sessionIdOfItem(taskItem("t"), byTask)).toBe("s-task");
    expect(sessionIdOfItem(taskItem("none"), byTask)).toBeNull();
    expect(sessionIdOfItem(sessionItem("s-history"), byTask)).toBe("s-history");
  });
});

describe("多选纯函数", () => {
  const keys = ["task:a", "session:b", "task:c", "session:d"];
  it("rangeKeys：正序 / 反向 / 单点 / 锚点缺失", () => {
    expect(rangeKeys(keys, "task:a", "task:c")).toEqual(["task:a", "session:b", "task:c"]);
    expect(rangeKeys(keys, "task:c", "task:a")).toEqual(["task:a", "session:b", "task:c"]);
    expect(rangeKeys(keys, "session:b", "session:b")).toEqual(["session:b"]);
    expect(rangeKeys(keys, null, "task:c")).toEqual(["task:c"]);
    expect(rangeKeys(keys, "missing", "task:c")).toEqual(["task:c"]);
  });

  it("toggleKey 增删且不改原集合", () => {
    const first = toggleKey(new Set<string>(), "task:a");
    expect([...first]).toEqual(["task:a"]);
    const second = toggleKey(first, "task:c");
    expect([...second]).toEqual(["task:a", "task:c"]);
    expect([...toggleKey(second, "task:a")]).toEqual(["task:c"]);
    expect([...first]).toEqual(["task:a"]);
  });

  it("批量置顶目标状态：全部已置顶 → 取消，否则置顶；canPin 遇无会话任务是 false", () => {
    const item = (kind: "task" | "session", id: string, pinned = false): SidebarItem =>
      kind === "task"
        ? {
            kind: "task",
            key: `task:${id}`,
            at: 1,
            depth: 0,
            parent: null,
            pinned,
            task: task(id, "p", { updatedAt: 1 }),
          }
        : {
            kind: "session",
            key: `session:${id}`,
            at: 1,
            depth: 0,
            parent: null,
            pinned,
            session: past(id, "E:/x", 1),
          };
    expect(pinTarget([item("session", "a", true), item("session", "b", true)])).toBe("unpin");
    expect(pinTarget([item("session", "a", true), item("session", "b", false)])).toBe("pin");
    expect(pinTarget([])).toBe("pin");
    const byTask = new Map([[("t" as TaskId), past("s-t", "E:/x", 1, { taskId: "t" as TaskId })]]);
    expect(canPinItems([item("task", "t"), item("session", "a")], byTask)).toBe(true);
    expect(canPinItems([item("task", "t"), item("task", "no-session")], byTask)).toBe(false);
  });
});

describe("collectSidebarItems", () => {
  const base: SidebarInput = {
    projects: [project("p1", "C:\\work\\app", "app")],
    tasks: [task("t", "p1", { updatedAt: 5 })],
    sessions: [past("s", "C:\\work\\app", 10), past("h", "C:\\work\\app", 20)],
    hidden: new Set(),
    query: "",
  };
  it("按最近活动排序并过滤撤销期隐藏的会话", () => {
    expect(ids(collectSidebarItems(base))).toEqual(["session:h", "session:s", "task:t"]);
    expect(ids(collectSidebarItems({ ...base, hiddenSessions: new Set(["h"]) }))).toEqual(["session:s", "task:t"]);
  });
});

describe("收起分叉（foldForks）", () => {
  // root（任务）← fork-a（会话）← grand（会话）；root ← fork-task（任务）；orphan 顶层。
  const tasks = [task("root", "p1", { updatedAt: 10 }), task("fork-task", "p1", { updatedAt: 80 })];
  const sessions = [
    past("s-root", "C:\\work\\app", 10, { taskId: "root" as TaskId }),
    past("s-fork-task", "C:\\work\\app", 80, { taskId: "fork-task" as TaskId, parentId: "s-root" }),
    past("fork-a", "C:\\work\\app", 50, { parentId: "s-root" }),
    past("grand", "C:\\work\\app", 90, { parentId: "fork-a" }),
    past("orphan", "C:\\work\\app", 40),
  ];
  const app = "C:/work/app";
  const items = buildPathFolders({
    projects: [project("p1", "C:\\work\\app", "app")],
    tasks,
    sessions,
    hidden: new Set(),
    query: "",
    defaultCwd: app,
  })[0]!.items;

  it("每行记着缩进在哪一行下面；默认全部展开，有分叉的行给出全部后代行数", () => {
    expect(items.map((item) => [item.key, item.parent])).toEqual([
      ["task:root", null],
      ["session:fork-a", "task:root"],
      ["session:grand", "session:fork-a"],
      ["task:fork-task", "task:root"],
      ["session:orphan", null],
    ]);
    const folded = foldForks(items, new Set(), null);
    expect(folded.items).toBe(items);
    expect([...folded.forks]).toEqual([
      ["task:root", { total: 3, hidden: 0 }],
      ["session:fork-a", { total: 1, hidden: 0 }],
    ]);
  });

  it("收起一行藏起它下面整棵分叉，并记下藏了几行；收起里层只藏里层", () => {
    const outer = foldForks(items, new Set(["task:root"]), null);
    expect(ids(outer.items)).toEqual(["task:root", "session:orphan"]);
    expect(outer.forks.get("task:root")).toEqual({ total: 3, hidden: 3 });
    const inner = foldForks(items, new Set(["session:fork-a"]), null);
    expect(ids(inner.items)).toEqual(["task:root", "session:fork-a", "task:fork-task", "session:orphan"]);
    expect(inner.forks.get("session:fork-a")).toEqual({ total: 1, hidden: 1 });
    expect(inner.forks.get("task:root")).toEqual({ total: 3, hidden: 0 });
  });

  it("选中 / 在跑 / 等你确认的分叉和通往它的上级照常显示，同一收起行下面别的分叉照样藏着", () => {
    const deep = buildPathFolders({
      projects: [project("p1", "C:\\work\\app", "app")],
      tasks: [
        task("top", "p1", { updatedAt: 1 }),
        task("mid", "p1", { updatedAt: 2 }),
        task("leaf", "p1", { updatedAt: 3, status: "running" }),
      ],
      sessions: [
        past("s-top", "C:\\work\\app", 1, { taskId: "top" as TaskId }),
        past("s-mid", "C:\\work\\app", 2, { taskId: "mid" as TaskId, parentId: "s-top" }),
        past("s-leaf", "C:\\work\\app", 3, { taskId: "leaf" as TaskId, parentId: "s-mid" }),
        past("other", "C:\\work\\app", 1, { parentId: "s-top" }),
      ],
      hidden: new Set(),
      query: "",
      defaultCwd: app,
    })[0]!.items;
    const running = foldForks(deep, new Set(["task:top", "task:mid"]), null);
    expect(ids(running.items)).toEqual(["task:top", "task:mid", "task:leaf"]);
    expect(running.forks.get("task:top")).toEqual({ total: 3, hidden: 1 });
    expect(running.forks.get("task:mid")).toEqual({ total: 1, hidden: 0 });
    // 选中的任务同理（这里 fork-task 是选中的那一个）。
    const selected = foldForks(items, new Set(["task:root"]), "fork-task" as TaskId);
    expect(ids(selected.items)).toEqual(["task:root", "task:fork-task", "session:orphan"]);
  });

  it('"显示更多"只数收起后还看得见的行', () => {
    const shown = visibleItems(items, 1, null, new Set(["task:root"]));
    expect(ids(shown.shown)).toEqual(["task:root"]);
    expect(shown.remaining).toBe(1);
    expect(visibleItems(items, 1, null, new Set()).remaining).toBe(4);
  });
});

// Tauri 版有意的扩展（docs/architecture/parity-checklist.md）：在跑的 workflow 和"运行中"一样打状态点。
describe("dotKind：后台 workflow", () => {
  const workflowTask = (overrides: Partial<TaskState>): TaskState =>
    ({
      status: "idle",
      unread: false,
      lastTurn: null,
      workflows: [],
      ...overrides,
    }) as unknown as TaskState;
  const run = (status: WorkflowRunView["status"]): WorkflowRunView => ({ status }) as WorkflowRunView;

  it("running / pending 的 workflow 算运行中", () => {
    expect(dotKind(workflowTask({ workflows: [run("running")] }))).toBe("running");
    expect(dotKind(workflowTask({ workflows: [run("pending")] }))).toBe("running");
  });

  it("暂停 / 完成 / 失败 / 中止的 workflow 不算", () => {
    for (const status of ["paused", "completed", "failed", "aborted"] as const) {
      expect(dotKind(workflowTask({ workflows: [run(status)] }))).toBe("none");
    }
  });

  it("等你确认和错误优先于在跑的 workflow", () => {
    expect(dotKind(workflowTask({ status: "needs_you", workflows: [run("running")] }))).toBe("waiting");
    expect(dotKind(workflowTask({ status: "error", workflows: [run("running")] }))).toBe("error");
  });
});
