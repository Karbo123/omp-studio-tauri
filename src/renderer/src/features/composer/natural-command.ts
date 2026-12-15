// OMP Studio 的用户自然语言控制：把输入框里**用户自己提交的整句命令**解析成封闭的设置操作。
// 安全边界（docs/architecture/natural-commands.md）：
// - 只有渲染进程的发送路径（Composer.sendDraft / DraftComposer.send）调用它；从不解析 omp 的消息、
//   模型输出、思考链、工具调用或 TSP 节点；也不把命令注册成模型可调用的工具。
// - 模式必须覆盖整条消息（整句 anchor），问句 / 夹着别的请求的句子一律不匹配，继续按普通消息发送。
// - 解析器的结果只包含封闭的 kind；执行层走已有的类型化 IPC，不传自由命令给 omp。
import type { ApprovalMode, TaskThinkingLevel } from "../../../../shared/ipc.ts";

export type NaturalToggleName = "skillful" | "extendedContext" | "advisor" | "computer";

export type NaturalCommand =
  | { kind: "model"; target: string }
  | { kind: "effort"; requested: string }
  | { kind: "mode"; mode: "plan" | "build" }
  | { kind: "approval"; requested: string }
  | { kind: "dynamicWorkflow"; on: boolean }
  | { kind: "sessionToggle"; name: NaturalToggleName; on: boolean };

const TRAILING_PUNCTUATION = /[。.!！]+$/u;
const MAX_COMMAND_CHARS = 400;

/** 去掉礼貌前缀 / 句末感叹号；保留问句和内部标点，问句一律不当作命令。 */
function normalize(input: string): string | null {
  let text = input.trim();
  if (text === "" || text.startsWith("/") || text.startsWith("!") || /[\r\n]/.test(text)) return null;
  if (/[?？]/.test(text)) return null;
  text = text.replace(TRAILING_PUNCTUATION, "").trim();
  // 中文问句常不带问号（「…好吗」「…吗」）；这类不是命令。
  if (/(?:吗|嘛|呢|好不好|好吗|行吗|行不行|可以吗|对不对|是吧)$/u.test(text)) return null;
  // 可选的口头礼貌前缀（「请把…」「请你帮我…」「麻烦您…」「帮我把…」「please …」）。
  text = text.replace(/^(?:(?:请|麻烦)\s*(?:你|您)?\s*)?(?:帮我|帮忙|给我)?\s*/u, "").trim();
  text = text.replace(/^(?:please[,\s]+)+/i, "").trim();
  if (text === "" || text.length > MAX_COMMAND_CHARS) return null;
  return text;
}

/** 目标值里夹着「然后 / 帮我 / 继续」等后续请求：不是纯设置命令，不拦截（避免只执行半句）。 */
const TRAILING_REQUEST =
  /(?:然后|并且|以及|顺便|接着|之后再|后帮|再帮|帮我|请帮|继续(?:做|写|分析|执行)?$|为什么|怎么|如何|是否|什么|多少|哪个|哪一|哪项|咋|啥|\b(?:is|are|was|were|will|would|can|could|should|and|but|because|then|please|after|before|to|what|which|why|how|when|where|who)\b)/iu;

const QUOTE_PAIRS: readonly (readonly [string, string])[] = [
  ['"', '"'],
  ["'", "'"],
  ["`", "`"],
  ["“", "”"],
  ["‘", "’"],
  ["「", "」"],
  ["『", "』"],
  ["《", "》"],
];

/** 去掉目标值外层引号 / 句末标点；目标是空串时返回 null。 */
function cleanValue(raw: string): string | null {
  let text = raw.trim();
  for (const [open, close] of QUOTE_PAIRS) {
    if (text.length > open.length + close.length && text.startsWith(open) && text.endsWith(close)) {
      text = text.slice(open.length, -close.length).trim();
      break;
    }
  }
  text = text.replace(TRAILING_PUNCTUATION, "").trim();
  return text === "" ? null : text;
}

function cleanModelTarget(raw: string): string | null {
  let text = cleanValue(raw);
  if (text === null) return null;
  // 中文口语常把「模型」放在名字后面（「切换模型为 DeepSeek V4.1 Flash 模型」）。
  text = text.replace(/\s*模型$/u, "").trim();
  return text === "" ? null : text;
}

const THINKING_ALIASES: Readonly<Record<string, TaskThinkingLevel>> = {
  auto: "auto",
  自动: "auto",
  自动选择: "auto",
  off: "off",
  关: "off",
  关闭: "off",
  关掉: "off",
  禁用: "off",
  无: "off",
  minimal: "minimal",
  min: "minimal",
  最低: "minimal",
  极小: "minimal",
  最少: "minimal",
  low: "low",
  低: "low",
  较低: "low",
  轻度: "low",
  medium: "medium",
  mid: "medium",
  中: "medium",
  中等: "medium",
  中档: "medium",
  中等强度: "medium",
  中等级: "medium",
  high: "high",
  高: "high",
  较高: "high",
  高档: "high",
  高强度: "high",
  高等级: "high",
  xhigh: "xhigh",
  "extra high": "xhigh",
  extrahigh: "xhigh",
  "extra-high": "xhigh",
  超高: "xhigh",
  很高: "xhigh",
  极高: "xhigh",
  max: "max",
  maximum: "max",
  最高: "max",
  最大: "max",
  极限: "max",
  最高档: "max",
  最高强度: "max",
  最大档: "max",
  最大强度: "max",
  满档: "max",
  最强: "max",
  最强档: "max",
};

/** 思考强度口语 / 英文 / 中文别名 → omp 档位；认不出（含空串）为 null。 */
export function resolveThinkingAlias(raw: string): TaskThinkingLevel | null {
  const cleaned = cleanValue(raw);
  if (cleaned === null) return null;
  const key = cleaned.toLowerCase().replace(/\s+/g, " ").trim();
  return THINKING_ALIASES[key] ?? null;
}

const APPROVAL_ALIASES: Readonly<Record<string, ApprovalMode>> = {
  "always-ask": "always-ask",
  "always ask": "always-ask",
  alwaysask: "always-ask",
  ask: "always-ask",
  询问: "always-ask",
  总是询问: "always-ask",
  一直询问: "always-ask",
  每次询问: "always-ask",
  都询问: "always-ask",
  "always-ask-cached": "always-ask-cached",
  "always ask cached": "always-ask-cached",
  "ask and remember": "always-ask-cached",
  询问并记住: "always-ask-cached",
  每次都问: "always-ask-cached",
  记住批准: "always-ask-cached",
  write: "write",
  "auto write": "write",
  自动写入: "write",
  自动写: "write",
  写入自动: "write",
  yolo: "yolo",
  "full auto": "yolo",
  "full-auto": "yolo",
  fullauto: "yolo",
  全自动: "yolo",
  完全自动: "yolo",
  免审批: "yolo",
  无需审批: "yolo",
  自动批准: "yolo",
};

/** 审批模式口语 / 英文 / 中文别名 → omp 的 tools.approvalMode；认不出为 null。 */
export function resolveApprovalAlias(raw: string): ApprovalMode | null {
  const cleaned = cleanValue(raw);
  if (cleaned === null) return null;
  const key = cleaned.toLowerCase().replace(/\s+/g, " ").trim();
  return APPROVAL_ALIASES[key] ?? null;
}

// ───────── 各命令的整句模式 ─────────

// 「把我们的模型 / 把当前会话的模型 / 把模型的推理档位」里允许的主语 / 所有格。
const POSSESSIVE_SCOPE = "(?:(?:当前|本|这个|该|我们|咱们|我|你|您)(?:\\s*的)?\\s*)?";
const SESSION_SCOPE = "(?:会话(?:\\s*的)?\\s*)?";
const MODEL_SCOPE = `${POSSESSIVE_SCOPE}${SESSION_SCOPE}模型`;
/** 思考强度 / 审批等设置前可以带「模型(的)」或所有格，例如「把模型的推理档位改为高」。 */
const SETTING_SCOPE = `${POSSESSIVE_SCOPE}${SESSION_SCOPE}(?:模型(?:\\s*的)?\\s*)?`;
const MODEL_SET_FORMS =
  "(?:切换为|切换成|切换到|切换至|修改为|修改成|修改到|调整为|调整到|调整成|调为|调到|调成|更改成|更改为|改为|改成|改到|设置为|设成|设到|设为|换成|换为|换到|变成|变更为|变为)";
const MODEL_LEAD_VERBS = "(?:切换|更换|换|更改|变更|修改|调整|改|设置|设|选择|选用)";

const MODEL_PATTERNS: readonly RegExp[] = [
  new RegExp(`^(?:把|将)\\s*${MODEL_SCOPE}\\s*${MODEL_SET_FORMS}\\s*(.+)$`, "i"),
  new RegExp(
    `^${MODEL_LEAD_VERBS}\\s*${MODEL_SCOPE}\\s*(?:为|成|到|至|:|：|=)\\s*(.+)$`,
    "i",
  ),
  new RegExp(`^${MODEL_LEAD_VERBS}\\s*${MODEL_SCOPE}\\s+(.+)$`, "i"),
  new RegExp(`^(?:切换|更换|换|更改|变更|修改|调整|改)\\s*(?:到|为|成|至)\\s*${MODEL_SCOPE}\\s*(.+)$`, "i"),
  new RegExp(`^(?:换|更换)个?\\s*${MODEL_SCOPE}\\s*(?:为|成|到|至|:|：|=)?\\s*(.+)$`, "i"),
  new RegExp(`^(?:使用|用)\\s*${MODEL_SCOPE}\\s+(.+)$`, "i"),
  new RegExp(`^模型\\s*(?:${MODEL_SET_FORMS}|为|到|成|:|：|=)\\s*(.+)$`, "i"),
  /^(?:switch|change|set|modify|update)\s+(?:the\s+)?(?:current\s+|session\s+|our\s+)?model\s+(?:to|as|:|=)\s*(.+)$/i,
  /^(?:switch|change|move|modify|update)\s+(?:to|over\s+to)\s+(?:the\s+)?(?:current\s+|session\s+|our\s+)?model\s+(.+)$/i,
  /^use\s+(?:the\s+)?(?:current\s+|session\s+|our\s+)?model\s+(.+)$/i,
  /^model\s+(?:to|as|:|=)\s*(.+)$/i,
];

const EFFORT_KEYWORD =
  "(?:thinking\\s*(?:effort|level|strength)?|reasoning\\s*(?:effort|level|strength)?|effort|思考(?:强度|级别|等级|档位)?|推理(?:强度|级别|等级|档位)?|思维(?:强度|级别|等级|档位)?)";
const EFFORT_SET_FORMS =
  "(?:切换为|切换成|切换到|切换至|调整为|调整到|调整成|调为|调到|调成|修改为|修改成|修改到|更改为|更改成|改为|改成|改到|设置为|设成|设到|设为|变成|变为|:|：|=)";
const EFFORT_EXPLICIT_PATTERNS: readonly RegExp[] = [
  new RegExp(`^(?:把|将)\\s*${SETTING_SCOPE}\\s*${EFFORT_KEYWORD}\\s*${EFFORT_SET_FORMS}\\s*(.+)$`, "i"),
  new RegExp(`^(?:把|将)\\s*${SETTING_SCOPE}\\s*${EFFORT_KEYWORD}\\s*为(?!什么|啥|何)\\s*(.+)$`, "i"),
  new RegExp(
    `^(?:切换|调整|更改|变更|修改|改|设置|设)\\s*${SETTING_SCOPE}\\s*${EFFORT_KEYWORD}\\s*${EFFORT_SET_FORMS}\\s*(.+)$`,
    "i",
  ),
  new RegExp(
    `^(?:切换|调整|更改|变更|修改|改|设置|设)\\s*${SETTING_SCOPE}\\s*${EFFORT_KEYWORD}\\s*为(?!什么|啥|何)\\s*(.+)$`,
    "i",
  ),
  new RegExp(`^${SETTING_SCOPE}${EFFORT_KEYWORD}\\s*${EFFORT_SET_FORMS}\\s*(.+)$`, "i"),
  // 中文「思考强度为中等」：`为` 后面不能跟疑问词（避免吞掉「思考强度为什么…」）；「到 / 成」要求空白隔开（避免「到底…」）。
  new RegExp(`^${SETTING_SCOPE}${EFFORT_KEYWORD}\\s*为(?!什么|啥|何)\\s*(.+)$`, "i"),
  new RegExp(`^${SETTING_SCOPE}${EFFORT_KEYWORD}\\s*(?:到|成)\\s+(.+)$`, "i"),
  /^(?:set|change|switch|adjust|modify|update)\s+(?:the\s+)?(?:current\s+|session\s+|our\s+)?(?:model(?:'s)?\s+)?(?:thinking\s*(?:effort|level|strength)?|reasoning\s*(?:effort|level|strength)?|effort)\s+(?:to|as)\s*(.+)$/i,
];
/** 短形式（`effort high` / `thinking effort low`）：只在后面已经是已知档位时才认，免得吞掉普通句子。 */
const EFFORT_SHORT_PATTERNS: readonly RegExp[] = [
  new RegExp(`^${SETTING_SCOPE}${EFFORT_KEYWORD}\\s+(.+)$`, "i"),
  /^(?:thinking\s*(?:effort|level|strength)?|reasoning\s*(?:effort|level|strength)?|effort)\s*(?:to|as|:|=)\s*(.+)$/i,
  new RegExp(`^${SETTING_SCOPE}${EFFORT_KEYWORD}\\s*[:：=]\\s*(.+)$`, "i"),
];

const PLAN_ON_PATTERNS: readonly RegExp[] = [
  /^(?:进入|开启|启用|打开|开|切换到|切到|切换至|切至|去|用|使用|回到|返回|切回)\s*(?:plan|计划)(?:\s*模式)?$/i,
  /^(?:enter|enable|turn\s+on|switch\s+to|go\s+to|use|start|activate)\s+(?:the\s+)?plan(?:\s+mode)?$/i,
];
const BUILD_ON_PATTERNS: readonly RegExp[] = [
  /^(?:退出|离开|关闭|关掉|禁用|停用|取消)\s*(?:plan|计划)(?:\s*模式)?$/i,
  /^(?:进入|开启|启用|打开|开|切换到|切到|切换至|切至|回到|返回|切回|用|使用)\s*(?:build|构建|普通|正常|默认)(?:\s*模式)?$/i,
  /^(?:exit|leave|turn\s+off|disable|stop|end)\s+plan(?:\s+mode)?$/i,
  /^(?:enter|enable|turn\s+on|switch\s+to|go\s+to|back\s+to|return\s+to|use|start)\s+(?:the\s+)?(?:build|normal|default)(?:\s+mode)?$/i,
];

const APPROVAL_KEYWORD =
  "(?:权限|权限模式|审批|审批模式|permission(?:s)?|permission\\s+mode|approval(?:\\s+mode)?)";
const APPROVAL_SET_FORMS =
  "(?:切换为|切换成|切换到|切换至|调整为|调整到|改为|改成|设置为|设为|变成|:|：|=)";
const APPROVAL_PATTERNS: readonly RegExp[] = [
  new RegExp(`^(?:把|将)\\s*(?:当前|项目|全局)?\\s*${APPROVAL_KEYWORD}\\s*${APPROVAL_SET_FORMS}\\s*(.+)$`, "i"),
  new RegExp(`^(?:把|将)\\s*(?:当前|项目|全局)?\\s*${APPROVAL_KEYWORD}\\s*为(?!什么|啥|何)\\s*(.+)$`, "i"),
  new RegExp(
    `^(?:切换|调整|更改|变更|改|设置|设)\\s*(?:当前|项目|全局)?\\s*${APPROVAL_KEYWORD}\\s*${APPROVAL_SET_FORMS}\\s*(.+)$`,
    "i",
  ),
  new RegExp(
    `^(?:切换|调整|更改|变更|改|设置|设)\\s*(?:当前|项目|全局)?\\s*${APPROVAL_KEYWORD}\\s*为(?!什么|啥|何)\\s*(.+)$`,
    "i",
  ),
  new RegExp(`^${APPROVAL_KEYWORD}\\s*${APPROVAL_SET_FORMS}\\s*(.+)$`, "i"),
  new RegExp(`^${APPROVAL_KEYWORD}\\s*为(?!什么|啥|何)\\s*(.+)$`, "i"),
  new RegExp(`^${APPROVAL_KEYWORD}\\s*(?:到|成)\\s+(.+)$`, "i"),
  /^(?:set|change|switch|adjust)\s+(?:the\s+)?(?:permission|permissions|permission\s+mode|approval|approval\s+mode)\s+(?:to|as)\s*(.+)$/i,
];
/** 短形式（`permission yolo` / `审批模式 自动写入`）：同样是已知档位才认。 */
const APPROVAL_SHORT_PATTERNS: readonly RegExp[] = [
  /^(?:permission|permissions|permission\s+mode|approval|approval\s+mode)\s+(?:to|as)\s+(.+)$/i,
  /^(?:permission|permissions|permission\s+mode|approval|approval\s+mode)\s*[:：=]\s*(.+)$/i,
  /^(?:permission|permissions|permission\s+mode|approval|approval\s+mode)\s+(.+)$/i,
  new RegExp(`^${APPROVAL_KEYWORD}\\s*(?:为|成)\\s+(.+)$`, "i"),
  new RegExp(`^${APPROVAL_KEYWORD}\\s*(?:to|as|:|=)\\s*(.+)$`, "i"),
];

const DYNAMIC_WORKFLOW_KEYWORD =
  "(?:(?:OMP\\s+)?dynamic[\\s-]*workflows?|动态\\s*workflow|动态工作流|(?:OMP\\s+)?workflow\\s*插件|动态\\s*workflow\\s*插件)(?:\\s*(?:插件|plugin|功能|开关|设置|feature|setting))?";
const DYNAMIC_WORKFLOW_PATTERNS: readonly RegExp[] = [
  new RegExp(`^(开启|打开|启用|关闭|关掉|禁用|停用|取消|开|关)\\s*${DYNAMIC_WORKFLOW_KEYWORD}$`, "i"),
  new RegExp(`^(?:把|将)\\s*${DYNAMIC_WORKFLOW_KEYWORD}\\s*(开启|打开|启用|关闭|关掉|禁用|停用|取消|开|关)$`, "i"),
  new RegExp(`^(enable|turn\\s+on|switch\\s+on|disable|turn\\s+off|switch\\s+off)\\s+(?:the\\s+)?${DYNAMIC_WORKFLOW_KEYWORD}$`, "i"),
  new RegExp(`^(?:turn)\\s+(?:the\\s+)?${DYNAMIC_WORKFLOW_KEYWORD}\\s+(on|off)$`, "i"),
];

const SESSION_TOGGLES: readonly { name: NaturalToggleName; pattern: RegExp }[] = [
  {
    name: "extendedContext",
    pattern: /(?:extended[\s-]*context|扩展\s*(?:context|上下文)|更大(?:的)?(?:上下文|context)|大上下文)/i,
  },
  { name: "skillful", pattern: /(?:skillful|skill\s*listing|skill\s*清单|技能清单|技能列表)/i },
  { name: "advisor", pattern: /(?:advisor|顾问模型|顾问)/i },
  { name: "computer", pattern: /(?:computer\s*use|computer|电脑操作|电脑使用|操作电脑|控制电脑)/i },
];
const ENABLE_WORDS = "开启|打开|启用|开|enable|turn\\s+on|switch\\s+on";
const DISABLE_WORDS = "关闭|关掉|禁用|停用|取消|关|disable|turn\\s+off|switch\\s+off";

function onOffWord(word: string): boolean | null {
  const lower = word.toLowerCase().replace(/\s+/g, " ");
  if (/^(?:开启|打开|启用|开|enable|turn on|switch on)$/u.test(lower)) return true;
  if (/^(?:关闭|关掉|禁用|停用|取消|关|disable|turn off|switch off)$/u.test(lower)) return false;
  return null;
}

function matchSessionToggle(text: string): NaturalCommand | null {
  for (const toggle of SESSION_TOGGLES) {
    const key = toggle.pattern.source;
    const on = new RegExp(`^(?:${ENABLE_WORDS})\\s*(?:the\\s+)?${key}$`, "i").exec(text);
    if (on) return { kind: "sessionToggle", name: toggle.name, on: true };
    const off = new RegExp(`^(?:${DISABLE_WORDS})\\s*(?:the\\s+)?${key}$`, "i").exec(text);
    if (off) return { kind: "sessionToggle", name: toggle.name, on: false };
    const after = new RegExp(`^(?:把|将)\\s*(?:the\\s+)?${key}\\s*(?:${ENABLE_WORDS}|${DISABLE_WORDS})$`, "i").exec(text);
    if (after) {
      const tail = after[0].trim();
      const enabled = new RegExp(`(?:${ENABLE_WORDS})$`, "i").test(tail);
      return { kind: "sessionToggle", name: toggle.name, on: enabled };
    }
  }
  return null;
}

/**
 * 解析一条用户输入的自然语言 Studio 命令；不匹配返回 null（照常作为普通消息发给 omp）。
 * 只有整条消息是一个明确祈使命令才返回结果；问句 / 带后续正文 / 讨论性的句子都不匹配。
 */
export function parseNaturalCommand(input: string): NaturalCommand | null {
  const text = normalize(input);
  if (text === null) return null;

  for (const pattern of PLAN_ON_PATTERNS) if (pattern.test(text)) return { kind: "mode", mode: "plan" };
  for (const pattern of BUILD_ON_PATTERNS) if (pattern.test(text)) return { kind: "mode", mode: "build" };

  for (const pattern of DYNAMIC_WORKFLOW_PATTERNS) {
    const match = pattern.exec(text);
    if (!match) continue;
    const verb = match[1] ?? "";
    const on = onOffWord(verb);
    if (on !== null) return { kind: "dynamicWorkflow", on };
  }

  const toggle = matchSessionToggle(text);
  if (toggle !== null) return toggle;

  for (const pattern of MODEL_PATTERNS) {
    const match = pattern.exec(text);
    if (!match) continue;
    const target = cleanModelTarget(match[1] ?? "");
    if (target !== null && !TRAILING_REQUEST.test(target)) return { kind: "model", target };
  }

  for (const pattern of EFFORT_EXPLICIT_PATTERNS) {
    const match = pattern.exec(text);
    if (!match) continue;
    const requested = cleanValue(match[1] ?? "");
    if (requested !== null && !TRAILING_REQUEST.test(requested)) return { kind: "effort", requested };
  }
  for (const pattern of EFFORT_SHORT_PATTERNS) {
    const match = pattern.exec(text);
    if (!match) continue;
    const requested = cleanValue(match[1] ?? "");
    if (requested !== null && !TRAILING_REQUEST.test(requested) && resolveThinkingAlias(requested) !== null) {
      return { kind: "effort", requested };
    }
  }

  for (const pattern of APPROVAL_PATTERNS) {
    const match = pattern.exec(text);
    if (!match) continue;
    const requested = cleanValue(match[1] ?? "");
    if (requested !== null && !TRAILING_REQUEST.test(requested)) return { kind: "approval", requested };
  }
  for (const pattern of APPROVAL_SHORT_PATTERNS) {
    const match = pattern.exec(text);
    if (!match) continue;
    const requested = cleanValue(match[1] ?? "");
    if (requested !== null && !TRAILING_REQUEST.test(requested) && resolveApprovalAlias(requested) !== null) {
      return { kind: "approval", requested };
    }
  }

  return null;
}
