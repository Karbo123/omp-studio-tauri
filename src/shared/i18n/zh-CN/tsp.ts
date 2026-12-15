import type { MessageEntry } from "../index.ts";

// TSP 渲染器里 studio 自己的界面文案（对话区的无障碍名称、载入提示、studio 加在 omp 节点上的按钮）。
// 过程区里的内容（节点文字、"N more lines"、"No changes" 之类）不在这里：和 omp 终端一致，只有英文（features/tsp/labels.ts）。
export const tsp = {
  layoutRegion: "对话",
  copyMarkdown: "复制 Markdown",
  copyPlainText: "复制纯文本",
  /** 节点右键菜单（actions.menu）的无障碍名称。 */
  nodeMenu: "操作",
  forkHere: "从这条消息之前分叉出新任务",
  forkAfterAnswer: "从这条回答之后分叉出新任务",
  editMessage: "编辑这条消息（放进输入框）",
  copyMessage: "复制消息",
  rewindMessage: "回溯到这条消息…",
  queueSendNow: "立即",
  queueSendNowTitle: "立即发送这条排队消息（中断当前轮）",
  queueEdit: "编辑",
  queueEditTitle: "编辑这条排队消息",
  queueRemoveTitle: "移除这条排队消息",
  queueSteering: "插话",
  queueFollowUp: "稍后",
  queueIndexTitle: "第 {index} 条待发送消息",
  queueReorderHint: "拖动调整同类型排队消息的顺序",
  queueMore: "还有 {count} 条待发送",
  queueCollapse: "收起",
  /** doc 节点（计划评审正文）：选中文字后的批注按钮、批注输入框的名称和提交按钮。 */
  docComment: "批注",
  docEditNote: "修改批注",
  docDeleteNote: "删除批注",
  /** 就地编辑时 Markdown 原文输入框的无障碍名称。 */
  docSource: "Markdown 原文",
  /** 对话内查找条（Ctrl F）：输入框的占位和读屏名称、三个按钮。 */
  find: "在对话中查找",
  findPrev: "上一个",
  findNext: "下一个",
  findClose: "关闭查找",
  /** 压缩前历史：对话列最前面的历史区、压缩点分隔条和分支摘要。 */
  preCompactionBanner: "以下为压缩前历史，仅供查看",
  preCompactionPoint: "压缩点 · 压缩前 {tokens} token",
  preCompactionPointBare: "压缩点",
  preCompactionBranchSummary: "分支摘要",
  /** 构建会话顶部的批准计划卡片与 local:// 内部路径提示。 */
  planTitle: "已批准的计划书",
  planOpen: "打开计划书",
  planMissing: "文件不存在",
  planMissingTitle: "当前会话的 local 挂载里找不到计划书文件",
  localPathMissing: "找不到内部路径：{path}",
  /** 后台任务 / 子代理完成收据（omp.fleet.receipt）的 Studio 文案。 */
  receiptKind: "后台任务",
  receiptKindTitle: "子代理或后台作业完成后的通知",
  receiptDone: "已完成",
  receiptFailed: "失败",
  receiptStopped: "已停止",
  receiptShow: "查看输出",
  receiptRetry: "重新运行",
} satisfies Record<string, MessageEntry>;
