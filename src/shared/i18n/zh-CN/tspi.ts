import type { MessageEntry } from "../index.ts";

// TSP 交互节点（picker、prefs、toast 等）自带的少量文案；omp 发来的文字原样显示，不在这里。
export const tspi = {
  nothingToPreview: "没有可预览的内容",
  searchPlaceholder: "搜索{noun}…",
  noYet: "还没有{noun}",
  noMatch: "没有匹配的{noun}",
  clearSearch: "清除搜索",
  retry: "重试",
  keep: "保留",
  delete: "删除",
  close: "关闭",
  countOf: "{shown} / {total}",
  searchSettings: "搜索设置",
  nothingToSet: "这里没有可设置的项",
  noSettingsMatch: "没有匹配“{query}”的设置",
  reset: "重置",
  changedFromDefault: "与默认值不同",
  changedFromDefaultTo: "默认值：{value}",
  changedCount: "{count} 项与默认值不同",
  notSet: "未设置",
  decrease: "减少",
  increase: "增加",
  dismiss: "关闭通知",
  // Auto-QA 上报征求同意（owner request）：omp 只给一行搞笑话，这里把门讲清楚。
  autoQaTag: "omp 问题上报（Auto-QA）· 征求同意",
  autoQaIntro: "你的 AI 认为某个内置工具出了问题，想向 omp 官方提交一份问题反馈。",
  autoQaSend: "将发送以下内容（工具名 + AI 写的问题描述，不含你的对话内容）：",
  autoQaChoice: "Yes = 发送，且以后同类反馈不再询问；No = 不发送，并关闭这个功能。",
  autoQaReview: "之后可在终端运行 omp grievances 查看或删除这些记录。",
} satisfies Record<string, MessageEntry>;
