// 覆盖式滚动条的纯度量逻辑：把滚动区的 scrollTop/scrollHeight/clientHeight 映射到视觉轨道高度。
// 对话页的轨道挂在主区面板上（含输入框），比滚动区自身高；滚到底时滑块底边必须贴轨道底边，
// 不能只按滚动区高度算，否则滑块会停在输入框上方。
export interface ScrollbarMetrics {
  thumbTop: number;
  thumbHeight: number;
  trackHeight: number;
  scrollable: boolean;
}

export const NO_SCROLLBAR: ScrollbarMetrics = { thumbTop: 0, thumbHeight: 0, trackHeight: 0, scrollable: false };

export function measureScrollbar(
  scrollHeight: number,
  clientHeight: number,
  scrollTop: number,
  trackHeight: number,
): ScrollbarMetrics {
  if (scrollHeight <= clientHeight + 1) return NO_SCROLLBAR;
  const track = trackHeight > 0 ? trackHeight : clientHeight;
  const thumbHeight = Math.min(track, Math.max(28, (clientHeight / scrollHeight) * track));
  const maxTop = Math.max(0, track - thumbHeight);
  const maxScroll = Math.max(1, scrollHeight - clientHeight);
  const thumbTop = Math.min(maxTop, Math.max(0, (scrollTop / maxScroll) * maxTop));
  return { thumbTop, thumbHeight, trackHeight: track, scrollable: true };
}
