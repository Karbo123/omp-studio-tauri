import type { MessageEntry } from "../index.ts";
import type { tspi as zhCN } from "../zh-CN/tspi.ts";

export const tspi = {
  nothingToPreview: "Nothing to preview",
  searchPlaceholder: "Search {noun}…",
  noYet: "No {noun} yet",
  noMatch: "No {noun} match",
  clearSearch: "Clear search",
  retry: "Retry",
  keep: "Keep",
  delete: "Delete",
  close: "Close",
  countOf: "{shown} of {total}",
  searchSettings: "Search settings",
  nothingToSet: "Nothing to set here",
  noSettingsMatch: "No settings match “{query}”",
  reset: "Reset",
  changedFromDefault: "Changed from default",
  changedFromDefaultTo: "Default: {value}",
  changedCount: "{count} changed from default",
  notSet: "Not set",
  decrease: "Decrease",
  increase: "Increase",
  dismiss: "Dismiss",
  // Auto-QA report consent (owner request): omp sends only a jokey one-liner; spell the gate out.
  autoQaTag: "omp issue report (Auto-QA) · consent",
  autoQaIntro: "Your agent thinks one of its built-in tools misbehaved and wants to report it to the omp developers.",
  autoQaSend: "This will be sent (tool name + the agent's description; no conversation content):",
  autoQaChoice: "Yes = send it, and stop asking for later reports; No = don't send, and turn this reporting off.",
  autoQaReview: "Review or delete records later with `omp grievances` in a terminal.",
} satisfies Record<keyof typeof zhCN, MessageEntry>;
