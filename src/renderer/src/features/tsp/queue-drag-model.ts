/** 同类型（插话 / 稍后）排队消息至少两条才允许拖拽重排；只有一条时拖动没有意义。 */
export function canReorderQueueKind(entries: readonly { readonly followUp: boolean }[], followUp: boolean): boolean {
  let count = 0;
  for (const entry of entries) {
    if (entry.followUp !== followUp) continue;
    count += 1;
    if (count > 1) return true;
  }
  return false;
}
