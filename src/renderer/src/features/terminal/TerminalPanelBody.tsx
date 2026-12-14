// 终端面板本体：顶边拖拽条、Studio 风格标签头、xterm。和 xterm 一起按需加载（TerminalPanel 第一次打开时才载入这个模块）。
// 一个任务 / 草稿可以开多个终端标签：每个标签在主进程是独立的 pty（TerminalSlotKey），切换标签时只重挂当前 xterm，
// 后台标签的 shell 继续运行、输出进 backlog；关标签只结束那一个标签。高度存在外壳状态里，拖动中只改 DOM，松手才写 store。
import "@xterm/xterm/css/xterm.css";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
  type RefObject,
} from "react";
import type { TerminalKey, TerminalSlotKey } from "../../../../shared/ipc.ts";
import { clampTerminalHeight, cwdLabel, defaultTerminalHeight } from "../../../../shared/ui/terminal-model.ts";
import { commitTerminalHeight, useShellValue } from "../../app/shell-store.ts";
import { useT } from "../../i18n/use-t.ts";
import { withShortcut } from "../../app/platform-keys.ts";
import { Close, Plus, Restart, Terminal } from "../../icons.tsx";
import { useAppInfo } from "../../store/index.ts";
import { IconButton } from "../../ui/controls.tsx";
import type { ExitProps } from "../../ui/presence.ts";
import { ensureTerminalTab, setTerminalOpen, useTerminalTabs } from "./terminal-store.ts";
import { closeTerminalTab, newTerminalTab, selectTerminalTab } from "./terminal-actions.ts";
import { useTerminalSession } from "./use-terminal-session.ts";
import "./terminal.css";

const keyboardStep = 16;

interface SessionInfo {
  shell: string | null;
  cwd: string | null;
  restart(): void;
}

/** 当前标签的 xterm 会话；只在这个标签存在时挂载，关掉最后一个标签 / 面板淡出时不误开新 shell。 */
function TerminalSessionHost({
  slotKey,
  host,
  platform,
  onInfo,
}: {
  slotKey: TerminalSlotKey;
  host: RefObject<HTMLDivElement | null>;
  platform: "win32" | "darwin" | "linux";
  onInfo(next: SessionInfo): void;
}) {
  const session = useTerminalSession(slotKey, host, platform);
  useEffect(() => {
    onInfo({ shell: session.shell, cwd: session.cwd, restart: session.restart });
  }, [onInfo, session.shell, session.cwd, session.restart]);
  return null;
}

export function TerminalPanelBody({ terminalKey, exitProps }: { terminalKey: TerminalKey; exitProps: ExitProps }) {
  const t = useT();
  const platform = useAppInfo()?.platform ?? "win32";
  const terminalHeight = useShellValue("terminalHeight");
  const root = useRef<HTMLElement>(null);
  const host = useRef<HTMLDivElement>(null);
  const drag = useRef<{ startY: number; startHeight: number } | null>(null);
  const [containerHeight, setContainerHeight] = useState(Number.POSITIVE_INFINITY);
  const { tabs, activeId } = useTerminalTabs(terminalKey);
  const activeTab = tabs.find((tab) => tab.id === activeId) ?? tabs[0];
  const [sessionInfo, setSessionInfo] = useState<SessionInfo>({
    shell: null,
    cwd: null,
    restart: () => undefined,
  });
  const onSessionInfo = useCallback((next: SessionInfo) => setSessionInfo(next), []);

  useEffect(() => {
    ensureTerminalTab(terminalKey);
  }, [terminalKey]);

  // 主区面板（父元素）高度变化时重新夹取：窗口缩小后终端不能把对话区挤没。
  useLayoutEffect(() => {
    const parent = root.current?.parentElement;
    if (!parent) return;
    const measure = () => setContainerHeight(parent.clientHeight);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(parent);
    return () => observer.disconnect();
  }, []);

  const height = clampTerminalHeight(terminalHeight, containerHeight);

  /** 拖动中的高度直接写到 DOM；取消拖动时用它还原成已提交的高度。 */
  const show = (handle: HTMLElement, next: number) => {
    if (root.current) root.current.style.height = `${next}px`;
    handle.setAttribute("aria-valuenow", String(next));
  };
  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { startY: event.clientY, startHeight: height };
  };
  // 向上拖 = 变高。
  const dragged = (event: PointerEvent<HTMLDivElement>) =>
    clampTerminalHeight(
      drag.current ? drag.current.startHeight + drag.current.startY - event.clientY : height,
      containerHeight,
    );
  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (drag.current) show(event.currentTarget, dragged(event));
  };
  const onPointerUp = (event: PointerEvent<HTMLDivElement>) => {
    if (!drag.current) return;
    commitTerminalHeight(dragged(event));
    drag.current = null;
  };
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    commitTerminalHeight(
      clampTerminalHeight(height + (event.key === "ArrowUp" ? keyboardStep : -keyboardStep), containerHeight),
    );
  };

  return (
    <section
      ref={root}
      className="terminal-panel"
      {...exitProps}
      data-testid="terminal-panel"
      aria-label={t("terminal.title")}
      style={{ height }}
    >
      <div
        className="terminal-resizer"
        role="separator"
        aria-orientation="horizontal"
        aria-label={t("terminal.resize")}
        aria-valuemin={120}
        aria-valuenow={height}
        tabIndex={0}
        data-testid="terminal-resizer"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={(event) => {
          if (!drag.current) return;
          drag.current = null;
          show(event.currentTarget, height);
        }}
        onDoubleClick={() => commitTerminalHeight(defaultTerminalHeight)}
        onKeyDown={onKeyDown}
      />
      <header className="terminal-head">
        <div className="terminal-tabs" role="tablist" aria-label={t("terminal.tabs")} data-testid="terminal-tabs">
          {tabs.map((tab) => {
            const active = tab.id === activeTab?.id;
            const label = t("terminal.tab", { n: tab.id });
            return (
              <div key={tab.id} className="terminal-tab" data-active={active || undefined} data-testid="terminal-tab">
                <button
                  type="button"
                  role="tab"
                  className="terminal-tab-main"
                  aria-selected={active}
                  tabIndex={active ? 0 : -1}
                  title={label}
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => selectTerminalTab(terminalKey, tab.id)}
                >
                  <Terminal size={13} />
                  <span className="terminal-tab-label">{label}</span>
                </button>
                <button
                  type="button"
                  className="terminal-tab-close"
                  aria-label={t("terminal.closeTab", { n: tab.id })}
                  title={t("terminal.closeTab", { n: tab.id })}
                  data-testid="terminal-tab-close"
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => void closeTerminalTab(terminalKey, tab.id)}
                >
                  <Close size={10} />
                </button>
              </div>
            );
          })}
        </div>
        <IconButton
          className="terminal-new"
          label={t("terminal.newTab")}
          testId="terminal-new-tab"
          onClick={() => newTerminalTab(terminalKey)}
        >
          <Plus size={14} />
        </IconButton>
        <span className="terminal-spacer" />
        <div className="terminal-meta">
          <span className="terminal-shell" data-testid="terminal-shell">
            {sessionInfo.shell ?? t("terminal.title")}
          </span>
          {sessionInfo.cwd !== null && (
            <span className="terminal-cwd" title={sessionInfo.cwd} data-testid="terminal-cwd">
              {cwdLabel(sessionInfo.cwd)}
            </span>
          )}
        </div>
        <IconButton label={t("terminal.restart")} testId="terminal-restart" onClick={sessionInfo.restart}>
          <Restart size={14} />
        </IconButton>
        <IconButton
          label={t("terminal.hide")}
          tip={withShortcut(t("terminal.hide"), "Ctrl `")}
          testId="terminal-hide"
          onClick={() => setTerminalOpen(terminalKey, false)}
        >
          <Close size={14} />
        </IconButton>
      </header>
      <div className="terminal-body">
        <div ref={host} className="terminal-host" data-terminal-host data-testid="terminal-host" />
        {activeTab !== undefined && (
          <TerminalSessionHost
            key={activeTab.slotKey}
            slotKey={activeTab.slotKey}
            host={host}
            platform={platform}
            onInfo={onSessionInfo}
          />
        )}
      </div>
    </section>
  );
}
