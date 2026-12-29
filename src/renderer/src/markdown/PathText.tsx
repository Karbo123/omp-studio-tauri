// Prose path links: detect path-shaped text, ask the main process which ones
// exist, and only then render the blue underlined link. A plain click copies
// the resolved absolute path; the primary modifier (Ctrl/Cmd) opens it in
// Studio (or the system default app when Studio cannot preview it). A plain
// right click shows the two-row Studio/system menu; primary+right opens it.
import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import type { PathCandidate } from "../../../shared/path-links.ts";
import { findPathCandidates, findWholePathCandidate } from "../../../shared/path-links.ts";
import type { ResolvedPathLink, TaskId } from "../../../shared/ipc.ts";
import { markHeight, markWidth } from "../../../shared/ui/pixel-pi.ts";
import { primaryMod, shortcutLabel } from "../app/platform-keys.ts";
import { openPathLinkInStudio, openPathLinkWithSystem } from "../features/file-preview/path-link-actions.ts";
import { pushToast } from "../features/dialogs/index.ts";
import { useT } from "../i18n/use-t.ts";
import { useCopy } from "../ui/CopyGlyph.tsx";
import { FileTypeIcon } from "../ui/FileTypeIcon.tsx";
import { Menu } from "../ui/Menu.tsx";
import { PiMark } from "../ui/PiMark.tsx";

const NO_SUPPRESSED_PATHS: ReadonlySet<string> = new Set();
/** 外层把「同一段文字里另一个更长路径的前缀文件夹」传下来（跨 Markdown token / TSP span）。 */
export const PathLinkSuppressions = createContext<ReadonlySet<string>>(NO_SUPPRESSED_PATHS);

function candidateKey(candidate: PathCandidate): string {
  return `${candidate.text}${candidate.selector ?? ""}`;
}

// 路径链接解析必须合批：一条带几百个文件链接的历史回复会挂出上千个 PathText，每个组件各自发
// resolvePathLinks 会瞬间打满 WebView2 对 ipc.localhost 的 6 条连接，把 openTask / TSP 快照 / 斜杠命令
// 等所有 IPC 排到几秒后（实测 88MB 会话一次切 tab 发了 2476 次，单次响应 5 秒+，主线程卡 2 秒）。
// 同一任务同一轮 effect 的请求合成按 64 条一批的顺序 IPC（Rust 侧每个命令上限 64 条），结果按任务缓存；
// 切 tab 时 PreCompactionHistory 已经 memo 不重挂，缓存保证万一重挂也不再问。
const PATH_LINK_BATCH_MAX = 64;
const resolvedPathCache = new Map<TaskId, Map<string, ResolvedPathLink | null>>();
interface PendingPathResolve {
  paths: Set<string>;
  waiters: Array<(cache: ReadonlyMap<string, ResolvedPathLink | null>) => void>;
}
const pendingPathResolve = new Map<TaskId, PendingPathResolve>();

function pathCacheFor(taskId: TaskId): Map<string, ResolvedPathLink | null> {
  let cache = resolvedPathCache.get(taskId);
  if (cache === undefined) {
    cache = new Map();
    resolvedPathCache.set(taskId, cache);
  }
  return cache;
}

function flushPathResolve(taskId: TaskId): void {
  const batch = pendingPathResolve.get(taskId);
  if (batch === undefined) return;
  pendingPathResolve.delete(taskId);
  const cache = pathCacheFor(taskId);
  const all = [...batch.paths];
  void (async () => {
    for (let start = 0; start < all.length; start += PATH_LINK_BATCH_MAX) {
      const chunk = all.slice(start, start + PATH_LINK_BATCH_MAX);
      try {
        const list = await window.studio.resolvePathLinks(taskId, chunk);
        const byInput = new Map(list.map((item) => [item.input, item]));
        for (const path of chunk) cache.set(path, byInput.get(path) ?? null);
      } catch {
        // 和原来失败时一样不画链接；记成 null，避免同一任务反复重挂时再打一次请求。
        for (const path of chunk) cache.set(path, null);
      }
    }
    for (const waiter of batch.waiters) waiter(cache);
  })();
}

function requestResolvedPaths(taskId: TaskId, paths: readonly string[], waiter: (cache: ReadonlyMap<string, ResolvedPathLink | null>) => void): void {
  let batch = pendingPathResolve.get(taskId);
  if (batch === undefined) {
    batch = { paths: new Set(), waiters: [] };
    pendingPathResolve.set(taskId, batch);
    setTimeout(() => flushPathResolve(taskId), 0);
  }
  for (const path of paths) batch.paths.add(path);
  batch.waiters.push(waiter);
}

function StudioMark() {
  return (
    <svg
      width={16}
      height={16}
      viewBox={`0 0 ${markWidth} ${markHeight}`}
      shapeRendering="crispEdges"
      aria-hidden="true"
    >
      <PiMark />
    </svg>
  );
}

function useResolvedPaths(taskId: TaskId, candidates: readonly PathCandidate[]): ReadonlyMap<string, ResolvedPathLink> {
  const [resolved, setResolved] = useState<ReadonlyMap<string, ResolvedPathLink>>(new Map());
  const paths = useMemo(() => [...new Set(candidates.map(candidateKey))], [candidates]);
  const key = paths.join("\0");
  useEffect(() => {
    if (paths.length === 0) {
      setResolved(new Map());
      return;
    }
    let cancelled = false;
    const applyCache = (cache: ReadonlyMap<string, ResolvedPathLink | null>) => {
      if (cancelled) return;
      const next = new Map<string, ResolvedPathLink>();
      for (const path of paths) {
        const hit = cache.get(path);
        if (hit !== null && hit !== undefined) next.set(path, hit);
      }
      setResolved(next);
    };
    const cache = pathCacheFor(taskId);
    const missing = paths.filter((path) => !cache.has(path));
    if (missing.length === 0) {
      applyCache(cache);
      return;
    }
    requestResolvedPaths(taskId, missing, applyCache);
    return () => {
      cancelled = true;
    };
  }, [taskId, key]);
  return resolved;
}

function plainOrNode(renderPlain: ((text: string) => ReactNode) | undefined, text: string): ReactNode {
  return renderPlain === undefined ? text : renderPlain(text);
}

export function PathText({
  text,
  taskId,
  selector,
  renderPlain,
  code = false,
}: {
  text: string;
  taskId: TaskId;
  /** A line/range suffix that is not part of the visible link text. */
  selector?: string | undefined;
  renderPlain?: ((text: string) => ReactNode) | undefined;
  code?: boolean;
}) {
  const t = useT();
  const { copied, copy } = useCopy();
  const suppressed = useContext(PathLinkSuppressions);
  // Cmd on mac, Ctrl elsewhere; the same label is used in the hover title.
  const mod = shortcutLabel("Ctrl");
  const fullCandidate = useMemo(() => {
    if (!code) return null;
    const candidate = findWholePathCandidate(`${text}${selector ?? ""}`);
    return candidate !== null && !suppressed.has(candidate.text) ? candidate : null;
  }, [text, selector, code, suppressed]);
  const candidates = useMemo(() => {
    const found = findPathCandidates(text).filter((candidate) => !suppressed.has(candidate.text));
    if (fullCandidate === null) return found;
    // 行内代码的 selector（`:12`）不在显示文字里：命中的那个候选要换成带 selector 的版本，
    // 否则解析请求只带路径，预览拿不到行号。
    return found.some((candidate) => candidate.start === fullCandidate.start && candidate.end === fullCandidate.end)
      ? found.map((candidate) =>
          candidate.start === fullCandidate.start && candidate.end === fullCandidate.end ? fullCandidate : candidate,
        )
      : [fullCandidate, ...found];
  }, [text, fullCandidate, suppressed]);
  const resolved = useResolvedPaths(taskId, candidates);
  const [menu, setMenu] = useState<{
    x: number;
    y: number;
    returnFocus: HTMLElement;
    target: ResolvedPathLink;
  } | null>(null);
  const [systemIcon, setSystemIcon] = useState<string | null>(null);

  useEffect(() => {
    if (menu === null) {
      setSystemIcon(null);
      return;
    }
    let cancelled = false;
    window.studio.getPathIcon(menu.target.path).then(
      (icon) => {
        if (!cancelled) setSystemIcon(icon);
      },
      () => {
        if (!cancelled) setSystemIcon(null);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [menu]);

  if (candidates.length === 0) return <>{plainOrNode(renderPlain, text)}</>;

  const fullResolved = fullCandidate === null ? undefined : resolved.get(candidateKey(fullCandidate));
  const visibleCandidates =
    fullCandidate !== null && (fullResolved === undefined ? /\s/.test(text) : fullResolved.kind !== "missing")
      ? [fullCandidate]
      : candidates.filter((candidate) => candidate !== fullCandidate);
  const parts: ReactNode[] = [];
  let cursor = 0;
  // 代码块把 selector 拆成了单独的 prop（不在 text 里）；行内代码 / 正文里它还在 text 里。
  const externalSelector = code && selector !== undefined && !text.endsWith(selector) ? selector : "";
  for (const candidate of visibleCandidates) {
    if (candidate.start > cursor) parts.push(plainOrNode(renderPlain, text.slice(cursor, candidate.start)));
    const suffix =
      candidate === fullCandidate && externalSelector !== ""
        ? externalSelector
        : candidate.selector !== undefined && text.startsWith(candidate.selector, candidate.end)
          ? candidate.selector
          : "";
    const suffixInText = suffix !== "" && text.startsWith(suffix, candidate.end);
    const target = resolved.get(candidateKey(candidate));
    if (target === undefined || target.kind === "missing") {
      parts.push(plainOrNode(renderPlain, candidate.text + suffix));
    } else {
      parts.push(
        <a
          key={`${candidate.start}:${candidate.end}`}
          className={code ? "md-path-link md-path-link-code" : "md-path-link"}
          href="#"
          title={t("preview.pathLinkTitle", { mod, path: target.path })}
          data-testid="path-link"
          data-path={target.path}
          onClick={(event) => {
            event.preventDefault();
            event.stopPropagation();
            if (primaryMod(event) || event.detail === 0) openPathLinkInStudio(taskId, target);
            else copy(target.path, () => pushToast({ message: t("common.copied"), durationMs: 1600 }));
          }}
          onKeyDown={(event) => {
            // Keyboard activation still opens (a plain click now copies).
            if (event.key !== "Enter") return;
            event.preventDefault();
            event.stopPropagation();
            openPathLinkInStudio(taskId, target);
          }}
          onContextMenu={(event) => {
            event.preventDefault();
            event.stopPropagation();
            if (primaryMod(event)) openPathLinkInStudio(taskId, target);
            else setMenu({ x: event.clientX, y: event.clientY, returnFocus: event.currentTarget, target });
          }}
        >
          {candidate.text}
          {suffix}
        </a>,
      );
    }
    cursor = candidate.end + (suffixInText ? suffix.length : 0);
  }
  if (cursor < text.length) parts.push(plainOrNode(renderPlain, text.slice(cursor)));
  const menuNode =
    menu === null ? null : (
      <Menu
        anchor={{ x: menu.x, y: menu.y, returnFocus: menu.returnFocus }}
        label={t("preview.pathMenu")}
        testId="path-link-menu"
        onClose={() => setMenu(null)}
        items={[
          {
            id: "studio",
            label: t("preview.pathOpenStudio"),
            icon: <StudioMark />,
            testId: "path-link-menu-studio",
            onSelect: () => openPathLinkInStudio(taskId, menu.target, true),
          },
          {
            id: "system",
            label: t("preview.pathOpenSystem"),
            icon:
              systemIcon === null ? (
                <FileTypeIcon name={menu.target.path} size={16} />
              ) : (
                <img className="ui-menu-appicon" src={systemIcon} alt="" />
              ),
            testId: "path-link-menu-system",
            onSelect: () => openPathLinkWithSystem(menu.target.path),
          },
        ]}
      />
    );
  return (
    <>
      {parts}
      <span className="sr-only" aria-live="polite">
        {copied ? t("common.copied") : ""}
      </span>
      {menuNode}
    </>
  );
}
