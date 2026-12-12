// Context 详情的一行预览：前缀只留辨认需要的最少信息，正文优先。
// - 系统块已经由紫色分类表示，标签收成 #1 / #2。
// - 消息类型收成 dev / user / reply / think / tool。
// - 内置工具正文开头的 `builtin · <builtin:read>`、工具调用的 call id 和时间戳在预览里去掉；
//   复制仍然用原始全文（调用方传 entry.text 给复制，不经过这里）。
// 这些都是显示层清洗，不改变 IPC 数据。

const SYSTEM_BLOCK = /^System Block\s+(\d+)$/i;
const MESSAGE = /^(.+?)\s*·\s*message\s+\d+$/i;
const BUILTIN_PREFIX = /^builtin\s*·\s*<builtin:[^>]+>\s*/i;
const CALL_PREFIX = /^call_[0-9a-f]+\|fc_[0-9a-f]+\s*/i;
const TIMESTAMP_PREFIX =
  /^\d{4}\/\d{1,2}\/\d{1,2}\s+(?:(?:上午|下午)\s*)?\d{1,2}:\d{2}(?:\s*(?:AM|PM))?\s*/i;

export function compactContextLabel(label: string): string {
  const system = SYSTEM_BLOCK.exec(label);
  const block = system?.[1];
  if (block !== undefined) return `#${block}`;
  const message = MESSAGE.exec(label);
  const role = message?.[1]?.trim();
  if (role !== undefined) {
    if (/^developer$/i.test(role)) return "dev";
    if (/^user$/i.test(role)) return "user";
    if (/^text$/i.test(role)) return "reply";
    if (/^Thinking\b/i.test(role)) return "think";
    if (/^tool\b/i.test(role)) return "tool";
    return role;
  }
  return label;
}

/** 正文压成一行：换行显示成 ↵，制表符显示成 →，其余空白归一。 */
export function flattenContextText(text: string): string {
  const flat = text
    .replace(/\r\n?/g, "\n")
    .replace(/^\n+|\n+$/g, "")
    .replace(/\n/g, " ↵ ")
    .replace(/\t/g, " → ")
    .replace(/\s+/g, " ")
    .trim();
  return flat === "" ? "—" : flat;
}

/** 显示用正文：去掉内置工具 / 调用 id / 时间戳和重复的工具名，再压成一行。 */
export function contextPreview(text: string, label: string): string {
  let value = text.replace(BUILTIN_PREFIX, "").replace(CALL_PREFIX, "");
  value = value.replace(/^(?:\s*\n)+/, "");
  value = value.replace(TIMESTAMP_PREFIX, "");
  const compact = compactContextLabel(label);
  const firstBreak = value.indexOf("\n");
  const firstLine = (firstBreak === -1 ? value : value.slice(0, firstBreak)).trim();
  if (firstLine !== "" && (firstLine === label.trim() || firstLine === compact)) {
    value = firstBreak === -1 ? "" : value.slice(firstBreak + 1);
  }
  return flattenContextText(value);
}
