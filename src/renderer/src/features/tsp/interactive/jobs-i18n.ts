// /jobs 弹窗（omp.overlay.jobs）里 omp 固定写死的界面文案中译；命令、输出、工具名和 id 原样保留。
import type { MessageKey, TFunction } from "../../../../../shared/i18n/index.ts";
import type { TspText } from "../../../../../shared/tsp/tsp.generated.ts";

const STATE_KEYS: Record<string, MessageKey> = {
  Running: "tspi.jobsStateRunning",
  Done: "tspi.jobsStateDone",
  Failed: "tspi.jobsStateFailed",
  Cancelled: "tspi.jobsStateCancelled",
  Canceled: "tspi.jobsStateCancelled",
  Cancelling: "tspi.jobsStateCancelling",
};

function mapText(text: TspText, fn: (value: string) => string): TspText {
  if (typeof text === "string") return fn(text);
  return text.map((span) => ({ ...span, t: fn(span.t) }));
}

function localizeState(text: string, t: TFunction): string {
  return text.replace(/\b(?:Running|Done|Failed|Cancelled|Canceled|Cancelling)\b/g, (word) => {
    const key = STATE_KEYS[word];
    return key === undefined ? word : t(key);
  });
}

function localizeSummary(text: string, t: TFunction): string {
  return text.replace(
    /\b(\d+)\s+(running|recent)\b/gi,
    (_whole: string, count: string, kind: string) =>
      t(kind.toLowerCase() === "running" ? "tspi.jobsRunning" : "tspi.jobsRecent", { count: Number(count) }),
  );
}

function plain(text: TspText): string {
  return typeof text === "string" ? text : text.map((span) => span.t).join("");
}

export function localizeJobText(role: string, text: TspText, t: TFunction): TspText {
  switch (role) {
    case "omp.jobs.state":
      return mapText(text, (value) => localizeState(value, t));
    case "omp.jobs.summary":
      return mapText(text, (value) => localizeSummary(value, t));
    case "omp.jobs.label":
      return plain(text).trim().toLowerCase() === "output" ? t("tspi.jobsOutput") : text;
    case "omp.jobs.nooutput":
      return plain(text).trim().toLowerCase() === "no output yet" ? t("tspi.jobsNoOutput") : text;
    default:
      return text;
  }
}

export function localizeJobKvKey(key: TspText | undefined, t: TFunction): TspText | undefined {
  if (key === undefined) return undefined;
  const label = plain(key).trim().toLowerCase();
  if (label === "directory" || label === "working directory") return t("tspi.jobsDirectory");
  if (label === "command") return t("tspi.jobsCommand");
  if (label === "output") return t("tspi.jobsOutput");
  return key;
}
