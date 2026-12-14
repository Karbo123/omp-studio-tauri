// 顶栏"打开的标签"按钮（owner request，2026-12-14）：弹出一份当前打开的任务标签清单——一行一个、宽度固定、
// 标题按可用宽度截断（悬停看全名）；每行带关闭按钮，关一个标签菜单不关（能连着关几个），
// 点行本身切到那个标签并关菜单。只有点到菜单外面 / Esc 才关（点关闭按钮、点确认框都不算"失焦"）。
// 位置在顶栏左段的最右端，也就是紧挨任务标签条，和"切换侧栏"按钮之间自然隔开。
// 样子和键盘跟 Menu 一套：外框 .ui-menu，行按 .ui-menu-item 的度量（16px 图标列、--row-menu、悬停 --bg-hover、
// --radius-md），当前标签在提示列写"当前"；方向键在行间走，Tab 不离开（owner request，2026-12-14）。
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { TaskState } from "../../../../shared/ipc.ts";
import { taskTitle } from "../../../../shared/ui/sidebar-model.ts";
import { useShellValue } from "../../app/shell-store.ts";
import { useT } from "../../i18n/use-t.ts";
import { Close, TextLines } from "../../icons.tsx";
import { selectTask, useMainView, useSelectedTaskId, useTasksState } from "../../store/index.ts";
import { IconButton } from "../../ui/controls.tsx";
import { reportError } from "../../ui/errors.ts";
import { floatingChanged } from "../../ui/floating.ts";
import { anchorBelow, moveFocus, type MenuAnchor } from "../../ui/Menu.tsx";
import { placeMenu } from "../../ui/menu-place.ts";
import { usePresence } from "../../ui/presence.ts";
import { useHiddenTasks } from "../sidebar/archive-store.ts";
import { StatusDot } from "../sidebar/StatusDot.tsx";
import { TaskIcon } from "../sidebar/icons.tsx";
import { closeTaskTab } from "./tabs-store.tsx";

/** 清单：打开的任务标签，一行一个（标题截断、右侧关闭）。锚在按钮下沿。 */
function TabsMenuPanel({ anchor, onClose }: { anchor: MenuAnchor; onClose(): void }) {
  const t = useT();
  const tasks = useTasksState();
  const openTabs = useShellValue("openTabs");
  const hidden = useHiddenTasks();
  const view = useMainView();
  const selected = useSelectedTaskId();
  const ref = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState<{ left: number; top: number; maxHeight: number | undefined }>({
    left: anchor.x,
    top: anchor.y,
    maxHeight: undefined,
  });
  const [open, setOpen] = useState(true);
  const presence = usePresence(open);
  const requestClose = () => setOpen(false);

  // 位置和 Menu 同一套：按钮下方放不下翻到上方，再放不下限高自己滚；内容 / 窗口尺寸变了重新夹紧。
  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    const update = () => {
      const next = placeMenu(anchor, node.offsetWidth, node.scrollHeight + node.offsetHeight - node.clientHeight, {
        width: window.innerWidth,
        height: window.innerHeight,
      });
      setPosition((prev) =>
        prev.left === next.left && prev.top === next.top && prev.maxHeight === next.maxHeight ? prev : next,
      );
      floatingChanged();
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(node);
    window.addEventListener("resize", update);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", update);
      floatingChanged();
    };
  }, [anchor, presence.mounted, openTabs.length]);

  useEffect(() => {
    if (!open) return;
    // 打开它的按钮再点一下 = 关：按下时菜单已经在关，这次点击不能再传到按钮上，不然按钮的 onClick 又把它打开。
    const trigger = anchor.returnFocus;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node;
      if (ref.current?.contains(target)) return;
      // 关标签的确认框（aria-modal）不算"点到外面"：确认完菜单还在，能接着关下一个。
      if (target instanceof Element && target.closest('[aria-modal="true"]') !== null) return;
      requestClose();
      if (event.button !== 0 || trigger === null || !trigger.contains(target)) return;
      const swallow = (click: MouseEvent) => {
        if (!trigger.contains(click.target as Node)) return;
        click.stopPropagation();
        click.preventDefault();
      };
      const stop = () => setTimeout(() => window.removeEventListener("click", swallow, true));
      window.addEventListener("click", swallow, true);
      window.addEventListener("pointerup", stop, { capture: true, once: true });
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => document.removeEventListener("pointerdown", onPointerDown, true);
  }, [open, anchor]);

  // 打开时焦点进第一行（没有行就给面板本身）：Esc 落在清单里（和 Menu 一样），键盘也能直接 Tab 走。
  useEffect(() => {
    const node = ref.current;
    if (!node) return;
    (node.querySelector<HTMLElement>('[role^="menuitem"]') ?? node).focus();
  }, []);

  // 退出动画放完（卸载）才通知父级真正关掉。
  const mounted = presence.mounted;
  useEffect(() => {
    if (!mounted) onClose();
  }, [mounted, onClose]);

  const rows = openTabs
    .map((id) => tasks.byId[id])
    .filter((task): task is TaskState => task !== undefined && !hidden.has(task.id));

  if (!presence.mounted) return null;
  return createPortal(
    <div
      ref={ref}
      className="ui-menu tabs-menu"
      data-floating=""
      role="menu"
      aria-label={t("tabs.list")}
      tabIndex={-1}
      style={position}
      data-testid="tabs-menu"
      onKeyDown={(event) => {
        if (moveFocus(event, ref.current)) return;
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          requestClose();
          anchor.returnFocus?.focus();
        } else if (event.key === "Tab") {
          event.preventDefault();
        }
      }}
      {...presence.exitProps}
    >
      {rows.length === 0 ? (
        <p className="tabs-menu-empty" data-testid="tabs-menu-empty">
          {t("tabs.listEmpty")}
        </p>
      ) : (
        rows.map((task) => {
          const title = taskTitle(task) || t("task.untitled");
          const active = view === "conversation" && task.id === selected;
          return (
            <div key={task.id} className="tabs-menu-row" data-active={active || undefined} data-testid="tabs-menu-row">
              <button
                type="button"
                role="menuitem"
                className="tabs-menu-open"
                data-testid="tabs-menu-open"
                data-task-id={task.id}
                title={title}
                aria-current={active ? "page" : undefined}
                onClick={() => {
                  requestClose();
                  anchor.returnFocus?.focus();
                  void selectTask(task.id).catch((error: unknown) => reportError(t, error));
                }}
              >
                <TaskIcon />
                <StatusDot task={task} t={t} />
                <span className="tabs-menu-title">{title}</span>
                {active && <span className="ui-menu-hint">{t("tabs.current")}</span>}
              </button>
              <IconButton
                role="menuitem"
                label={t("tabs.close")}
                testId="tabs-menu-close"
                onClick={() => closeTaskTab(t, task.id)}
              >
                <Close size={12} />
              </IconButton>
            </div>
          );
        })
      )}
    </div>,
    document.body,
  );
}

/** 顶栏按钮：点开 / 收起标签清单。 */
export function TabsMenuButton() {
  const t = useT();
  const button = useRef<HTMLButtonElement>(null);
  const [anchor, setAnchor] = useState<MenuAnchor | null>(null);
  return (
    <>
      <IconButton
        ref={button}
        className="tabs-menu-button"
        label={t("tabs.list")}
        testId="topbar-tabs-menu"
        expanded={anchor !== null}
        onClick={() => {
          if (anchor !== null) {
            setAnchor(null);
            return;
          }
          if (button.current !== null) setAnchor(anchorBelow(button.current));
        }}
      >
        <TextLines size={16} />
      </IconButton>
      {anchor !== null && <TabsMenuPanel anchor={anchor} onClose={() => setAnchor(null)} />}
    </>
  );
}
