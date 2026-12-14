// omp 的 Auto-QA 问题上报（`report_issue`）征求同意：认出这个门，取出「将发送的内容」。
//
// omp 19 发来的是 picker（`showCollabAwareSelector(…, { kind: "permission" })`，omp 19.4.8 实测）：
// title = 随机搞笑话的第一行，subtitle = 其余行，形如：
//   Mail it to the devs? Just the tool name + the grievance, nothing personal.
//
//   Tool: <工具> (<来源>)
//   <AI 写的问题描述>
//   Model: <模型> · omp <版本>
//
//   Yes also sends later reports without asking; review them with `omp grievances`.
// 最后一句固定（和随机开头无关），拿它当指纹。studio 的 md picker 默认只把 subtitle 当悬停提示
// （Picker.tsx 的 `.sub` 只在 size ≠ md 时画），所以 Picker 用这里的结果把门讲清楚（owner request）。

/** 固定尾注的指纹：每一份征求同意都有，普通 picker 不会出现。 */
const TAIL = /review them with [`'"]?omp grievances/;

/** subtitle 是上报征求同意时返回「将发送的内容」（Tool / 描述 / Model 那一段，原样）；否则 null。 */
export function autoQaConsentReport(subtitle: string): string | null {
  const text = subtitle.trim();
  if (!TAIL.test(text)) return null;
  const block = text.split(/\n\s*\n/).find((part) => /^Tool: /m.test(part));
  return (block ?? text).trim();
}
