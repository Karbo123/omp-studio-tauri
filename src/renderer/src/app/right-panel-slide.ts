// 右栏开 / 关（spec §2.6「右栏开 / 关」，所有者定 2026-11-26）：右栏在排版里，margin-right 从"整块藏在窗口右边外"
// 过渡到 0（motion.css 的 panel-in / panel-out），主区跟着逐帧变窄 / 变宽，两者之间的缝随之合上 / 张开（停靠后贴成一张）。
// 藏多少要知道右栏自己的宽度（36% 或拖出来的 px，再受 min / max-width 夹），百分比 margin 算不出来：
// 右栏挂上和开始关闭时量一次，写进它的 --pane-w。
// 开合期间主区逐帧变宽变窄，对话列不逐帧通知 omp 改列数（omp 每次整篇重排、换掉节点，焦点和选中会丢）：动画放完量一次。
// 主区背景插图（.panel > .panel-backdrop）也冻结成固定像素尺寸：不然逐帧变宽变窄会让 2MP 模糊插图图层每帧重设尺寸、重栅格化
// （实测开合一次 RasterTask 55ms↔7ms、Paint 128ms↔60ms）；冻结后多出来的部分被主区 overflow:hidden 裁掉，放完恢复。
// 冻结只改 .panel-backdrop 自己的内联样式，不往 .panel 写会继承给整棵对话树的自定义属性（那会让每次开合多 20ms 样式重算）。
import { useEffect, useLayoutEffect, type RefObject } from "react";
import { holdPaneMotion } from "../ui/pane-motion.ts";

/** 右栏紧跟在 main 后面（App 里的 shownRightPanel）。 */
function paneOf(main: HTMLElement): HTMLElement | null {
  const next = main.nextElementSibling;
  return next instanceof HTMLElement ? next : null;
}

function measure(main: HTMLElement): boolean {
  const pane = paneOf(main);
  if (pane === null) return false;
  pane.style.setProperty("--pane-w", `${pane.offsetWidth}px`);
  return true;
}

export function useRightPanelWidth(open: boolean, main: RefObject<HTMLElement | null>): void {
  useLayoutEffect(() => {
    const root = main.current;
    const body = root?.parentElement;
    if (root == null || body == null || measure(root)) return;
    // 面板是懒加载的：第一次打开时组件还没到，等它挂进来再量（到之前 panel-in 用 CSS 里的默认宽度）。
    const observer = new MutationObserver(() => {
      if (measure(root)) observer.disconnect();
    });
    observer.observe(body, { childList: true });
    return () => observer.disconnect();
  }, [open, main]);
}

/** 会让主区变宽变窄的动画：侧栏列的 margin-left、.body 的 padding-left、右栏的 panel-in / panel-out。 */
function moving(event: TransitionEvent | AnimationEvent): string | null {
  const target = event.target;
  if (!(target instanceof HTMLElement)) return null;
  if (event instanceof AnimationEvent)
    return event.animationName === "panel-in" || event.animationName === "panel-out" ? "pane" : null;
  if (event.propertyName === "margin-left" && target.classList.contains("sidebar-column")) return "sidebar";
  if (event.propertyName === "padding-left" && target.classList.contains("body")) return "body";
  return null;
}

function rootSpace2(): number {
  const value = Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--space-2"));
  return Number.isFinite(value) ? value : 8;
}

/** 侧栏收起 / 右栏关闭后主区最多能到多宽（宽窗口：body 内宽 − 侧栏（收起时为 0）− 左右留白 − 仍停靠的右栏）。 */
function maxPanelWidth(panel: HTMLElement, includeRight: boolean): number {
  const body = panel.parentElement;
  if (body === null) return panel.clientWidth;
  const app = document.getElementById("app");
  const drawer = app?.dataset.drawer === "true";
  const hidden = app?.dataset.sidebar === "hidden";
  const sidebar = body.querySelector<HTMLElement>(".sidebar-column");
  const side = !drawer && sidebar !== null && !hidden ? sidebar.offsetWidth : 0;
  const bodyStyle = getComputedStyle(body);
  const padLeft = hidden && !drawer ? rootSpace2() : Number.parseFloat(bodyStyle.paddingLeft) || 0;
  const padRight = Number.parseFloat(bodyStyle.paddingRight) || 0;
  let right = 0;
  if (includeRight) {
    const pane = paneOf(panel);
    if (pane !== null) {
      const style = getComputedStyle(pane);
      const marginRight = Number.parseFloat(style.marginRight) || 0;
      // 只有停靠着的右栏占宽；缩在窗口外 / 正在关闭的不算。
      if (marginRight > -100) right = pane.offsetWidth + (Number.parseFloat(style.marginLeft) || 0) + marginRight;
    }
  }
  return Math.max(panel.clientWidth, body.clientWidth - side - padLeft - padRight - right);
}

function backdropLayer(panel: HTMLElement): HTMLElement | null {
  return panel.querySelector<HTMLElement>(":scope > .panel-backdrop");
}

function freezeBackdrop(panel: HTMLElement, grow: boolean, includeRight: boolean): void {
  const layer = backdropLayer(panel);
  if (layer === null) return;
  const width = grow ? maxPanelWidth(panel, includeRight) : panel.clientWidth;
  const height = panel.clientHeight;
  if (width <= 0 || height <= 0) return;
  layer.style.inset = "auto 0 0 auto";
  layer.style.width = `${Math.round(width)}px`;
  layer.style.height = `${Math.round(height)}px`;
}

function unfreezeBackdrop(panel: HTMLElement | null): void {
  if (panel === null) return;
  const layer = backdropLayer(panel);
  if (layer === null) return;
  layer.style.removeProperty("inset");
  layer.style.removeProperty("width");
  layer.style.removeProperty("height");
}

/** 动画中途元素被卸掉（换成另一个右栏面板）时不会有 end / cancel 事件：到点自己放开。比 --dur-pane（180ms）宽裕。 */
const holdFallbackMs = 500;

/** 侧栏、右栏开合动画放着的时候占住对话列宽，放完（或中途取消）放开。 */
export function usePaneColumnHold(main: RefObject<HTMLElement | null>): void {
  useEffect(() => {
    const body = main.current?.parentElement;
    if (body == null) return;
    const releases = new Map<string, () => void>();
    let frozen = false;
    const release = (key: string) => {
      const done = releases.get(key);
      if (done === undefined) return;
      releases.delete(key);
      done();
      if (releases.size === 0 && frozen) {
        frozen = false;
        unfreezeBackdrop(main.current);
      }
    };
    const start = (event: TransitionEvent | AnimationEvent) => {
      const key = moving(event);
      if (key === null || releases.has(key)) return;
      const panel = main.current;
      if (!frozen && panel !== null) {
        const isPane = key === "pane" && event instanceof AnimationEvent;
        const grow = isPane
          ? event.animationName === "panel-out"
          : document.getElementById("app")?.dataset.sidebar === "hidden";
        freezeBackdrop(panel, grow, !(isPane && event.animationName === "panel-out"));
        frozen = true;
      }
      const unhold = holdPaneMotion();
      const timer = setTimeout(() => release(key), holdFallbackMs);
      releases.set(key, () => {
        clearTimeout(timer);
        unhold();
      });
    };
    const end = (event: TransitionEvent | AnimationEvent) => {
      const key = moving(event);
      if (key !== null) release(key);
    };
    body.addEventListener("transitionrun", start);
    body.addEventListener("transitionend", end);
    body.addEventListener("transitioncancel", end);
    body.addEventListener("animationstart", start);
    body.addEventListener("animationend", end);
    body.addEventListener("animationcancel", end);
    return () => {
      body.removeEventListener("transitionrun", start);
      body.removeEventListener("transitionend", end);
      body.removeEventListener("transitioncancel", end);
      body.removeEventListener("animationstart", start);
      body.removeEventListener("animationend", end);
      body.removeEventListener("animationcancel", end);
      for (const key of [...releases.keys()]) release(key);
      if (frozen) {
        frozen = false;
        unfreezeBackdrop(main.current);
      }
    };
  }, [main]);
}
