// 节点上的指针动作（规范 Elements `actions`）：click / dblclick / menu / outside 里写的动作名怎么执行。
//   终端自己做：toggle（翻折叠）、copy（复制文字并提示）、open（打开 href）、zoom（放大图片）、select / activate（发同名事件）；
//   其它名字原样发 `action` 事件（{ev:"action", sf, id, act, mods?}）交给 omp。`outside` 见 outside-actions.ts。
import type { MouseEvent, PointerEvent } from "react";
import { createT } from "../../../../shared/i18n/index.ts";
import type { DocNode, DocSurface } from "../../../../shared/tsp/document.ts";
import { answerNodeIds } from "../../../../shared/tsp/last-answer.ts";
import { currentLocale } from "../../store/settings-store.ts";
import { reportErrorNow } from "../../ui/errors.ts";
import { pushToast } from "../dialogs/toast-store.ts";
import { openFilePreview } from "../file-preview/index.ts";
import { openPathLinkInStudio } from "../file-preview/path-link-actions.ts";
import { showFileContextMenu } from "../file-preview/file-context-menu.ts";
import { openSessionTree } from "../conversation/session-tree-store.ts";
import { userCardFromEnd } from "../../../../shared/tsp/session-tree.ts";
import type { TspContext } from "./node-props.ts";
import { isHubOpenAction } from "../../../../shared/tsp/agent-hub.ts";
import { openAgentsPanel } from "../agents/agents-store.ts";
import { peekTspDocument, peekTspNode } from "./tsp-store.ts";
import { showTspMenu, type TspMenuEntry } from "./menu-store.ts";
import { contextEntries } from "./nodes/menu-model.ts";
import { openToolRunContaining } from "./ToolRun.tsx";
import { jobToolCardId } from "./fleet-receipt-model.ts";
import { watchOutside } from "./outside-actions.ts";
import { startSwipe, swipeActions } from "./swipe-actions.ts";
import { isRecord } from "../../../../shared/type-guards.ts";
import { splitPathSelector, type PathSelector } from "../../../../shared/path-links.ts";

/** 节点自己才知道怎么做的内置动作（折叠、放大）。 */
export interface OwnActions {
  toggle?: (() => void) | undefined;
  zoom?: (() => void) | undefined;
}

export interface ActionHandlers {
  onClick?: (event: MouseEvent) => void;
  onDoubleClick?: (event: MouseEvent) => void;
  onContextMenu?: (event: MouseEvent) => void;
  /** `actions.swipe`：按下开始拖（swipe-actions.ts）。 */
  onPointerDown?: (event: PointerEvent<HTMLElement>) => void;
  /** 有 click / dblclick 动作时带 `tsp-act`（指针光标）；有 swipe 动作时带 `tsp-swipe`。 */
  className?: string;
  title?: string;
}

function modifiers(event: MouseEvent | undefined): readonly string[] | undefined {
  if (!event) return undefined;
  const mods = [event.shiftKey && "shift", event.ctrlKey && "ctrl", event.altKey && "alt", event.metaKey && "meta"];
  const present = mods.filter((m): m is string => typeof m === "string");
  return present.length > 0 ? present : undefined;
}

/** 节点的文字：text 属性、spans、或者子孙文字（copy 动作没有 href 时复制它）。 */
function nodeText(node: DocNode, ctx: Pick<TspContext, "taskId" | "sf">): string {
  const { text, spans } = node.p;
  if (typeof text === "string") return text;
  if (Array.isArray(spans)) return spans.map((s: { t?: unknown }) => (typeof s.t === "string" ? s.t : "")).join("");
  return node.c
    .map((id) => peekTspNode(ctx.taskId, ctx.sf, id))
    .filter((child): child is DocNode => child !== null)
    .map((child) => nodeText(child, ctx))
    .filter((part) => part !== "")
    .join(" ");
}

/** 去掉 file:// 前缀并拆出 `:12`、`:1-80:raw`、`#L3` 之类的位置后缀；路径交给文件预览，行号用来定位。 */
function hrefToPath(href: string): { path: string; selector: PathSelector | null } {
  let path = href;
  if (/^file:\/\//i.test(path)) {
    try {
      path = decodeURIComponent(path.replace(/^file:\/\//i, ""));
    } catch {
      // 非法 % 编码：保持原样，交给后面的路径处理。
      path = path.replace(/^file:\/\//i, "");
    }
    if (/^\/[A-Za-z]:/.test(path)) path = path.slice(1);
  } else {
    try {
      path = decodeURIComponent(path);
    } catch {
      // 不是 %XX 编码，原样用。
    }
  }
  return splitPathSelector(path);
}

/** 本地文件链接复用预览的路径解码；网页、内部 URI 和网络共享保留原右键行为。 */
export function showHrefContextMenu(event: MouseEvent, href: string, ctx: Pick<TspContext, "taskId">): void {
  if (/^file:\/\/(?!\/|[a-z]:)/i.test(href)) return;
  let path: string;
  try {
    path = hrefToPath(href).path;
  } catch (error) {
    reportErrorNow(error);
    return;
  }
  if (/^[\\/]{2}/.test(path) || (/^[a-z][a-z\d+.-]*:/i.test(path) && !/^[a-z]:[\\/]/i.test(path))) return;
  showFileContextMenu(event, { kind: "task", taskId: ctx.taskId }, path);
}

/** 打开一个链接：http(s)/mailto 交给系统浏览器，文件路径在右侧预览；`local://` 先按任务当前会话的 local 挂载解析。 */
export function openHref(href: string, ctx: Pick<TspContext, "taskId">): void {
  if (/^(https?|mailto):/i.test(href)) {
    window.studio.openExternal(href).catch((error: unknown) => reportErrorNow(error));
    return;
  }
  if (/^local:\/\//i.test(href)) {
    window.studio.resolvePathLinks(ctx.taskId, [href]).then(
      (list) => {
        const target = list[0];
        if (target === undefined || target.kind === "missing") {
          const t = createT(currentLocale());
          pushToast({ level: "error", message: t("tsp.localPathMissing", { path: href }), durationMs: 3000 });
          return;
        }
        openPathLinkInStudio(ctx.taskId, target);
      },
      (error: unknown) => reportErrorNow(error),
    );
    return;
  }
  const { path, selector } = hrefToPath(href);
  openFilePreview(ctx.taskId, path, selector ?? undefined);
}

/**
 * 回答里的本地图片（`![alt](路径)`）：经主进程读（和右侧预览同一条路，只读已授权工作区、有大小上限），是图片就返回图片地址
 * （位图是主进程登记的 studio-preview:// 地址，svg 是 data URL），
 * 不是图片、不存在、太大返回 null；目录外仍拒绝，不自动弹授权。不在这里拼路径去加载，绕不过主进程的校验。
 */
export async function loadImageHref(href: string, ctx: Pick<TspContext, "taskId">): Promise<string | null> {
  if (/^local:\/\//i.test(href)) {
    const list = await window.studio.resolvePathLinks(ctx.taskId, [href]);
    const target = list[0];
    if (target === undefined || target.kind !== "file") return null;
    const file = await window.studio.readLinkedPreviewFile(ctx.taskId, target.path);
    return file.kind === "image" ? (file.imageUrl ?? null) : null;
  }
  const file = await window.studio.readPreviewFile({ kind: "task", taskId: ctx.taskId }, hrefToPath(href).path);
  return file.kind === "image" ? (file.imageUrl ?? null) : null;
}

export function copyText(text: string): void {
  const t = createT(currentLocale());
  navigator.clipboard.writeText(text).then(
    () => pushToast({ message: t("common.copied"), durationMs: 1500 }),
    (error: unknown) => reportErrorNow(error),
  );
}

/** omp 每轮用量行里的复制回答图标（点击 = omp 的 copy-answer，复制 markdown 原文）。 */
export const TURN_COPY_ROLE = "omp.turn.copy";

/**
 * 复制回答的纯文本（这条回答渲染出来的文字）：回答是 `from`（回答下方用量行里的按钮）所在的助手容器，正文节点按 answerNodeIds 取，
 * 和复制 markdown 是同一段。取 innerText 时容器挂着 data-copying：代码块头不算、画成图的代码块取源码（markdown.css）；同步摘掉，界面不重绘。
 * 用量行上的纯文本按钮和复制按钮右键菜单都走这里。
 */
export function copyAnswerPlainText(from: Element, ctx: Pick<TspContext, "taskId" | "sf">): void {
  const container = from.closest<HTMLElement>('[data-role="omp.assistant"]');
  const containerId = container?.dataset["id"];
  const surface = peekTspDocument(ctx.taskId)?.surfaces.get(ctx.sf);
  if (!container || containerId === undefined || !surface) return;
  container.dataset["copying"] = "";
  let text: string;
  try {
    text = answerNodeIds(surface, containerId)
      .map((id) => container.querySelector<HTMLElement>(`[data-id="${CSS.escape(id)}"]`)?.innerText.trim() ?? "")
      .filter((part) => part !== "")
      .join("\n\n");
  } finally {
    delete container.dataset["copying"];
  }
  if (text !== "") copyText(text);
}

/** 回答复制按钮的右键菜单：复制 Markdown（同点击）/ 复制纯文本（copyAnswerPlainText）。不在助手容器里时不拦右键。 */
export function showAnswerCopyMenu(
  event: MouseEvent<Element>,
  ctx: Pick<TspContext, "taskId" | "sf">,
  copyMarkdown: () => void,
): void {
  const button = event.currentTarget;
  if (!button.closest('[data-role="omp.assistant"]') || !peekTspDocument(ctx.taskId)?.surfaces.has(ctx.sf)) return;
  event.preventDefault();
  event.stopPropagation();
  const t = createT(currentLocale());
  showTspMenu({ x: event.clientX, y: event.clientY }, [
    { kind: "row", act: "copy-markdown", label: t("tsp.copyMarkdown"), icon: "copy", run: copyMarkdown },
    {
      kind: "row",
      act: "copy-plain-text",
      label: t("tsp.copyPlainText"),
      icon: "copy",
      run: () => copyAnswerPlainText(button, ctx),
    },
  ]);
}

const FLEET_THREAD_ACTION = /^(?:tray|fleet)\.thread=(.+)$/;
const TRAY_OPEN_ACTION = /^tray\.open=(.+)$/;

function fleetThreadRef(act: string): string | null {
  const ref = FLEET_THREAD_ACTION.exec(act)?.[1] ?? "";
  return ref === "" ? null : ref;
}

/** 节点上可能让 omp 展开线程 / 输出卡的字段：用来发现 Show 动作之后哪一个节点被打开了。 */
function threadSignature(node: DocNode): string {
  const reveal = typeof node.p.reveal === "number" ? String(node.p.reveal) : "";
  const open = node.p.open === true ? "1" : "";
  return `${reveal}/${open}`;
}

function fleetRevealSnapshot(taskId: TspContext["taskId"], sf: string): Map<string, string> {
  const surface = peekTspDocument(taskId)?.surfaces.get(sf);
  const snapshot = new Map<string, string>();
  if (surface === undefined) return snapshot;
  for (const [id, node] of surface.nodes) {
    const signature = threadSignature(node);
    if (signature !== "/") snapshot.set(id, signature);
  }
  return snapshot;
}

/** 收据的 Show 动作展开的是 omp 原来的工具卡 / 线程；把按钮这类子节点换算成要滚到的节点 id。 */
function fleetTargetAnchor(surface: DocSurface, id: string): string {
  let current = surface.nodes.get(id);
  if (current === undefined) return id;
  let top = current;
  while (current !== undefined) {
    if (current.k === "tool" || current.k === "card") return current.id;
    if (current.parent === null || current.parent === "main") return top.id;
    const parent = surface.nodes.get(current.parent);
    if (parent === undefined) break;
    top = parent;
    current = parent;
  }
  return top.id;
}

/** 动作按钮所在的工具 / 卡片容器；收据自己也带 Re-run 按钮（同样的 tray.retry 动作），不能把它自己当成要滚到的输出卡。 */
function fleetToolContainer(surface: DocSurface, id: string): string | null {
  let current = surface.nodes.get(id);
  while (current !== undefined) {
    if (current.k === "tool" || current.k === "card") return current.id;
    if (current.parent === null || current.parent === "main") return null;
    current = surface.nodes.get(current.parent);
  }
  return null;
}

function fleetTargetId(surface: DocSurface, ref: string, before: Map<string, string>): string | null {
  const retries = new Set([`tray.retry=${ref}`, `fleet.retry=${ref}`]);
  const folds = new Set([`agent.fold=${ref}`, `tray.fold=${ref}`]);
  for (const [id, node] of surface.nodes) {
    const actions = isRecord(node.p.actions) ? node.p.actions : null;
    const click = typeof actions?.click === "string" ? actions.click : null;
    if (click === null || (!retries.has(click) && !folds.has(click))) continue;
    const container = fleetToolContainer(surface, id);
    if (container !== null) return container;
  }
  let opened: string | null = null;
  for (const [id, node] of surface.nodes) {
    const signature = threadSignature(node);
    if (before.get(id) === signature) continue;
    if (typeof node.p.reveal === "number") return fleetTargetAnchor(surface, id);
    if (node.p.open === true) opened ??= fleetTargetAnchor(surface, id);
  }
  return opened;
}

function scrollFleetNodeIntoView(sf: string, id: string): boolean {
  const surface = document.querySelector<HTMLElement>(`.tsp-surface[data-sf="${CSS.escape(sf)}"]`);
  const scope: ParentNode = surface ?? document;
  for (const element of scope.querySelectorAll<HTMLElement>(`[data-id="${CSS.escape(id)}"]`)) {
    if (element.getClientRects().length === 0) continue;
    element.scrollIntoView({ block: "center", behavior: "smooth" });
    return true;
  }
  return false;
}

/**
 * 后台命令收据的「查看命令输出」：直接在 Studio 文档里找到 `Job <ref>` 对应的原工具卡（不再依赖 omp 的 tray 会话），
 * 展开它所在收起的连续工具组、展开折叠的卡片并滚到可见处。被压缩掉时返回 false，由调用方提示用户。
 */
export function showFleetJobOutput(
  taskId: TspContext["taskId"],
  sf: string,
  ref: string,
  lookup?: { summary?: string; nodeId?: string },
): Promise<boolean> {
  const surface = peekTspDocument(taskId)?.surfaces.get(sf);
  const cardId = surface === undefined ? null : jobToolCardId(surface, ref, lookup);
  if (cardId === null) return Promise.resolve(false);
  const tryReveal = (): boolean => {
    openToolRunContaining(taskId, sf, cardId);
    const scope = document.querySelector<HTMLElement>(`.tsp-surface[data-sf="${CSS.escape(sf)}"]`) ?? document;
    let element: HTMLElement | null = null;
    for (const candidate of scope.querySelectorAll<HTMLElement>(`[data-id="${CSS.escape(cardId)}"]`)) {
      if (candidate.getClientRects().length > 0) {
        element = candidate;
        break;
      }
    }
    if (element === null) return false;
    if (element.classList.contains("collapsed")) {
      element.querySelector<HTMLElement>(":scope > .tsp-tool-head")?.click();
    }
    element.scrollIntoView({ block: "center", behavior: "smooth" });
    return true;
  };
  if (tryReveal()) return Promise.resolve(true);
  return new Promise((resolve) => {
    let attempts = 0;
    const deadline = Date.now() + 1500;
    const tick = (): void => {
      if (tryReveal()) {
        resolve(true);
        return;
      }
      attempts += 1;
      if (Date.now() >= deadline) {
        resolve(false);
        return;
      }
      window.setTimeout(tick, attempts < 12 ? 40 : 100);
    };
    window.setTimeout(tick, 0);
  });
}

/** 后台任务收据 / 提及点击 Show 后，omp 会把原来的工具卡或线程展开；展开块可能离收据很远或在收起的分组里，滚过去让操作有回应。 */
function revealFleetThread(
  taskId: TspContext["taskId"],
  sf: string,
  ref: string,
  before: Map<string, string>,
): void {
  let attempts = 0;
  const deadline = Date.now() + 1800;
  const tick = (): void => {
    const surface = peekTspDocument(taskId)?.surfaces.get(sf);
    if (surface !== undefined) {
      const target = fleetTargetId(surface, ref, before);
      if (target !== null) {
        openToolRunContaining(taskId, sf, target);
        if (scrollFleetNodeIntoView(sf, target)) return;
      }
    }
    attempts += 1;
    if (Date.now() < deadline) window.setTimeout(tick, attempts < 12 ? 40 : 100);
  };
  window.setTimeout(tick, 0);
}

/** 执行一个动作名。 */
export function runAction(act: string, node: DocNode, ctx: TspContext, own?: OwnActions, event?: MouseEvent): void {
  switch (act) {
    case "toggle":
      own?.toggle?.();
      return;
    case "zoom":
      own?.zoom?.();
      return;
    case "copy": {
      const text = typeof node.p.href === "string" ? node.p.href : nodeText(node, ctx);
      if (text !== "") copyText(text);
      return;
    }
    case "open":
      if (typeof node.p.href === "string") openHref(node.p.href, ctx);
      return;
    case "rewind": {
      // omp 在用户消息卡片上画的"回退"图标（它自己的回退选择器）：studio 接管，打开会话树面板并对准这条消息（docs/architecture/session-tree.md）。
      const document = peekTspDocument(ctx.taskId);
      const fromEnd = document === null ? null : userCardFromEnd(document, ctx.sf, node.id);
      openSessionTree(ctx.taskId, fromEnd ?? undefined);
      return;
    }
    case "select":
    case "activate":
      ctx.send({ ev: act, sf: ctx.sf, id: node.id, item: node.id });
      return;
    default: {
      // hud 里 `👥` 胶囊（omp.hud.seg）的点击 = 打开 omp 的 Agent Hub：studio 改开右栏的子代理面板（spec §4.28），不把动作发给 omp。
      if (isHubOpenAction(act)) {
        openAgentsPanel(ctx.taskId);
        return;
      }
      // 收据 / 子代理线程上的 View / Open（tray.open=<agent>）：omp 只在声明了 tray 的宿主里处理它，Studio 改开右栏子代理面板。
      const agentRef = TRAY_OPEN_ACTION.exec(act)?.[1] ?? "";
      if (agentRef !== "" && agentRef !== "done") {
        openAgentsPanel(ctx.taskId, agentRef);
        return;
      }
      const threadRef = fleetThreadRef(act);
      const before = threadRef === null ? null : fleetRevealSnapshot(ctx.taskId, ctx.sf);
      const mods = modifiers(event);
      ctx.send(
        mods ? { ev: "action", sf: ctx.sf, id: node.id, act, mods } : { ev: "action", sf: ctx.sf, id: node.id, act },
      );
      if (threadRef !== null && before !== null) revealFleetThread(ctx.taskId, ctx.sf, threadRef, before);
    }
  }
}

function endedSelection(): boolean {
  const selection = window.getSelection();
  return selection !== null && !selection.isCollapsed;
}

/**
 * 把节点的 `actions`（和 `title` 提示）变成 React 事件属性，直接展开到元素上。
 * 点击会 stopPropagation：嵌套的两个可点节点（模型行里的思考强度图标）只触发最里面那个。
 */
export function nodeActionHandlers(node: DocNode, ctx: TspContext, own?: OwnActions): ActionHandlers {
  const handlers: ActionHandlers = {};
  if (typeof node.p.title === "string") handlers.title = node.p.title;
  const actions = node.p.actions;
  if (!isRecord(actions)) return handlers;
  const { click, dblclick } = actions;
  if (typeof click === "string") {
    handlers.onClick = (event) => {
      if (endedSelection()) return;
      event.stopPropagation();
      runAction(click, node, ctx, own, event);
    };
  }
  if (typeof dblclick === "string") {
    handlers.onDoubleClick = (event) => {
      event.stopPropagation();
      runAction(dblclick, node, ctx, own, event);
    };
  }
  if (typeof click === "string" || typeof dblclick === "string") handlers.className = "tsp-act";
  const sides = swipeActions(actions);
  if (sides !== null) {
    handlers.onPointerDown = (event) => startSwipe(event, sides, (act) => runAction(act, node, ctx, own));
    handlers.className = handlers.className === undefined ? "tsp-swipe" : `${handlers.className} tsp-swipe`;
  }
  if (node.p.role === TURN_COPY_ROLE && typeof click === "string") {
    handlers.onContextMenu = (event) => showAnswerCopyMenu(event, ctx, () => runAction(click, node, ctx, own));
  }
  // `actions.menu`：动作名、`"-"` 分隔线、`{header}` 小节标题、`{id,label,icon,detail,disabled,danger}` 行（规范 TspMenuEntry）。
  // `actions.hold` 是触屏长按的菜单，桌面不管（规范）。
  const menu = contextEntries(actions.menu);
  if (menu.some((entry) => entry.kind === "row")) {
    handlers.onContextMenu = (event) => {
      event.preventDefault();
      event.stopPropagation();
      // 菜单里没有 copy 时末尾接一项 Copy（复制节点文字）。
      const rows = menu.some((entry) => entry.kind === "row" && entry.act === "copy")
        ? menu
        : [...menu, { kind: "row" as const, act: "copy" }];
      showTspMenu(
        { x: event.clientX, y: event.clientY },
        rows.map((entry): TspMenuEntry =>
          entry.kind === "row" ? { ...entry, run: () => runAction(entry.act, node, ctx, own) } : entry,
        ),
      );
    };
  }
  if (typeof actions.outside === "string") watchOutside(node, ctx);
  return handlers;
}
