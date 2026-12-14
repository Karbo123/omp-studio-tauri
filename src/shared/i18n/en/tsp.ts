import type { MessageEntry } from "../index.ts";
import type { tsp as zhCN } from "../zh-CN/tsp.ts";

export const tsp = {
  layoutRegion: "Conversation",
  copyMarkdown: "Copy Markdown",
  copyPlainText: "Copy plain text",
  nodeMenu: "Actions",
  forkHere: "Fork into a new task from before this message",
  forkAfterAnswer: "Fork into a new task after this answer",
  editMessage: "Edit this message (put it in the input box)",
  queueEdit: "Edit",
  queueEditTitle: "Edit this queued message",
  queueSteering: "Steer",
  queueFollowUp: "Later",
  docComment: "Comment",
  docEditNote: "Edit comment",
  docDeleteNote: "Delete comment",
  docSource: "Markdown source",
  find: "Find in conversation",
  findPrev: "Previous",
  findNext: "Next",
  findClose: "Close find",
  preCompactionBanner: "Pre-compaction history below (read-only)",
  preCompactionPoint: "Compaction point · {tokens} tokens before",
  preCompactionPointBare: "Compaction point",
  preCompactionBranchSummary: "Branch summary",
} satisfies Record<keyof typeof zhCN, MessageEntry>;
