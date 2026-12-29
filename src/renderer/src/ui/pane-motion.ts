// 主区逐帧变宽变窄的期间：侧栏 / 右栏开合动画、拖对话列宽（app/right-panel-slide.ts 的 usePaneColumnHold、ColumnResizer.tsx）。
// 期间主区里大量 ResizeObserver 会每帧触发：吸底跟随 / 滚动条 / 代码夹紧（flushSync）/ 对话线 / 状态条 / 表格列 / 布局过渡。
// 它们逐帧读排版（甚至同步重渲染）会把变宽变窄拖慢；这里统一占住，各观察者在 held 时只记 pending，放完（paneMotionHeld 为 false）再量一次。
let dragging = false;
let holds = 0;
const settled = new Set<() => void>();

/** 正在拖对话列、或侧栏 / 右栏正在开合：列宽一直在变。 */
export function paneMotionHeld(): boolean {
  return dragging || holds > 0;
}

/** 不再被拖 / 开合动画占着时调用（量一次）；返回取消订阅。 */
export function onPaneMotionSettled(listener: () => void): () => void {
  settled.add(listener);
  return () => {
    settled.delete(listener);
  };
}

/** 开合动画开始时占住，返回放开（只放一次）。 */
export function holdPaneMotion(): () => void {
  holds += 1;
  let done = false;
  return () => {
    if (done) return;
    done = true;
    holds -= 1;
    notify();
  };
}

/** 拖对话列宽开始 / 结束；结束时同样通知一次。 */
export function setColumnDragHeld(next: boolean): void {
  dragging = next;
  if (!next) notify();
}

function notify(): void {
  if (paneMotionHeld()) return;
  for (const listener of [...settled]) listener();
}
