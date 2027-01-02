// 渲染进程 ↔ 主进程的全部契约。preload 按 StudioApi 逐个实现；主进程按 InvokeHandlers 注册并校验参数。
// 规则（docs/architecture/security.md「preload 和 IPC」）：一个函数只做一件事；渲染进程传来的每个参数都当不可信输入；
// 渲染进程不传路径，只传主进程发的 id。
import type {
  AvailableSlashCommand,
  Effort,
  GoalOp,
  ContextUsage,
  LoginProvider,
  LogoutAccount,
  NotifyType,
  PromptError,
  PromptStatus,
  SessionCredits,
  SlowModeScope,
  ConfiguredThinkingLevel,
  TodoPhase,
  TokenUsage,
} from "./omp-wire/rpc-wire.generated.ts";
import type { ThemePreference } from "./themes.ts";
import type { WorkflowRunView, WorkflowTriggerSettings } from "./workflows.ts";
import type {
  DraftGitInfo,
  GitBranches,
  GitCommitMessageResult,
  GitCommitResult,
  GitChangeStat,
  GitDiffArea,
  GitDiffContext,
  GitFileDiff,
  GitHunkRef,
  GitLastCommit,
  GitLinesRef,
  GitMergeResult,
  GitPullRequestInput,
  GitPullRequestResult,
  GitPushResult,
  GitStatus,
  GitSwitchResult,
  GitSwitchTarget,
  ReviewComment,
  TaskWorktreeInfo,
  WorktreeCleanupResult,
  WorktreeSetupInfo,
} from "./git.ts";
import type {
  CustomModelsFileInfo,
  CustomModelsOutcome,
  CustomProviderInput,
  EnvSource,
  FetchModelsOutcome,
  ProviderOverrideInput,
  FetchModelsRequest,
  ModelCapabilities,
} from "./custom-models.ts";
import type { BuiltinCommand, TaskCommand } from "./omp-output/index.ts";
import type { DiscoverEntry, DoctorCheck, PluginAction, PluginConfig, PluginsSnapshot } from "./omp-output/plugins.ts";
import type { SessionToggles } from "./omp-output/toggles.ts";
import type { SshHost, SshHostInput, SshScope } from "./omp-output/ssh.ts";
import type { SkillCandidate, SkillEntry, SkillScope, SkillTarget } from "./omp-output/skills.ts";
import type { McpEditInput, McpEditOutcome, McpEditScope, McpServerFile } from "./mcp-edit.ts";
import type { AgentMessage } from "./omp-wire/rpc-wire.generated.ts";
import type { BtwHistoryRecord, BtwUiEvent } from "./btw.ts";
import type { DocumentSnapshot, TspDocMessage } from "./tsp/document.ts";
import type { OmpKeybinding } from "./tsp/omp-keybindings.ts";
import type { ProviderKeyEnv } from "./provider-keys.ts";
import type { TspEvent } from "./tsp/tsp.generated.ts";
import type {
  PromptEnhanceOptions,
  PromptEnhanceResult,
  PromptEnhanceSettings,
  PromptEnhanceStreamEvent,
  PromptEnhanceTarget,
} from "./prompt-enhance.ts";
import type { PetSpend } from "./pet/model.ts";

// ───────── 标识 ─────────

/** 主进程生成的不透明 id。渲染进程只回传，不解析、不拼接。 */
export type TaskId = string & { readonly __brand: "TaskId" };
export type ProjectId = string & { readonly __brand: "ProjectId" };
/**
 * 应用内终端登录（设置 → Provider，docs/architecture/login.md "应用内登录"）的临时 omp 会话用的"任务 id"：它没有任务记录，只是让登录对话框
 * 复用 getTspSnapshot / sendTspEvent / sendTspKeys / tspBatch 这条 TSP 通道；主进程按它路由到登录会话，任务池不认识它。
 */
export const TERMINAL_LOGIN_ID = "terminal-login" as TaskId;

/**
 * 终端的键：任务终端用任务 id；新任务草稿的终端用 `new:<projectId|chats>`（草稿还没有任务 id）。
 * 草稿的目录由主进程按项目解析（无项目时是 chats 目录），渲染进程不传路径。
 */
export type DraftKey = `new:${string}`;
export type TerminalKey = TaskId | DraftKey;
/**
 * 终端标签页的键：`<TerminalKey><分隔符><标签 id>`。一个任务 / 草稿可以同时开多个终端标签；
 * 主进程按这个键各管一个 pty，按分隔符前的基础键解析 cwd，退出 / 归档 / 交接时按基础键整组处理。
 * 分隔符用 ASCII 单元分隔符，不会出现在任务 id 或草稿键里。
 */
export const TERMINAL_SLOT_SEP = "\u001f";
export type TerminalSlotKey = string & { readonly __brand: "TerminalSlotKey" };
export function terminalSlotKey(key: TerminalKey, tabId: string): TerminalSlotKey {
  return `${key}${TERMINAL_SLOT_SEP}${tabId}` as TerminalSlotKey;
}
/** 终端标签键对应的任务 / 草稿基础键（没有分隔符的原样返回）。 */
export function terminalSlotBase(key: string): TerminalKey {
  const at = key.lastIndexOf(TERMINAL_SLOT_SEP);
  return (at < 0 ? key : key.slice(0, at)) as TerminalKey;
}
/** 终端标签键里的标签 id；没有分隔符时返回 null。 */
export function terminalSlotTab(key: string): string | null {
  const at = key.lastIndexOf(TERMINAL_SLOT_SEP);
  return at < 0 ? null : key.slice(at + 1);
}

/** 草稿的键：草稿存储（文字、图片）和草稿终端共用。projectId 为 null 表示无项目的"聊天"草稿。 */
export function draftKey(projectId: ProjectId | null): DraftKey {
  return `new:${projectId ?? "chats"}`;
}

/** 键是草稿的键时返回它的项目 id（"chats" 即 null 项目的聊天草稿，返回 null）；任务 id 返回 undefined。 */
export function parseDraftKey(key: string): { projectId: ProjectId | null } | undefined {
  if (!key.startsWith("new:")) return undefined;
  const rest = key.slice(4);
  return { projectId: rest === "chats" ? null : (rest as ProjectId) };
}
type Unsubscribe = () => void;

/** `@` 补全和文件面板的数据来源：任务目录、新任务草稿所在的项目目录，或默认文件夹（`AppInfo.chatsDir`，主进程自己解析，不传路径）。 */
export type ProjectFilesTarget =
  | { kind: "task"; taskId: TaskId; root?: number }
  | { kind: "project"; projectId: ProjectId }
  | { kind: "defaultFolder" }
  /** A folder opened from a conversation path link; local absolute path only. */
  | { kind: "path"; path: string };

/** A prose path after local resolution; missing candidates are returned too so the renderer can key results by input. */
export interface ResolvedPathLink {
  input: string;
  path: string;
  kind: "file" | "directory" | "missing";
  /** Task workspace root index (0 = cwd, 1…n = extra roots) when the path is inside one. */
  root: number | null;
  /** Path relative to `root`, using `/`; null when outside every workspace root. */
  relative: string | null;
  /** Whether the Studio preview panel can render this file directly. */
  previewable: boolean;
  /** Parsed line/range/column suffix (`:12`, `:12-14`, `:40:7`, `#L10`). */
  line?: number;
  endLine?: number;
  column?: number;
}

/** 文件树的一项（目录里的直接子项）；ignored = 被 .gitignore 忽略（界面调暗，不隐藏）。 */
export interface DirEntry {
  name: string;
  kind: "dir" | "file";
  ignored: boolean;
}

/** 文件树的一层：目录在前、文件在后，同类按名字排序；超过主进程上限时 truncated = true。 */
export interface DirListing {
  entries: DirEntry[];
  truncated: boolean;
}

/** 文件预览结果：文件树读取用相对根目录的路径，显式文件链接预览用绝对路径。 */
export interface PreviewFile {
  kind: "text" | "image" | "html" | "pdf" | "binary" | "too_large" | "missing";
  path: string;
  /** 绝对链接自动匹配到的额外工作区根；后续打开/显示文件时沿用。 */
  root?: number;
  /** 目录外文件只读预览，不提供工具栏中的系统打开/定位动作。 */
  external?: boolean;
  size: number;
  /** text / html 才有。 */
  text?: string;
  /**
   * image 才有，渲染进程只当 `<img>` 的地址用。位图是 `studio-preview://<token>/`（主进程按流给文件，不经 IPC 传内容；
   * 地址主窗口重载前有效，条数有上限）；svg 是 data URL（源码视图从它还原原文）。
   */
  imageUrl?: string;
  /**
   * pdf 才有，内置 PDF 阅读器加载的地址（studio-preview 协议返回文件字节，支持 CORS 给阅读器跨源 fetch，
   * 不锁文件、不占内存；每次重新读取生成新 token）。modifiedAt 是文件的修改时间（Unix 毫秒，取不到为 null）。
   */
  pdfUrl?: string;
  modifiedAt?: number | null;
  /** 能否用系统默认应用直接打开（同 openTaskFile 的白名单）；否则只能在文件夹中显示。 */
  canOpen: boolean;
}

/** 预览文件当前在磁盘上的版本（PDF 阅读器检测新版用；只读元数据，不读取内容、不分配预览 token）。 */
export interface PreviewFileVersion {
  exists: boolean;
  size: number;
  modifiedAt: number | null;
}

// ───────── 应用和设置 ─────────

export type Locale = "zh-CN" | "en";
export type LocalePreference = Locale | "system";
/** 主区背景图：theme = 当前主题自带的插图（没有插图的主题不画），custom = 用户自己选的图片，none = 不画。 */
export type BackdropMode = "theme" | "custom" | "none";
/** 背景图的浓度（盖在图上的一层主区底色有多厚）。 */
export type BackdropStrength = "low" | "medium" | "high";
/** 字号档位（正文字号，pt；默认 15 = 设计稿正文 --fs-prose）：设置页的下拉和主进程校验共用。整个界面按 字号 / 15 等比缩放。 */
export const fontSizeSteps = [12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22] as const;
export const defaultFontSize = 15;
/** omp 的 tools.approvalMode（omp 文档 approval-mode.md）。只存在 omp 的配置里，omp-studio 不另存、启动时不传 --approval-mode。 */
export type ApprovalMode = "always-ask" | "always-ask-cached" | "write" | "yolo";

/** 审批模式在某个项目目录里的生效值：项目 `.omp/config.yml` 设了就盖过全局（实测 omp 18.12.5）。mode 为 null = omp 给了本版本不认识的值。 */
export interface ApprovalModeInfo {
  mode: ApprovalMode | null;
  source: "project" | "global";
}

export interface AppInfo {
  version: string;
  platform: "win32" | "darwin" | "linux";
  /** 已按设置和系统语言解析好的界面语言。 */
  locale: Locale;
  isPackaged: boolean;
  /** Windows 11 22H2 起（build ≥ 22621）才有系统画的毛玻璃（BrowserWindow 的 backgroundMaterial）；别的系统不给开关。 */
  glassSupported: boolean;
  /** 没有项目时直接发送所用的目录（第一次发送时由 ensureChatsProject 创建并加入项目）。 */
  chatsDir: string;
  /** 升级后第一次启动时的"最近更新"摘要（照 omp 的 What's New）；这次启动不是升级后的第一次时为 null。 */
  whatsNew: WhatsNew | null;
  /** 当前版本在界面语言的更新日志（CHANGELOG.md / CHANGELOG.en.md，英文没有这一版时用中文）里的那一节（设置 → 关于 → 更新日志）；没有这一节（测试用的临时版本）时为 null。 */
  releaseNotes: ReleaseNotes | null;
  /** 运行时版本（process.versions），关于对话框显示。 */
  runtime: { tauri: string; webview: string; rust: string };
}

export interface ReleaseNotes {
  version: string;
  /** 标题 `## [<版本>] - <日期>` 里的日期，没有为 null。 */
  date: string | null;
  /** 这一节的 Markdown 正文（`### 新增` 等小标题 + 条目）。 */
  body: string;
}

/** 自上次看过的版本以来的更新摘要：只有统计，不列条目（omp 的 startup.changelogMode = summary）。 */
export interface WhatsNew {
  version: string;
  /** 跨了几个版本（上次看过的版本之后、当前版本为止）。 */
  releases: number;
  added: number;
  changed: number;
  fixed: number;
  total: number;
}

/**
 * omp-studio 自身的更新状态（electron-updater）。只有安装版会检查，免安装目录和开发版是 disabled。
 * 状态机：idle → checking → up-to-date | downloading → downloaded；出错进 error，下一次检查重新开始。
 */
export interface UpdateState {
  /** 当前安装的版本（app.getVersion()）。 */
  currentVersion: string;
  /** 正在下载或已下载的新版本；其余时候是 null。 */
  latestVersion: string | null;
  phase: "disabled" | "idle" | "checking" | "up-to-date" | "downloading" | "downloaded" | "error";
  /** 下载进度 0–100，其余阶段是 0。 */
  percent: number;
  /** 最近一次检查得到结果的时间（毫秒）；还没检查过时为 null。 */
  lastCheckedAt: number | null;
  /** phase = "error" 时的原始信息（界面用 error.generic 翻译后展示）。 */
  error: string | null;
  /** phase = "disabled" 的原因；manual-only = mac 版（不签名装不了更新），请手动下载新版本。 */
  disabledReason: "not-packaged" | "no-feed" | "manual-only" | null;
}

/** 模型的稳定键，对应 set_model 的 provider + modelId。 */
export interface ModelKey {
  provider: string;
  modelId: string;
}

/** 旁路提问这一问用的模型和思考档位（面板里的胶囊）；不传 = 用会话当前的。 */
export interface BtwAskModel {
  key: ModelKey;
  thinkingLevel: TaskThinkingLevel | null;
}

export interface StudioSettings {
  locale: LocalePreference;
  theme: ThemePreference;
  backdrop: BackdropMode;
  backdropStrength: BackdropStrength;
  /** 用户选的背景图：主进程复制进 userData/backdrops 的文件名（内容 sha256 + 扩展名），页面经 app://studio/@backdrop/<文件名> 读；没选过为 null。 */
  customBackdrop: string | null;
  /** Windows 11 毛玻璃：顶栏和侧栏透出系统的 Acrylic 材质。只在 AppInfo.glassSupported 时生效。 */
  glass: boolean;
  /** 减少动效：只能强制开启，系统要求减少动效时始终生效。 */
  reduceMotion: boolean;
  /** 运行中按 Enter：插话（steer）还是稍后（followUp）。 */
  enterWhileRunning: "steer" | "followUp";
  /** 任务跑完一轮（正常结束）时响一声系统提示音。默认关。 */
  soundOnDone: boolean;
  /** 在对话等处用鼠标选中文字后自动复制到剪贴板（输入框、终端除外）。默认开。 */
  copyOnSelect: boolean;
  /** 折叠着的工具卡只画标题行，不画 omp 给的输出预览（点开看全部）。默认关（issue #8）。 */
  toolHeadsOnly: boolean;
  /** 主聊天区显示压缩前的历史（被压缩掉的用户消息和 AI 回复）。默认开。 */
  showPreCompactionHistory: boolean;
  /** 连续的工具调用合成一组（组头 + 跑完收起，点开看每张卡）。默认开（2026-11-09，issue #9）。 */
  groupToolCalls: boolean;
  /**
   * 内嵌的 Dynamic Workflow 插件：打开后自动安装并启用，关闭后立即隐藏右上角入口并停用插件。
   * 首次启动默认关闭；打开才会写 ~/.omp/plugins。
   */
  dynamicWorkflowEnabled: boolean;
  /** 内置终端起哪个 shell（可执行文件的绝对路径）；null = 自动（Windows 先 pwsh 再 Windows PowerShell，其他平台 $SHELL）。只影响 studio 的终端，omp 的 bash 工具不受影响。 */
  terminalShell: string | null;
  /** 应用自己联网（检查更新、下载 omp、读模型列表）用的代理，规范写法 `scheme://host[:port]`（shared/proxy.ts）；null = 跟随系统代理。内置浏览器和 omp 子进程不受影响（issue #30）。 */
  proxy: string | null;
  /** 整个软件的字号（正文 pt，fontSizeSteps 之一），默认 15；页面缩放 = fontSize / 15。 */
  fontSize: number;
  /** 对话区（.tsp-view）的字号（fontSizeSteps 之一）；null = 跟随 fontSize。只缩放字，间距不变（tokens.css 的 --text-scale）。 */
  chatFontSize: number | null;
  /** 输入框里文字的字号（fontSizeSteps 之一）；null = 跟随对话区字号。 */
  composerFontSize: number | null;
  /** 用户确认过"全自动"。 */
  yoloConfirmed: boolean;
  /** 桌面宠物（docs/architecture/pet.md）：显示在桌面上。默认开（仓库所有者 2026-11-11 定）。 */
  petEnabled: boolean;
  /** 宠物说话（气泡，每句是一次 omp tiny 角色——没配就 smol——的调用）。默认开（仓库所有者 2026-11-11 定）。 */
  petTalk: boolean;
  /** 提示词优化的默认风格与轻量上下文开关（docs/architecture/prompt-enhance.md）。 */
  promptEnhance: PromptEnhanceSettings;
}

// ───────── 项目 ─────────

export interface Project {
  id: ProjectId;
  /** 绝对路径，只用于显示。 */
  path: string;
  name: string;
  /**
   * 从侧栏移除了（"从列表移除"）：这个项目的任务和同一目录的历史会话都不在列表里列出；任务不归档，在跑的照跑、等你确认的仍在"等你确认"条里。
   * 再打开这个文件夹、在里面新建任务、恢复其中的会话时取消（`TaskPool` 的 `addProject` / `createTask` / `resume`）。
   */
  hidden: boolean;
}

// ───────── 任务 ─────────

/** 由主进程计算；有未答的对话框时一定是 needs_you。状态机见 docs/architecture/task-model.md。 */
export type TaskStatus = "starting" | "idle" | "running" | "needs_you" | "error" | "stopped";

export interface TaskError {
  kind:
    | "omp_unavailable"
    | "spawn_failed"
    | "handshake_failed"
    | "restore_model_failed"
    | "exited"
    | "protocol"
    /** 任务的 worktree 目录已被删除（和 omp 一致：只能查看记录，不能继续聊）。 */
    | "worktree_missing"
    /** 任务的会话文件已被删除（在 omp 里删的）；发消息时在这个任务里开新会话。 */
    | "session_missing"
    /** 会话正被别的 omp 进程（终端里的 omp 等）占着，没有起进程；那边退出后发消息或重开会话重试。 */
    | "session_in_use";
  message: string;
}

/** 最近一条 prompt 的结局（prompt_result）。 */
export interface TurnOutcome {
  status: PromptStatus;
  error?: PromptError;
  endedAt: number;
}

export interface ModelOption {
  key: ModelKey;
  name: string;
  contextWindow: number | null;
  reasoning: boolean;
  acceptsImages: boolean;
  /** 单次输出上限（ModelInfo.maxTokens）；provider 没给时为 null。 */
  maxTokens: number | null;
  /** 模型支持的思考强度（ModelInfo.thinking.efforts，不含 off）；omp 没给这个模型的思考配置时为 null。 */
  thinkingEfforts: Effort[] | null;
  /** 价格，美元 / 百万 token（ModelInfo.cost）；本地模型和未知价格是全 0。 */
  cost: { input: number; output: number; cacheRead: number; cacheWrite: number };
  /**
   * omp 模型目录给的智能分（`Model.int`，Tern 里 omp 选择器的 Int 列）；omp 自己按跨 provider 的写法归一补齐，目录没评分为 null。
   * wire 类型的 ModelInfo 没列这一项，实测 omp 18.12.6 的 get_available_models 发的是完整 Model、带着它（docs/architecture/conversation.md）。
   */
  intelligence: number | null;
  /** omp 模型目录给的输出速度（`Model.tps`，t/s；0 和没有都是 null），没有实测时显示它。来源同上。 */
  catalogTps: number | null;
}

/**
 * 不是对话模型的"模型"（omp 的 catalog kind：tiny、search、image、tts、stt、judge…），给搜索、生图、语音等角色选
 * （`omp models --kind all --json` 里 kind 不是 chat 的那些；omp 18.12.6）。
 */
export interface RunnerModel {
  kind: string;
  key: ModelKey;
  name: string;
}

/** get_session_stats 里界面用得上的部分：本会话累计的 token、费用、请求数。 */
interface SessionUsage {
  tokens: TokenUsage;
  /** 美元：主会话自己的花费（omp 费用段的第一个数）。 */
  cost: number;
  /** 美元：子代理的花费（omp 费用段括号里的 "(+0.02)"）；没有子代理花费时是 0。 */
  subagentCost?: number;
  premiumRequests: number;
  /** 模型请求数（assistant 消息数）：从会话文件数出来。 */
  requests?: number;
  /** 整个会话（当前分支，含压缩前）的 token 合计：输入框下方状态行显示它；`tokens` 的范围同 omp（最近一次压缩之后）。 */
  wholeTokens?: number;
  /** 订阅计费的会话才有。 */
  credits?: SessionCredits;
  /** 服务端报的 AI 额度（omp 19.4.1 起，Copilot 等按额度计费的 provider）：omp 费用段里的 "1.25 cr"；没有时不带。 */
  aiCredits?: AiCredits;
}

/** 本会话（含子代理）用掉的 AI 额度。partial：有调用的账单没回来，credits 是下限（omp 写成 "1.25+ cr"）。 */
export interface AiCredits {
  credits: number;
  partial: boolean;
}

/** 会话文件里一个模型的累计用量（assistant 消息的 usage 相加）。 */
export interface ModelUsage {
  provider: string;
  modelId: string;
  input: number;
  output: number;
  cacheRead: number;
  cacheWrite: number;
  total: number;
  /** 美元。 */
  cost: number;
  /** assistant 消息数（= 模型请求数）。 */
  requests: number;
}

/**
 * 本会话按模型的用量。models 的范围和 get_session_stats 一致：当前分支、最近一次压缩保留下来的部分起；
 * 压缩过时 whole 是当前分支全部（含压缩前）的合计，没压缩过为 null。
 */
export interface SessionModelUsage {
  models: ModelUsage[];
  compactions: number;
  whole: { total: number; cost: number } | null;
}

/**
 * 任务的思考强度：omp 的选择值（含 `auto`：omp 每轮按模型自选，`--thinking auto` / ⇧⇥ 循环里都有），不含 `inherit`
 * （那是给备用链 / 子代理继承上一级用的，任务没有上一级）。
 */
export type TaskThinkingLevel = Exclude<ConfiguredThinkingLevel, "inherit">;

export interface TaskState {
  id: TaskId;
  projectId: ProjectId;
  title: string;
  status: TaskStatus;
  /** 跑完了但用户还没看过：侧栏的"完成"点。 */
  unread: boolean;
  lastTurn: TurnOutcome | null;
  error: TaskError | null;
  createdAt: number;
  updatedAt: number;
  model: ModelOption | null;
  /** 主进程正在用 omp 自己的模型选择器内部切换模型；期间界面不显示 omp 的选择器浮层。 */
  modelSwitching: boolean;
  thinkingLevel: TaskThinkingLevel | null;
  /**
   * 当前模型能选的思考强度（模型目录的 thinkingEfforts 加 auto、off；切强度时实际转过的一圈优先），随模型变化。
   * null = 还没读到 omp 的输入框卡片（没起进程）。
   */
  thinkingLevels: TaskThinkingLevel[] | null;
  /** 上下文占用（输入框卡片上的 meter）；percent 是 0–100 的百分数。omp 没给时为 null。 */
  contextUsage: ContextUsage | null;
  /** 本会话累计费用等（输入框卡片 + 会话文件）；还没取到时为 null。 */
  sessionUsage: SessionUsage | null;
  /** 未答的门（omp 的提问、审批），按到达顺序。主进程为它们合成，只为让"等你确认"的任务有内容可写（通知、侧栏）。 */
  dialogs: DialogRequest[];
  /** omp 的待办阶段，从 dock 里 HUD 的待办节点换算（shared/tsp/todos.ts）；没有待办时是空数组。 */
  todoPhases: TodoPhase[];
  /** 任务实际的工作目录（有 worktree 时是 worktree 根，否则是项目目录）；界面把工具参数里的绝对路径换成相对它的路径。 */
  cwd: string;
  /** 当前会话文件（omp 回溯换文件后会变）；还没有落盘时为 null / 缺省。 */
  sessionFile?: string | null;
  /** 任务 worktree 的分支（studio/<slug>）；没有 worktree 为 null。侧栏任务行据此画分支标记，不用逐行再请求 getTaskWorktree。 */
  worktreeBranch: string | null;
  /** 这一次 running 开始的时间戳（ms，主进程接收时间）；非 running/needs_you 时为 null。侧栏显示"已运行 N 分钟"。 */
  runStartedAt: number | null;
  /** 本会话的 `/fast`（模型名后面的闪电图标，实测不落配置，换到不支持的模型就关）。 */
  fastMode: { enabled: boolean; active: boolean };
  /** 本会话的 `/slow`：omp 没有状态节点，按最后一次 toast 记（TspRunner）。 */
  slowMode: { supported: boolean; enabled: boolean; scope: SlowModeScope | null };
  /** 本会话还挂着的目标（active / paused / budget-limited）；没有、已完成、已放弃时为 null。 */
  goal: TaskGoal | null;
  /** 会话开关（/skillful /extended-context /computer /advisor /browser /prewalk）本会话里被命令改过的值，来自 omp 的状态 toast（omp-output/toggles.ts）；null 项 = 没动过，生效的是配置默认值。 */
  sessionToggles: SessionToggles;
  /**
   * `/add-dir` 加进这个任务会话的额外工作区目录（不含任务自己的 cwd），按 omp 给的顺序；文件面板把它们当额外的根（下标 1…n，0 是 cwd）。
   * 只来自 omp 的输出（`/dirs`、`/add-dir`、`/remove-dir`），只活在 omp 进程里：进程退出后清空。
   */
  workspaceDirs: readonly string[];
  /**
   * 能不能"重开会话"（结束 omp 进程、用 `--resume` 重新起，重新读 skill、MCP、插件和配置）：空闲且没有后台作业、子代理、旁路提问在跑，
   * 或者进程已经不在（stopped / error）。在跑、等你回答、启动中时为 false，界面把重开按钮置灰。
   */
  restartable: boolean;
  /**
   * dock 里 `omp.hud.activity` 下 `omp.loader` 的文字（交接、建 worktree、分支摘要、debug 报告、压缩等"没有 agent 一轮但 omp 在忙"的时候）；没有 loader 为 null，
   * 有 loader 但没有文字为空串。有 loader 时任务算 running（shared/tsp/task-status.ts）。
   */
  loaderText: string | null;
  /** omp 标题后缀 ` · #12` 里的 PR 号（当前分支有 PR）；没有为 null。顶栏分支胶囊旁的 PR 徽标据此显示。 */
  prNumber: number | null;
  /**
   * 本会话的自动压缩阈值覆盖（Studio 自己的设置，存在 tasks.json）：null = 跟随全局；
   * 0 = 本会话不压缩；5–100（5 的倍数）= 本会话百分比阈值。通过任务的 `--config` 覆盖层生效，不改 ~/.omp。
   */
  autoCompactThreshold: number | null;
  /** 输入框卡片上上下文 meter 里 omp 给的自动压缩信息（shared/tsp/context-compaction.ts）；自动压缩关着或 omp 还没给出为 null。 */
  contextCompaction: ContextCompaction | null;
  /**
   * omp 的状态行"模式"片段（Plan / Plan (paused) / Prewalk / Vibe / Loop，不含目标：目标是 `goal`）；没有模式为 null。
   * 输入框卡片被弹窗换掉时沿用上一次的值（shared/tsp/composer-facts.ts）。
   */
  composerMode: TaskMode | null;
  /** 扩展 `ctx.ui.setStatus` 写的状态文字，按 omp 给的顺序；输入框卡片被换掉时沿用上一次的值。 */
  extStatuses: readonly string[];
  /** omp 出错后自动换上的备用模型（会话文件最后一条 `model_change` 是 retry fallback，`provider/model`）；在用原来的模型为 null。 */
  fallbackModel: string | null;
  /**
   * 这个会话在用的订阅账号：provider → omp 的账号 hash（会话文件里每个 provider 最后一条 `credential_pin`）。
   * 和 QuotaAccount.identityHash 对上的那个账号就是在用的；还没用过订阅账号是空表。
   */
  credentialPins: Readonly<Record<string, string>>;
  /**
   * 被主代理用 IRC 唤醒、又在跑的子代理：名字 → 记录文件已读到的字节数（每写一点就变，面板拿它当重读记录的键）。
   * omp 不更新这些子代理的 `agent` 节点（一直是 done），主进程看记录文件判断（issue #23）；没有为空表。
   */
  revivedSubagents: Readonly<Record<string, number>>;
  /**
   * 在跑的子代理第一次被主进程看到在跑的时刻（epoch ms），名字 → 时刻；不在跑了就删。omp 19.2.1 的后台子代理运行中
   * `agent` 节点的 `stats.age` 一直是 0，用时由它补（shared/tsp/agent-hub.ts 的 trackAgentStarts）。没有为空表。
   */
  agentStartedAt: Readonly<Record<string, number>>;
  /**
   * 这个任务会话启动的 dynamic workflow 运行，来自 workflow 扩展写在磁盘上的
   * run record：本会话精确拥有的运行（`owned: true`）+ 从父会话继承的已结束历史
   * （`owned: false`，只读、不占运行状态）；没有为空数组。
   */
  workflows: readonly WorkflowRunView[];
  /**
   * 有工作流运行时用户选择“否”留下的消息队列：工作流和前面的工作都结束后由主进程依次发送。
   * 预览只带文字和图片张数；编辑时 editDeferredPrompt 返回完整草稿（含图片）。
   */
  deferredPrompts: readonly DeferredPromptView[];
}

/** 待发送消息按下发送键时的模型快照：模型 id 用于发送时切换，name 只用于队列里显示。 */
export interface DeferredPromptModel {
  provider: string;
  modelId: string;
  name: string;
}

/** 等待工作流结束再发送的一条消息（主进程保存，重启 / 关任务时丢弃，和 omp 自己的队列一样）。 */
export interface DeferredPromptView {
  id: string;
  /** 发给 omp 的文字（文件占位符已换成路径，图片位置是 `[Image #n]` 标记）。 */
  text: string;
  imageCount: number;
  createdAt: number;
  /** 按下发送键时输入框里的模型；旧数据为 null。 */
  model: DeferredPromptModel | null;
  /** 按下发送键时输入框里的思考档位；null = 没记录（沿用发送时的当前档位）。 */
  thinkingLevel: TaskThinkingLevel | null;
}

/** omp 的自动压缩（上下文圆环上的刻度和构成浮层里的说明）。百分数都是占上下文窗口的比例（0–100）。 */
export interface ContextCompaction {
  /** 自动压缩触发点。 */
  autoAtPercent: number;
  /** omp 开始预生成压缩摘要的位置；没有开预生成为 null。 */
  summaryStartsAtPercent: number | null;
  /** 压缩摘要：running = 生成中，ready = 已备好（到触发点时直接用）；null = 没在生成（或 omp 没给）。 */
  summary: "running" | "ready" | null;
}

/** omp 的模式（状态行 `mode` 片段）；循环的限制 / 条件只有 omp 画出来的那一部分（条件命令被 omp 截成约 30 个字符）。 */
export type TaskMode =
  | { kind: "plan"; paused: boolean }
  | { kind: "prewalk" }
  | { kind: "vibe" }
  | {
      kind: "loop";
      /** running = 在跑；waiting = 等下一条消息开始重复；paused = 被 Esc 暂停。 */
      state: "running" | "waiting" | "paused";
      limit:
        { kind: "iterations"; remaining: number; initial: number } | { kind: "duration"; secondsLeft: number } | null;
      condition: { until: boolean; command: string } | null;
    };

/** 目标模式的目标（omp goal 模式）：`/goal` 创建，agent 完成或用户放弃后消失。 */
export interface TaskGoal {
  id: string;
  objective: string;
  status: "active" | "paused" | "budget-limited";
  tokensUsed: number;
  /** 创建时给的 token 预算；没有预算为 null。 */
  tokenBudget: number | null;
  timeUsedSeconds: number;
}

export interface CreateTaskInput {
  projectId: ProjectId;
  /** 为这个任务建独立的 git worktree（分支 studio/<slug>），omp 在 worktree 里运行。项目不是 git 仓库时 reject。 */
  worktree?: boolean;
  /** 草稿里"用于此任务"选的模型 / 思考强度：任务以 `--model` / `--thinking` 起进程，只对这个会话生效（omp 不写配置）。不传 = 跟 omp 的默认值。 */
  model?: ModelKey;
  thinkingLevel?: TaskThinkingLevel;
}

export interface PromptImage {
  mimeType: "image/png" | "image/jpeg" | "image/webp" | "image/gif";
  /** base64，不带 data: 前缀。 */
  data: string;
}

/** 分叉 / 回溯取回用户消息里的图片时，主进程读出的本地图片；type 是 MIME，渲染层只收 PromptImage 支持的类型。 */
export interface LinkedImageBytes {
  name: string;
  type: string;
  /** base64，不带 data: 前缀。 */
  data: string;
}

/** 输入框里的文件附件：路径只留在主进程（composer-files.ts），渲染进程只拿到这个不透明的 id 和显示用的名字 / 大小。 */
export interface ComposerFile {
  id: string;
  name: string;
  size: number;
}

export interface PromptInput {
  text: string;
  images?: PromptImage[];
  /** 文字里的 `\uE000file:N\uE001` 占位对应 fileIds[N-1]；主进程换成 omp 的 `@"路径"` 提及。 */
  fileIds?: string[];
  /** omp 正在跑时这条消息怎么投递；空闲时忽略，直接开新一轮。 */
  whenBusy: "steer" | "followUp";
  /** 按下发送键时输入框里的模型 / 思考档位快照；主进程发这条消息前按它切换，followUp 运行时带着它进待发送队列。 */
  model?: DeferredPromptModel;
  thinkingLevel?: TaskThinkingLevel | null;
}

/** 加入待发送队列的输入：和 PromptInput 一样带模型 / 思考档位快照。 */
export interface DeferPromptInput extends PromptInput {}

/** 放回输入框的一条消息：`text` 里用 `[Image #k]` 标出 `images[k-1]` 的位置。 */
export interface RestoredDraft {
  text: string;
  images?: PromptImage[];
  /** 从待发送队列取回时一并带回当时的模型 / 思考档位快照（没有时不带）。 */
  model?: DeferredPromptModel;
  thinkingLevel?: TaskThinkingLevel | null;
}

/** abort_and_restore_queue 撤回的排队消息，放回输入框。 */
export interface RestoredQueue {
  steering: RestoredDraft[];
  followUp: RestoredDraft[];
  /** 太大放不进一帧，图片被丢掉了。 */
  imagesDropped: boolean;
  /** 连文字都放不下，只返回了最早的几条。 */
  truncated: boolean;
  /** abort 之后 omp 不再流式输出（get_state.isStreaming 为 false）；false 表示这一轮没停下来。 */
  aborted: boolean;
  /** 还有后台任务（转后台的 bash、异步 task）会在完成后唤醒会话；omp 没有取消它们的命令，所以停止管不到。 */
  backgroundWork: boolean;
}

/**
 * 会话树里的一个节点：用户消息、AI 正常文本回复（合并后的 AI Output），以及两种分隔 / 摘要节点——`compaction`（omp 压缩过上下文）和
 * `branch_summary`（回溯时给被放弃的分支写的摘要）。用户消息和 AI Output 都能回溯 / 分叉。
 */
export interface SessionTreeNode {
  /** omp 会话条目 id；branchTask 用它。AI Output 用合并区间最后一条助手消息的 id。 */
  entryId: string;
  /** `user`：用户消息；`assistant`：合并后的 AI Output；`compaction`：压缩点（`text` 为空，`tokensBefore` 是压缩前的 token 数）；`branch_summary`：被放弃分支的摘要（`text` 是摘要的第一行）。 */
  kind: SessionTreeNodeKind;
  /** 预览文字（第一行、截断到 200 字）。复制和详情用 `fullText`。 */
  text: string;
  /** 完整原文（用户消息保留全部换行；AI Output 是合并后的全文）。 */
  fullText?: string;
  /** AI Output 合并区间的第一条 / 最后一条助手消息条目 id；用户和分隔节点没有。 */
  firstEntryId?: string;
  lastEntryId?: string;
  /** AI Output 覆盖的所有会话条目（助手消息、工具调用 / 结果）；活跃态和跨会话对齐用。 */
  entryIds?: readonly string[];
  /** 压缩点（`compaction`）压缩前的 token 数；omp 没写时没有这个字段。 */
  tokensBefore?: number;
  /** omp 的 `/tree` 里给这个条目打的标签（`label` 条目，最后一次生效；清空 = 没有这个字段）。 */
  label?: string;
  /** 列表里离它最近的上一级节点（用户消息 / 压缩点 / 摘要）；根为 null。算"回溯会丢掉几轮"用。 */
  parent: string | null;
  /** 缩进层级：只在有分叉的地方加一级，一条直线的对话不缩进。 */
  indent: number;
  /** 在当前分支上（从根到叶子的路径上）。 */
  onCurrentBranch: boolean;
  /** 当前分支上最后一个节点（叶子在它之下）。 */
  current: boolean;
}

export type SessionTreeNodeKind = "user" | "assistant" | "compaction" | "branch_summary";

/** getSessionTree 的结果：先序展开的用户消息节点；会话里还没有用户消息时 nodes 为空。 */
export interface SessionTreeView {
  nodes: SessionTreeNode[];
}

/** 压缩前历史里的一条：用户消息、AI 回复、压缩分隔点或分支摘要。 */
export interface PreCompactionNode {
  entryId: string;
  kind: SessionTreeNodeKind;
  /** 用户 / AI 的正文；压缩点、分支摘要里是摘要原文（可能为空）。 */
  text: string;
  timestamp: number | null;
  /** compaction：压缩前的 token 数。 */
  tokensBefore?: number;
  /** 用户消息在 firstKeptEntryId 之后的保留区间里（TSP 也画，历史区按原文去重只删这些）。 */
  kept?: boolean;
  /** 压缩前助手回答的 provider / model / 实际思考档位；用户消息、压缩点没有。 */
  provider?: string;
  model?: string;
  thinkingLevel?: string;
}

/**
 * getPreCompactionHistory 的结果：当前分支上最后一次压缩之前的历史。
 * 只读会话文件（不拉起进程）；没压缩过、文件缺失或损坏时 nodes 为空。
 */
export interface PreCompactionHistory {
  nodes: PreCompactionNode[];
}

/**
 * forkTask 从哪里分：`before-user` = 回到那条用户消息之前（它的文字回到输入框让用户改后重发）；
 * `after-answer` = 保留到那条用户消息的回答为止（含回答），新任务的输入框是空的；
 * `before-entry` / `at-entry` = 从任意树节点（AI Output）之前 / 包含该节点本身分叉，输入框为空。
 */
export type ForkMode = "before-user" | "after-answer" | "before-entry" | "at-entry";

/** forkTask / branchTask 的结果：`text` 是被分叉的那条用户消息的文字，放进输入框让用户改后重发；`after-answer` 分叉为空串。 */
export interface ForkResult {
  task: TaskState;
  text: string;
}

export interface BranchTaskResult {
  text: string;
  /** 只有 TSP 任务有：这次回溯是否让 omp 给被放弃的分支写了摘要（请求了 `summarize` 且成功）。 */
  summarized?: boolean;
}

// ───────── 项目会话图（Chat Graph） ─────────

/**
 * 项目里的一条会话。节点只画用户消息轮次；跨会话分叉靠会话头的 `parentSession`（整会话分叉是父会话 id，从某条消息回溯出的
 * 新文件是父会话文件路径）连到父会话的某个用户节点。
 */
export interface ProjectChatGraphSession {
  /** 会话文件头里的 id。 */
  id: string;
  /** 挂在未归档任务上时是那个任务；纯历史会话为 null。 */
  taskId: TaskId | null;
  title: string | null;
  file: string;
  cwd: string;
  modifiedAt: number;
  /** 会话创建时间（文件名里的时间戳）；认不出为 null。 */
  startedAt: number | null;
  /** 解析后的父会话 id（`parentSession` 是 id 或文件路径，找不到为 null）。 */
  parentId: string | null;
  /** 会话被明确回溯到第一条消息之前（叶子为 null）：布局不要再把末尾节点兜底点亮。 */
  rewoundToRoot?: boolean;
  lastTurn: "completed" | "error" | "aborted" | "interrupted" | "pending" | null;
}

export type ProjectChatGraphNodeKind = "user" | "assistant" | "summary";

/** 图上的一条消息轮次：User Input、合并后的 AI Output，或压缩 / 分支摘要。 */
export interface ProjectChatGraphNode {
  /** `${sessionId}:${entryId}`；同一份会话被复制出的分叉里条目 id 相同，靠会话 id 区分。 */
  nodeKey: string;
  sessionId: string;
  taskId: TaskId | null;
  entryId: string;
  /** `user`：用户消息；`assistant`：合并后的 AI Output；`summary`：压缩点 / 分支摘要。 */
  kind: ProjectChatGraphNodeKind;
  /** summary 的来源：`compaction`（压缩点）或 `branch_summary`（被放弃分支摘要）。 */
  summarySource?: "compaction" | "branch_summary";
  /** 压缩方式（soft / remote / snapcompact / handoff 等，omp 写在 compaction 条目里时才有）。 */
  compactionMethod?: string;
  /** 压缩前后的 token 数（omp 提供时才有）。 */
  tokensBefore?: number;
  tokensAfter?: number;
  /** 这条消息在会话文件里的时间戳（毫秒）；没有为 null。 */
  timestamp: number | null;
  /** 预览文字（第一行、最多 200 字符），做摘要和悬停提示。 */
  text: string;
  /** 完整原文（复制、卡片详情用）。 */
  fullText?: string;
  /** AI Output 合并区间的第一条 / 最后一条助手消息条目 id。 */
  firstEntryId?: string;
  lastEntryId?: string;
  label: string | null;
  /** 同会话里最近的上一条用户消息；会话第一条为 null。 */
  parentEntryId: string | null;
  /** 跨会话分叉时父会话里的用户节点 entryId；不是跨会话分叉为 null。 */
  crossSessionFrom: string | null;
  /** 在当前分支上（从根到叶子的路径上）。 */
  onCurrentBranch: boolean;
  /** 当前分支上最后一个用户节点。 */
  current: boolean;
  /** 这一轮在会话树里是否已有助手回复（下一条用户消息之前）。 */
  hasReply: boolean;
  lastTurn: "completed" | "error" | "aborted" | "interrupted" | "pending" | null;
}

/** 图上的一条边。`crossSession` 为真的边从父会话的分叉点指向子会话的第一轮。 */
export interface ProjectChatGraphEdge {
  /** 起点 nodeKey。 */
  source: string;
  /** 终点 nodeKey。 */
  target: string;
  crossSession: boolean;
}

export interface ProjectChatGraphView {
  /** 这张图是哪个文件夹的（项目目录原样）。 */
  cwd: string;
  sessions: ProjectChatGraphSession[];
  nodes: ProjectChatGraphNode[];
  edges: ProjectChatGraphEdge[];
  /** 读不了 / 坏掉的会话文件数；不算失败，其余会话照常画。 */
  skippedSessions: number;
  /** 当前选中任务所在会话：布局把它放在 lane 0（没有选中任务时为 null / 缺省）。 */
  currentSessionId?: string | null;
}

/** Chat Graph 画布上选中的一条线：终点是曲线上最后一个节点的会话条目 id。 */
export interface ChatGraphLineRef {
  sessionId: string;
  leafEntryId: string;
  /** 派生会话（合并 / 摘要）的标题；不传沿用源会话标题。 */
  title?: string;
}

/** Chat Graph 合并 / 压缩新建的派生会话（只新增文件，不改源会话）。 */
export interface ChatGraphCreatedSession {
  sessionId: string;
  file: string;
  title: string;
}

/** omp 支持的 Chat Graph 压缩方式：auto = `/compact` 默认顺序，handoff = `/handoff`。 */
export type ChatGraphCompressionMode = "auto" | "soft" | "remote" | "snapcompact" | "handoff";

export interface ChatGraphCompressLineResult {
  sessionId: string;
  leafEntryId: string;
  ok: boolean;
  created?: ChatGraphCreatedSession;
  error?: string;
}

export interface ChatGraphCompressResult {
  results: ChatGraphCompressLineResult[];
}

export interface ChatGraphDeleteLineResult {
  sessionId: string;
  ok: boolean;
  mode?: "deleted" | "trimmed" | "unchanged";
  error?: string;
}

export interface ChatGraphDeleteResult {
  results: ChatGraphDeleteLineResult[];
}

// ───────── 等你确认的门 ─────────

/**
 * 主进程为 omp 的提问和审批合成的门（TSP：omp 把它们画在过程区里，studio 不画）：只为让"等你确认"的任务有内容可写（通知的标题、状态）。
 * 提问和审批各一个固定 id（shared/tsp/gate.ts）。每个请求带主进程收到它的时间戳。
 */
export interface DialogRequest {
  id: string;
  kind: "confirm";
  title: string;
  message: string;
  receivedAt?: number;
}

/** 不进对话流的一次性提示。 */
export interface TaskNotice {
  taskId: TaskId;
  /** 目标完成（TSP 里目标条消失且会话文件里最后一条是 complete）：渲染进程弹一条本地化的 info toast。 */
  kind: "goal_complete";
}

// ───────── 节点树同步 ─────────

/**
 * 主进程转发的 TSP 消息（主进程已经应用到自己的文档上）。第 i 条的序号是 firstSeq + i；
 * 渲染进程要求 firstSeq === 本地 seq + 1，否则调 getTspSnapshot 重同步。
 */
export interface TspBatch {
  taskId: TaskId;
  firstSeq: number;
  messages: TspDocMessage[];
}

/** 推给渲染进程的消息：blob 只带 id，字节按需 `getTspBlob` 取（同快照的 blobIds）。 */
export type TspFeedMessage = Exclude<TspDocMessage, { verb: "b" }> | { verb: "b"; id: string };

/**
 * `tspBatch` 事件：只推渲染进程有镜像的任务（拉快照时登记、`releaseTspDocument` 注销），窗口藏着（托盘、最小化）时不推；
 * 窗口出来时，压下过批次的任务收到一个越过空档的空批次（`messages` 为空），渲染进程按丢帧重拉快照（main/tasks/tsp-feed.ts）。
 */
export interface TspFeedBatch {
  taskId: TaskId;
  firstSeq: number;
  messages: TspFeedMessage[];
}

/** `getTspBlob` 的结果：blob 的原始字节（不是 base64）。 */
export interface TspBlobBytes {
  mime: string | null;
  bytes: Uint8Array<ArrayBuffer>;
}

/** TSP 任务里一个子代理的记录（`getTspSubagentRecord`）。 */
export interface TspSubagentRecord {
  /** 会话文件里的消息（最近的 subagentLimits.detailMessages 条）；读不到为 null。 */
  messages: AgentMessage[] | null;
  truncated: boolean;
  /** `<名字>.md`：子代理的最终输出；没有为 null。 */
  output: string | null;
  unavailable: "no_session" | "no_file" | "error" | null;
  error: string | null;
  /** 同 TaskState.fallbackModel：这个子代理当前在用的备用模型。 */
  fallbackModel: string | null;
}

export interface TspSnapshot {
  taskId: TaskId;
  /** 快照包含到这个序号为止的全部消息。 */
  seq: number;
  document: DocumentSnapshot;
}

/** omp `/context` 报告里的一行（shared/tsp/context-report.ts）。 */
export interface ContextReportRow {
  /** omp 的类别 id（systemPrompt / systemTools / systemContext / skills / messages），剩余空间 `free`，自动压缩预留 `buffer`。 */
  key: string;
  /** omp 的英文名称：不认识的类别直接显示它。 */
  label: string;
  tokens: number;
}

/** omp 现算的上下文构成（点输入框上的上下文 meter 弹出的报告），行序照 omp。 */
export interface ContextReport {
  rows: ContextReportRow[];
  /** 已用 = 各类别之和（不含剩余空间和预留）。 */
  used: number;
  /** 窗口 = 所有行之和；用量超出窗口时（剩余和预留都是 0）这个和不是窗口，为 null。 */
  window: number | null;
}

/** /context 详情里的一条：omp 在分类视图里给的头（名称 / token）和正文预览。 */
export interface ContextDetailEntry {
  label: string;
  text: string;
  /** omp 的分类预览被终端高度截断（后面还有 "View Content"）。 */
  truncated?: boolean;
}

/** /context 详情里的一个细类；key 与 ContextReportRow.key 同一套。 */
export interface ContextDetailCategory {
  key: string;
  label: string;
  tokens: number;
  entries: ContextDetailEntry[];
}

/** /context 的展开详情（点「查看内容」时现读；分类在渲染进程合成六类）。 */
export interface ContextDetail {
  /** 同一时刻的概览，详情面板据此列分类和 token。 */
  report: ContextReport;
  categories: ContextDetailCategory[];
}

/** 一轮的用量脚注数据（从 omp 会话文件算：一个用户消息到它的最终回复）。 */
export interface TspTurnFooter {
  /** 用户消息到最终回复完成的毫秒数；会话文件里没有时间戳时为 null。 */
  elapsedMs: number | null;
  /** 最终回复完成的时刻（epoch 毫秒）；会话文件里没有时为 null。用量行悬停里显示。 */
  completedAt: number | null;
  /** 输入 token（含缓存写入，不含缓存读取）。 */
  input: number;
  output: number;
  /** 缓存读取 / 缓存写入 token（会话文件 usage 的 `cacheRead` / `cacheWrite`）；悬停里的缓存命中率用。 */
  cacheRead: number;
  cacheWrite: number;
  /** 美元。 */
  cost: number;
}

/** 会话文件当前分支上的一次助手 API 调用；TSP 助手列的 `at` 和工具卡的 `p.key` 分别对到 timestamp / toolCallIds。 */
export interface TspAssistantCall {
  provider: string;
  model: string;
  /** 这次调用实际使用的思考档位（auto 模式下是解析后的档位）；会话文件里没有时 null。 */
  thinkingLevel: string | null;
  /** assistant message.timestamp（ms），和 TSP 助手列的 `at` 一致；没有时 null。 */
  timestamp: number | null;
  toolCallIds: string[];
}

/** 从 omp 会话文件补出来的、omp 恢复会话时不重发的内容。 */
export interface TspSessionExtras {
  /** 每个用户消息一项，从旧到新；那一轮没结束或没有用量时为 null。 */
  turns: (TspTurnFooter | null)[];
  /** 当前分支上的每次助手调用（按顺序）；模型显示与思考档位从这里来。 */
  calls: TspAssistantCall[];
  /** 模型目录里的可读名称：`provider/modelId`（以及裸 modelId）→ name，给子代理 / 工作流卡片解析用。 */
  modelNames: Record<string, string>;
}

// ───────── 会话历史 ─────────

export interface SessionSummary {
  /** 会话文件头里的 id；resumeSession 用它，主进程按自己的索引找文件。 */
  id: string;
  title: string | null;
  firstPrompt: string | null;
  /**
   * 会话文件最后一条消息给出的状态（只读文件末尾，口径同 omp 的 session-listing）：completed 答完、error 出错、aborted 被用户停止、
   * interrupted 停在工具调用 / 长度上限 / 工具结果上（轮次中途断掉）、pending 最后是用户消息；认不出为 null。
   */
  lastTurn: "completed" | "error" | "aborted" | "interrupted" | "pending" | null;
  cwd: string;
  /** cwd 对应的已加入项目；没有时为 null，恢复时会自动加入。 */
  projectId: ProjectId | null;
  modifiedAt: number;
  /** 挂在某个未归档的任务上（它就是那个任务行，历史里不再列出）。 */
  taskId: TaskId | null;
  /** 挂在已归档的任务上：侧栏、命令面板的历史都不列出，只在"已归档"里列出；点开恢复成那个任务。 */
  archived: boolean;
  /** 会话头 parentSession 指向的会话（分叉出来的）的 id；父会话不在索引里或没有父会话时为 null。侧栏把它缩进在父会话下面。 */
  parentId: string | null;
  /** 会话在 omp 的 `session-pins.json` 里（置顶）：侧栏历史把它排在前面。 */
  pinned: boolean;
}

/** 设置 → 会话管理：主会话在侧栏里的用途 / 为什么没显示。 */
export type ManagedSessionKind = "task" | "history" | "archived" | "hidden-project" | "left" | "empty";
/** 会话旁边同名目录里的附属记录类型。 */
export type ManagedAuxiliaryKind = "subagent" | "changes" | "local" | "blobs" | "btw" | "other";

export interface ManagedAuxiliaryCategory {
  kind: ManagedAuxiliaryKind;
  fileCount: number;
  bytes: number;
}

export interface ManagedSession {
  sessionId: string;
  title: string | null;
  cwd: string;
  /** 只用于展示 / 悬停提示；所有操作仍由主进程按 sessionId 重新定位文件。 */
  sessionFile: string;
  modifiedAt: number;
  sizeBytes: number;
  kind: ManagedSessionKind;
  /** 当前挂着的任务已归档（即使所在项目被移出列表也保留这个标记）。 */
  archived: boolean;
  /** 当前挂在哪个任务上（含归档；回溯旧版本为 null，见 leftTaskId）。 */
  taskId: TaskId | null;
  taskTitle: string | null;
  /** 回溯旧版本属于哪个任务。 */
  leftTaskId: TaskId | null;
  leftTaskTitle: string | null;
  projectId: ProjectId | null;
  projectName: string | null;
  projectPath: string | null;
  projectHidden: boolean;
  /** 同名的会话附属目录汇总（子代理记录、local、blobs、btw、changes、其他）。 */
  auxiliaryFileCount: number;
  auxiliaryBytes: number;
  canDelete: boolean;
  canRestoreProject: boolean;
  canRestoreHistory: boolean;
}

export interface ManagedHiddenProject {
  projectId: ProjectId;
  name: string;
  path: string;
  sessionCount: number;
  bytes: number;
}

/** 没有主会话文件的附属目录；artifactKey 是主进程给的不透明 key（`<bucket>/<目录>`），命令不接收路径。 */
export interface ManagedOrphanArtifact {
  artifactKey: string;
  name: string;
  modifiedAt: number;
  fileCount: number;
  bytes: number;
  categories: ManagedAuxiliaryCategory[];
}

export interface SessionStorageSummary {
  mainCount: number;
  mainBytes: number;
  attachedAuxFileCount: number;
  attachedAuxBytes: number;
  orphanDirCount: number;
  orphanAuxFileCount: number;
  orphanAuxBytes: number;
  totalBytes: number;
  skippedCount: number;
}

/** 设置 → 会话管理页的只读盘点（getSessionStorageSnapshot）；操作逐个调用下面的命令。 */
export interface SessionStorageSnapshot {
  sessionsDir: string;
  scannedAt: number;
  summary: SessionStorageSummary;
  hiddenProjects: ManagedHiddenProject[];
  sessions: ManagedSession[];
  attachedAuxiliary: ManagedAuxiliaryCategory[];
  orphanArtifacts: ManagedOrphanArtifact[];
}

export interface TrashOrphanResult {
  trashed: number;
  bytes: number;
  failures: { artifactKey: string; message: string }[];
}

interface TaskSessionRef {
  sessionId: string;
  sessionFile: string;
}

// ───────── 侧栏整理（路径 / 语义 / 标签） ─────────

/** 侧栏视图：路径（真实文件夹）、语义（自建嵌套文件夹）、标签（按标签筛选）、最近（最近活动排序）；归档只在有归档会话时临时进入，不持久化。 */
export type SidebarView = "path" | "semantic" | "tags" | "recent";
export const sidebarViews: readonly SidebarView[] = ["path", "semantic", "tags", "recent"];

/** 自建语义文件夹：id、名称、父文件夹（顶层为 null）。 */
export interface SemanticFolder {
  id: string;
  name: string;
  parentId: string | null;
}

/** userData/sidebar-organize.json：语义文件夹归属和标签（studio 自己的元数据，不写 ~/.omp）。 */
export interface SidebarOrganize {
  /** 创建顺序（同级显示顺序）。 */
  folders: SemanticFolder[];
  /** 会话 id → 语义文件夹 id；没有条目 = 未分类。 */
  sessionFolders: Record<string, string>;
  /** 规范显示名（创建顺序）；未被任何会话使用的标签不在里面。 */
  tags: string[];
  /** 会话 id → 标签显示名（引用 tags 字典）。 */
  sessionTags: Record<string, string[]>;
  /** 分组 key → 手动顺序（行 key：`sid:<会话 id>` 或 `tid:<任务 id>`）；没记过的组按默认排序。 */
  itemOrder: Record<string, string[]>;
}

// ───────── 会话信息、请求记录、分享（S3） ─────────

/** 会话文件头（`type:"session"` 那一行）里界面用得上的字段。 */
export interface SessionHeaderInfo {
  version: number | null;
  /** ISO 时间。 */
  timestamp: string | null;
  cwd: string;
  title: string | null;
  parentSession: string | null;
  additionalDirectories: string[];
}

export interface TaskSessionInfo {
  /** 任务还没有会话文件时 sessionId / sessionFile / header 都是 null。 */
  sessionId: string | null;
  sessionFile: string | null;
  header: SessionHeaderInfo | null;
  /** 会话 id 在 `session-pins.json` 里。 */
  pinned: boolean;
  /** 项目目录；有 worktree 时 worktree 另给。 */
  projectPath: string;
  worktree: { path: string; branch: string; base: string } | null;
  /** 本会话按模型的用量，从会话文件算（和输入框、`getSessionModelUsage` 同一份口径；不读 stats.db）。 */
  usage: SessionModelUsage;
}

/** “Approve and execute” 开的构建会话里记录的批准计划路径和解析结果。 */
export interface TaskPlanInfo {
  /** 会话 `mode_change.data.approvedPlanFilePath` 里的内部 URI（`local://…`）。 */
  uri: string;
  /** 按当前任务会话挂载 `local/` 解析出的绝对路径；路径非法时为 null。 */
  path: string | null;
  /** 文件当前存在（且真实路径仍在会话 local 根内）。 */
  exists: boolean;
}

/** 请求记录里的一次工具调用（tool_calls 表）。 */
export interface TraceToolCall {
  name: string;
  isError: boolean | null;
  argsChars: number;
  resultChars: number | null;
}

/** 请求记录里的一次模型请求（messages 表的一行）。 */
export interface TraceRequest {
  entryId: string;
  timestamp: number;
  model: string;
  provider: string;
  agentType: string;
  stopReason: string;
  errorMessage: string | null;
  input: number;
  output: number;
  cacheRead: number;
  cacheWrite: number;
  total: number;
  costUsd: number;
  /** 总耗时（ms）、首字耗时（ms）；omp 没记时为 null。 */
  durationMs: number | null;
  ttftMs: number | null;
  serviceTier: string | null;
  tools: TraceToolCall[];
}

export interface SessionTrace {
  hasDatabase: boolean;
  /** 从新到旧；最多 TRACE_LIMIT（session-stats.ts）条，更早的被截掉时 truncated 为 true。 */
  requests: TraceRequest[];
  truncated: boolean;
}

export interface ShareSettings {
  serverUrl: string;
  /** `blob`（share 服务器）或 `gist`；omp 以后可能加别的，原样给。 */
  store: string;
  /** omp 实际是否脱敏：share.redactSecrets 开着且 secrets.enabled 不是 off。 */
  redactSecrets: boolean;
}

export interface ShareResult {
  /** 分享链接（`Share URL:` 行）；输出里认不出来时为 null，界面显示 text。 */
  url: string | null;
  gistUrl: string | null;
  /** omp 的原始标准输出。 */
  text: string;
}

// ───────── 登录 ─────────

export type LoginEvent =
  | { type: "open_url"; url: string; launchUrl?: string; instructions?: string }
  | { type: "progress"; level: NotifyType; message: string }
  | { type: "input"; inputId: string; title: string; placeholder?: string }
  /** omp 撤销了这个输入（超时或取消）：界面收起输入框。 */
  | { type: "input_closed"; inputId: string };

export type LoginOutcome = { ok: true; providerId: string } | { ok: false; message: string };

/** MCP 服务器登录（startMcpReauth）的结果：`done` 带 omp 的原话（`✓ Reauthorized "x" (user config). …`），`failed` 带 omp 的错误原话。 */
export type McpReauthOutcome =
  { kind: "done"; message: string } | { kind: "cancelled" } | { kind: "failed"; message: string };

// ───────── omp 管理 ─────────

export type OmpSource =
  /** exe 上两级目录有 manager.json（如 Tern），由它更新。 */
  | { kind: "managed_by_other"; managerName: string }
  /** 用户自己装的，且拒绝了接管。 */
  | { kind: "user_installed" }
  | { kind: "studio_managed"; onUserPath: boolean };

export type OmpStatus =
  | { state: "discovering" }
  /** PATH 上第一个 omp 是脚本形式，omp-studio 启动不了，等用户回答是否安装一份官方 omp。launchable 目前恒为 false；managerName 目前恒为 null（保留字段兼容旧状态）。 */
  | { state: "ask_takeover"; path: string; version: string | null; launchable: boolean; managerName: string | null }
  | { state: "installing"; version: string | null; receivedBytes: number; totalBytes: number | null }
  | {
      state: "ready";
      source: OmpSource;
      path: string;
      version: string;
      /** 低于支持的最低版本，提示升级。 */
      belowMinimum: boolean;
      /** 自管时已下载好、新任务会用到的版本。 */
      stagedUpdate: string | null;
      /** 构建服务上更新的版本；只在非自管（用户自装、他人管理）时由检查写入，用于提示"有新版本"。自管的直接装上，不会有。 */
      availableVersion?: string | null;
    }
  /** 用户拒绝接管，而 PATH 上的是脚本，启动不了。 */
  | { state: "unusable"; path: string; reason: "script_launcher" }
  | { state: "error"; stage: "discover" | "download" | "verify" | "install" | "path"; message: string }
  /** PATH 上没有 omp，等用户点"下载并安装"。version/sizeBytes 来自构建服务，查不到时为 null。 */
  | { state: "missing"; version: string | null; sizeBytes: number | null; source: string };

/** 订阅账号的一个额度窗口（5 小时、每周等）。usedFraction 0..1，超过 1 是超额；provider 没给就是 null。 */
export interface QuotaLimit {
  id: string;
  label: string;
  windowLabel: string | null;
  usedFraction: number | null;
  /** 窗口重置时间（毫秒时间戳）。 */
  resetsAt: number | null;
  status: "ok" | "warning" | "exhausted" | "unknown";
}

/** 重置券（omp 的 `resetCredits`）：攒着的"重置额度"次数。照 omp usage-display.ts 的 `nM` 归一。 */
export interface QuotaResetCredits {
  bankedCount: number;
  redeemableCount: number;
  /** 最近一张未过期券的到期时间（毫秒时间戳）；都过期了是最近过期的那张；没有到期信息时 null。 */
  soonestExpiryAt: number | null;
  /** 现在用不了的原因（omp 的原文，英文）；能用时 null。 */
  unavailableReason: string | null;
}

export interface QuotaAccount {
  provider: string;
  account: string | null;
  limits: QuotaLimit[];
  notes: string[];
  /** omp 取到这份用量的时间（毫秒时间戳）；omp 有约 5 分钟缓存，所以可能比"刚读"早。 */
  fetchedAt: number | null;
  /** 套餐（`metadata.planType`；openai-codex 和内置账号插件带）。 */
  planType: string | null;
  /** 套餐到期 / 下次续费的时间（毫秒时间戳，`metadata.planEndsAt`，内置账号插件带）；不知道时 null。 */
  planEndsAt: number | null;
  /** 会不会自动续费（`metadata.autoRenew`）；插件没说时 null。 */
  autoRenew: boolean | null;
  /** omp 标成 Daybreak 账号（`metadata.daybreak`）。 */
  daybreak: boolean;
  resetCredits: QuotaResetCredits | null;
  /** omp 给这个账号算的 hash（和会话文件 `credential_pin` 同一算法）；没有 accountId / email 时 null。 */
  identityHash: string | null;
}

/** 登录了但 omp 取不到用量的账号（`accountsWithoutUsage`）；label 是 omp 的取名（邮箱 / 账号 id / "API key"）。 */
export interface QuotaUnavailable {
  provider: string;
  label: string;
}

/** `omp usage --json` 的结果；没有登录任何订阅账号时 accounts 为空。 */
export interface QuotaSnapshot {
  generatedAt: number;
  accounts: QuotaAccount[];
  /** 登录了但取不到用量的账号。 */
  unavailable: QuotaUnavailable[];
}

/** 一个 Tavily key 的状态（Tavily `GET /usage`）：unknown 是查不出来（断网、限流、Tavily 出错）。 */
export type TavilyKeyState = "ok" | "exhausted" | "invalid" | "unknown";

/** 设置页 Tavily 的填 key 对话框里的一行：omp 现在用的 key（current）或备用列表里的一个（按列表顺序）。key 本身不回传。 */
export interface TavilyKeyUsage {
  role: "current" | "backup";
  state: TavilyKeyState;
  /** 已用 / 上限（credits）：key 自己设了上限时是 key 的，否则是账号套餐的；回复里没有时 null。 */
  used: number | null;
  limit: number | null;
}

/** 本地时区的一天；没有用量的日子不出现在 days 里。 */
export interface UsageDay {
  /** YYYY-MM-DD */
  date: string;
  requests: number;
  tokens: number;
  costUsd: number;
}

/** 本地时区的一天里一个模型的用量。 */
export interface UsageModelDay extends UsageDay {
  model: string;
  provider: string;
}

/** 近 365 天每日消耗（omp 的 stats.db，只读）。hasDatabase=false：omp 还没建过这个库（从没跑过 `omp stats`）。 */
export interface UsageHeatmap {
  from: string;
  to: string;
  days: UsageDay[];
  /** 同一个窗口里每天每个模型的用量（各模型加起来就是 days 里那天），按日期排；token 和花费都是 0 的不出现。用量对话框按模型统计用。 */
  modelDays: UsageModelDay[];
  hasDatabase: boolean;
}

export interface OmpUpgradeResult {
  exitCode: number | null;
  output: string;
}

export type OmpConfigType = "boolean" | "enum" | "number" | "string" | "array" | "record";

/** omp 的一项设置（`omp config list --json` 合并 `omp config list` 文本输出）。 */
export interface OmpConfigItem {
  key: string;
  /** omp 的分组（`[appearance]` 等）。 */
  tab: string;
  type: OmpConfigType;
  /** omp 自带的英文描述；没有时为空串。 */
  description: string;
  /** enum 的可选值。 */
  options: string[] | null;
  /** 当前生效值；凭据（redacted）和未设置的可选项没有值。 */
  value: unknown;
  hasValue: boolean;
  /** 凭据类字段：只知道"已设置"，值不回传，界面也不允许编辑。 */
  redacted: boolean;
  /** omp 自己的默认值（在空的 agent 目录里读出来的）；和 value 不同就是"已修改"。 */
  defaultValue: unknown;
  hasDefault: boolean;
}

export interface OmpConfigSnapshot {
  ompVersion: string;
  /** 分组按 omp 的顺序。 */
  tabs: string[];
  items: OmpConfigItem[];
}

/** omp 给某个项目（或全局）解析出的新任务默认值，来自在项目目录里跑的 `omp config list`。 */
export interface ModelDefaults {
  /** modelRoles.default 原文（可能带 `:high` 这类后缀）；null = 没设置，omp 自己选。 */
  model: string | null;
  thinkingLevel: string | null;
}

/** omp 的压缩触发设置（`omp config list` 里 compaction.* 的生效值），界面按它算每个模型的"压缩于"。 */
export interface CompactionSettings {
  /** 全局/项目配置里自动压缩是否开着（omp 的 compaction.enabled，默认 true）。 */
  enabled: boolean;
  /** > 0 时是固定的触发 token 数。 */
  thresholdTokens: number;
  /** > 0 时是窗口的百分比（omp 夹到 1–99）。 */
  thresholdPercent: number;
  /** 没设置时为 null（omp 用 max(16384, 窗口 15%)）。 */
  reserveTokens: number | null;
  /** `provider/model-id` 或 `provider/前缀*` → 基数（数字）、`"f90000"`（固定）或 `"80%"`。 */
  modelThresholds: Record<string, number | string>;
  modelThresholdsEnabled: boolean;
  /** 上面几项是不是项目配置改过的。 */
  source: "global" | "project";
}

/** omp 记下的实测速度（agent.db 的 model_perf）；只收 samples > 0 的。 */
export interface ModelPerf {
  tokensPerSecond: number | null;
  /** 首字延迟的平均值，毫秒。 */
  ttftMs: number | null;
  samples: number;
}

/** 模型选择对话框的补充参数：键是 `provider/modelId`，没有实测的模型不在表里。 */
export interface ModelInsights {
  perf: Record<string, ModelPerf>;
  /** 读 omp 设置失败时为 null。 */
  compaction: CompactionSettings | null;
}

export interface DefaultModelInfo {
  key: ModelKey;
  name: string;
  /** omp 的思考选择（get_state 的 configuredThinkingLevel）：自动模式是 `auto`。 */
  thinkingLevel: ConfiguredThinkingLevel | null;
}

/**
 * 输入框工具行上次读到的数据（主进程存在 userData/startup-cache.json）。这些都要问 omp，冷启动要一两秒；
 * 渲染进程启动时先拿它把工具行画完整，现读的结果到了再替换。缺的项 = 从没读到过。
 */
export interface StartupSnapshot {
  defaultModel?: DefaultModelInfo | null;
  models?: ModelOption[];
  /** 按项目（键是 projectId，不在项目里是 "global"）。 */
  modelDefaults?: Record<string, ModelDefaults>;
  /** provider -> 有没有 OAuth 登录凭据（费用后面的 "(sub)"）。 */
  subscriptions?: Record<string, boolean>;
  approvalMode?: ApprovalMode;
}

export interface OmpConfigWriteResult {
  key: string;
  value: unknown;
  hasValue: boolean;
  redacted: boolean;
  /** 写进去了，但生效值仍由别处提供：环境变量名，或 `project`/`overlay`/`runtime`。 */
  overriddenBy?: string;
  /** 已保存的值是空白，正在用的是这个后备环境变量。 */
  fallbackEnv?: string;
}

// ───────── 函数 ─────────

/** 外壳界面状态，主进程持久化；窗口位置/尺寸/最大化由主进程自己记，不经过渲染进程。 */
export interface ShellState {
  /** 侧栏宽度（px），200–360，默认 240。 */
  sidebarWidth: number;
  sidebarCollapsed: boolean;
  /** 终端面板高度（px），120–4000；实际上限（主区 70%）由界面夹取。 */
  terminalHeight: number;
  /** 旧版侧栏分段（Electron 共存兼容字段）：主进程仍读写校验，渲染进程不再使用。 */
  historyOrder: HistoryOrder;
  /** 侧栏视图（路径 / 语义 / 标签 / 最近），默认 "path"；归档态不持久化。 */
  sidebarView: SidebarView;
  /** 分组内展平子会话（不按分叉缩进）；默认 false。 */
  sidebarFlatten: boolean;
  /** 对话列宽度：占主区面板宽度的百分比（40–100，最多两位小数）；null = 默认 80。实际宽度仍夹在 840–1200 和主区 − 2×留白之间。 */
  conversationWidth: number | null;
  /** 侧栏"按文件夹"排列里文件夹的顺序（文件夹 key：小写、正斜杠、无尾斜杠的路径），用户拖出来的；最多 limits.folderOrderMax 个。 */
  folderOrder: string[];
  /** 路径视图里置顶的文件夹（文件夹 key，同 folderOrder），从上到下；移出列表的也留着，再打开还是置顶。最多 limits.folderOrderMax 个。 */
  pinnedFolders: string[];
  /** 侧栏下半的文件区展开着（默认展开）；收起时只剩标题行。 */
  sidebarFilesOpen: boolean;
  /** 文件区占侧栏列表 + 文件区总高的百分比（limits.sidebarFilesShareRange，整数）；null = 默认 50。 */
  sidebarFilesShare: number | null;
  /** 顶栏的任务标签（spec §3.1「任务标签」），从左到右；开着标签的任务不关 omp 进程，关标签 = 关进程。重启后恢复。 */
  openTabs: TaskId[];
  /** 当前标签；null = 新任务草稿（草稿标签不存）。 */
  activeTab: TaskId | null;
  /** 任务颜色（标签和侧栏任务行左边的竖色条，spec §4.6）：任务 id → 1…taskColorCount（对应 --chart-1…）；没颜色的不在里面。 */
  taskColors: Record<TaskId, number>;
}

export type HistoryOrder = "folder" | "chats";
export const historyOrders: readonly HistoryOrder[] = ["folder", "chats"];

/** 输入框右键菜单的编辑命令（editField），名字和 webContents 的方法一致。 */
export const editCommands = ["undo", "cut", "copy", "paste", "selectAll"] as const;
export type EditCommand = (typeof editCommands)[number];

/**
 * 系统三键随遮罩变暗 / 恢复时跟哪种遮罩动画（setTitleBarDimmed）：scrim = 弹窗的遮罩（淡入 --dur-fade）；
 * palette = 命令面板（淡入 --dur-fast，减少动效时不淡入）；zoom = 过程区放大看图，遮罩随整窗交叉淡入出现、消失。
 */
export const titleBarFades = ["scrim", "palette", "zoom"] as const;
export type TitleBarFade = (typeof titleBarFades)[number];

/** 设置里可选的一个终端 shell：给人看的名字和可执行文件的绝对路径。 */
export interface TerminalShellOption {
  name: string;
  path: string;
}

/** openTerminal 的结果。 */
export interface TerminalOpenResult {
  /** 终端的工作目录，只用于显示（任务 cwd：worktree 根或项目目录）。 */
  cwd: string;
  /** shell 的可执行文件名，如 `pwsh.exe`。 */
  shell: string;
  /** true = 复用了还活着的终端（面板隐藏后再打开、渲染进程重载）；false = 新起的。 */
  reopened: boolean;
  /** 已有的输出（最近一段），复用时用来还原屏幕；新起的为空串。 */
  backlog: string;
}

export interface BrowserBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export const browserActions = ["back", "forward", "reload", "stop"] as const;
export type BrowserAction = (typeof browserActions)[number];

/** 任务页面的状态；还没建页面时 url 为空串。 */
export interface BrowserState {
  taskId: TaskId;
  url: string;
  title: string;
  loading: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
}

export interface StudioInvokeApi {
  // 应用
  getAppInfo(): Promise<AppInfo>;
  getSettings(): Promise<StudioSettings>;
  setLocale(preference: LocalePreference): Promise<void>;
  setTheme(preference: ThemePreference): Promise<void>;
  setBackdrop(mode: BackdropMode): Promise<void>;
  setBackdropStrength(strength: BackdropStrength): Promise<void>;
  /** 弹文件对话框选一张图（png / jpg / webp / gif / avif，不超过 limits.backdropMaxBytes），复制进 userData/backdrops 并把背景图切到 custom；用户取消返回 false。 */
  chooseBackdropImage(): Promise<boolean>;
  setGlass(on: boolean): Promise<void>;
  /** 整个软件的字号（正文 pt，fontSizeSteps 之一）：主进程 webContents.setZoomFactor(字号 / 15)。 */
  setFontSize(size: number): Promise<void>;
  /** 对话区字号（fontSizeSteps 之一，null 跟随界面字号）。 */
  setChatFontSize(size: number | null): Promise<void>;
  /** 输入框字号（fontSizeSteps 之一，null 跟随对话区字号）。 */
  setComposerFontSize(size: number | null): Promise<void>;
  /** 应用自己联网用的代理（http / https / socks5 地址，见 shared/proxy.ts）；null 跟随系统代理。地址不合法时 reject。 */
  setProxy(url: string | null): Promise<void>;
  /** 用系统浏览器打开链接；只接受 http/https。 */
  openExternal(url: string): Promise<void>;
  /** 在资源管理器里打开 userData/logs。 */
  openLogsFolder(): Promise<void>;
  /** 弹保存对话框导出诊断信息（版本、系统、omp 状态、设置、最近日志，已脱敏）；用户取消返回 false。 */
  exportDiagnostics(): Promise<boolean>;
  /** 窗口外壳的界面状态（侧栏宽度/折叠），存在 userData/window-state.json。 */
  getShellState(): Promise<ShellState>;
  setShellState(patch: Partial<ShellState>): Promise<void>;
  /** 有遮罩的弹窗（模型选择、命令面板、确认框等）打开/全部关闭时调用：系统三键（titleBarOverlay）的颜色跟着遮罩一起变暗/恢复。 */
  setTitleBarDimmed(dimmed: boolean, fade: TitleBarFade): Promise<void>;
  /**
   * 网页的 <html data-theme> 换了：系统三键跟着换。crossfade = 网页这次整窗交叉淡入，在淡入开始时调用，三键一起淡入；
   * 否则（启动时第一次套用、淡入被跳过）直接换。
   */
  setTitleBarTheme(theme: ThemePreference, crossfade: boolean): Promise<void>;
  /** 渲染进程第一帧（设置已读到、主题已套上）画完了：主进程这时才把启动时的窗口淡入显示。只有第一次有效，重载页面不再显示窗口。 */
  windowReady(): Promise<void>;
  /** 输入框右键菜单：对当前获得焦点的输入框执行编辑命令（主进程调 webContents 的同名方法；粘贴不经过渲染进程读剪贴板）。 */
  editField(command: EditCommand): Promise<void>;

  // 项目
  listProjects(): Promise<Project[]>;
  /** 主进程弹系统目录选择框；取消时返回 null。 */
  addProject(): Promise<Project | null>;
  /** 创建（已存在则复用）AppInfo.chatsDir 并加入项目；没有项目时直接发送用。 */
  ensureChatsProject(): Promise<Project>;
  /** 只从列表移除（项目藏起来，这个目录的历史会话也不列出），不动磁盘、不归档任务；再打开这个文件夹时重新显示。 */
  removeProject(projectId: ProjectId): Promise<void>;

  // 任务
  listTasks(): Promise<TaskState[]>;
  createTask(input: CreateTaskInput): Promise<TaskState>;
  /** 切到这个任务：需要时拉起 omp 并恢复会话，并清除 unread。启动失败不 reject，状态里有 error。 */
  openTask(taskId: TaskId): Promise<void>;
  /** 任务的节点树快照（不拉起进程）；用于丢帧或渲染进程重载后的重同步。从这时起这个任务的批次推给渲染进程（`tspBatch`）。 */
  getTspSnapshot(taskId: TaskId): Promise<TspSnapshot>;
  /** 渲染进程丢掉了这个任务的镜像：主进程不再推它的批次，下次 `getTspSnapshot` 再登记。 */
  releaseTspDocument(taskId: TaskId): Promise<void>;
  /**
   * 快照和批次里只有 blob 的 id，字节按需用这个取：任务当前 omp 的文档里的，没有进程时是上一个进程退出时留下的。
   * 没有这个 blob（进程换了、快照被释放）为 null。`blobId` 是 sha256 十六进制。
   */
  getTspBlob(taskId: TaskId, blobId: string): Promise<TspBlobBytes | null>;
  /**
   * 主进程已发给渲染进程的最后一条 TSP 消息的序号（先把攒着的批次发出去；窗口藏着压下了批次时是压下之前的那条）。结束一次"驱动"
   * （聚焦子代理、读上下文报告）前，渲染进程等自己的镜像追上它：IPC 回复可能比之前发出的批次先到，不等就会把 omp 已经关掉的弹窗再画一帧。
   */
  getTspSeq(taskId: TaskId): Promise<number>;
  /** 用量脚注（omp 恢复会话时不重发，从会话文件补）；读不到时 `{ turns: [] }`，不抛错。 */
  getTspSessionExtras(taskId: TaskId): Promise<TspSessionExtras>;
  /**
   * 回复里 ```svg 图的源码：omp 在 TSP 里只发它按自己主题栅格化的 PNG，studio 按签名（shared/tsp/figures.ts）从会话文件找回源码自己画。
   * 这段文字里的 svg 源码按出现顺序；会话文件里还没有（回复还没写盘）、对应了不同的图时为 null，不抛错。
   */
  getTspFigureSources(taskId: TaskId, signature: string): Promise<readonly string[] | null>;
  /**
   * omp 现算的上下文构成：主进程点 omp 输入框上的上下文 meter，读它弹出的报告再关掉（运行中也能读）。
   * 没有 omp 进程、输入框被提问 / 审批 / 全屏面板占着时为 null。
   */
  readTspContext(taskId: TaskId): Promise<ContextReport | null>;
  /**
   * omp /context 的分类详情：打开报告后逐个分类读 omp 的条目预览，再关掉。
   * 读不到（没有进程、输入框被占、omp 没有分类）为 null。
   */
  readTspContextDetail(taskId: TaskId): Promise<ContextDetail | null>;
  /** 把一个终端 → 程序事件（action / select / activate / toggle / change / edit / undo / send / focus）发给 omp。 */
  sendTspEvent(taskId: TaskId, event: TspEvent): Promise<void>;
  /** 按键字节（xterm 序列）原样写进伪终端。 */
  sendTspKeys(taskId: TaskId, data: string): Promise<void>;
  /** 对话区按等宽字符算出的列数变了（omp 用它决定 ansi / rows 的宽度）。 */
  resizeTsp(taskId: TaskId, cols: number): Promise<void>;
  /** 应答到达（消息被 omp 接收）即 resolve，不等这一轮跑完。 */
  sendPrompt(taskId: TaskId, input: PromptInput): Promise<void>;
  /** 工作流运行中选择“否”：存入主进程的待发送队列，等工作流和前面的工作都结束后再自动发送。 */
  deferPrompt(taskId: TaskId, input: DeferPromptInput): Promise<void>;
  /** 取出等待工作流的一条消息放进输入框（从队列移除，保留图片）。 */
  editDeferredPrompt(taskId: TaskId, itemId: string): Promise<RestoredDraft>;
  /** 移除等待工作流的一条消息。 */
  removeDeferredPrompt(taskId: TaskId, itemId: string): Promise<void>;
  /** 按 itemIds 给出的顺序重排等待工作流的消息队列（必须包含当前全部条目）。 */
  reorderDeferredPrompts(taskId: TaskId, itemIds: string[]): Promise<void>;
  /** 立即发送等待工作流队列里指定的一条消息（不等待工作流结束）。 */
  sendDeferredPromptNow(taskId: TaskId, itemId: string): Promise<void>;
  /** 中断当前轮并处理 omp 已有队列；不取回、不重新发送消息。 */
  submitQueuedMessages(taskId: TaskId): Promise<void>;
  /** 立即发送 omp 队列里指定的一条消息：中断当前轮，只把这一条交给下一个请求，其余按原顺序继续排队。 */
  submitQueuedMessageNow(taskId: TaskId, itemId: string): Promise<void>;
  /** 编辑 omp 队列里指定的一条消息：取出放进 Studio 草稿，其余按原顺序留在队列里。返回的草稿不含 omp 的 `=>` 内部标记。 */
  editQueuedMessage(taskId: TaskId, itemId: string): Promise<RestoredDraft>;
  /** 移除 omp 队列里指定的一条消息：不放进草稿，其余按原顺序留在队列里。 */
  removeQueuedMessage(taskId: TaskId, itemId: string): Promise<void>;
  /** 按 itemIds 给出的顺序重排 omp 队列（当前队列全部条目；只能在插话 / 稍后各自的组内调整）。 */
  reorderQueuedMessages(taskId: TaskId, itemIds: string[]): Promise<void>;
  /** 停止：撤回排队消息并中止当前一轮。 */
  stopTask(taskId: TaskId): Promise<RestoredQueue>;
  renameTask(taskId: TaskId, title: string): Promise<void>;
  /** 关掉进程并从侧栏移除；会话文件不动。 */
  archiveTask(taskId: TaskId): Promise<void>;
  /** 删除会话（不可撤销）：经任务自己的（或临时起的）omp 发 `/delete` 删掉会话文件，确认删掉后去掉任务记录（taskRemoved）。失败时任务不动，错误带 omp 的原话。 */
  deleteTask(taskId: TaskId): Promise<void>;
  listTaskModels(taskId: TaskId): Promise<ModelOption[]>;
  setTaskModel(taskId: TaskId, model: ModelKey): Promise<void>;
  setTaskThinkingLevel(taskId: TaskId, level: TaskThinkingLevel): Promise<void>;
  /** `/fast`：模型不支持时 reject（omp 的 toast 原文）。 */
  setTaskFastMode(taskId: TaskId, enabled: boolean): Promise<void>;
  /** `/slow`：模型不支持时 reject（omp 的 toast 原文）。 */
  setTaskSlowMode(taskId: TaskId, enabled: boolean): Promise<void>;
  /**
   * 本会话的自动压缩阈值：null = 跟随全局；0 = 不压缩；5–100 的 5 的倍数 = 本会话百分比阈值。
   * 写任务的 `--config` 覆盖层（运行中的 omp 自动重读）并写回 tasks.json，不改 ~/.omp 配置。
   */
  setTaskAutoCompactThreshold(taskId: TaskId, threshold: number | null): Promise<void>;

  // 内置终端（阶段 6）：一个任务 / 草稿可以开多个终端标签，每个标签用 TerminalSlotKey 区分；cwd 仍由主进程按基础键定（worktree 根或项目目录），渲染进程不传路径。
  /** 打开某个终端标签：已有活着的就复用（返回 backlog），否则在目录里新起 shell（任务的有效目录；草稿的项目目录，无项目时是 chats 目录）。目录已不存在时 reject。 */
  openTerminal(key: TerminalSlotKey, cols: number, rows: number): Promise<TerminalOpenResult>;
  /** 把键盘输入写给终端；没有终端时静默忽略。 */
  writeTerminal(key: TerminalSlotKey, data: string): Promise<void>;
  resizeTerminal(key: TerminalSlotKey, cols: number, rows: number): Promise<void>;
  /** 面板卸载：shell 照跑，输出只进 backlog、不再发 terminalData，直到下一次 openTerminal。没有终端时静默忽略。 */
  unsubscribeTerminal(key: TerminalSlotKey): Promise<void>;
  /** 结束终端（整棵进程树）。传 TerminalSlotKey 只关这个标签；传基础键（任务 / 草稿）关掉它的全部终端标签。没有终端时静默成功。 */
  closeTerminal(key: TerminalKey | TerminalSlotKey): Promise<void>;
  /** 草稿建出任务后把草稿的全部终端标签交给任务（同一个 shell、同一份 backlog，标签 id 保持不变）；草稿没有终端时返回 false。任务已有终端时不动草稿的。 */
  rekeyTerminal(from: DraftKey, to: TaskId): Promise<boolean>;
  /** 设置里可选的 shell：本机检测到的（只列存在的）。 */
  listTerminalShells(): Promise<TerminalShellOption[]>;
  /** 设成检测列表里的一个（路径必须在 listTerminalShells 里），null = 自动。只影响之后新开的终端。 */
  setTerminalShell(path: string | null): Promise<void>;
  /** 弹主进程的文件对话框选一个可执行文件作终端 shell；用户取消返回 false。 */
  chooseTerminalShell(): Promise<boolean>;

  // 浏览器面板（右栏，docs/architecture/browser.md）：每个任务一个页面，也是给 omp 的 `browser` 工具用的 CDP 浏览器。
  /**
   * 面板占的位置（CSS 像素，相对窗口内容区左上角）；"covered" = 面板开着但页面先藏起来（被弹窗、菜单挡住），null = 面板关了。
   * 面板显示时没有页面就建。任务不存在时 reject。
   */
  placeBrowser(taskId: TaskId, bounds: BrowserBounds | "covered" | null): Promise<BrowserState>;
  /** 在任务的页面里打开地址栏里的文字：网址（没写协议补 https://，本机地址补 http://），带空格的当搜索词。只放行 http/https。 */
  navigateBrowser(taskId: TaskId, text: string): Promise<void>;
  browserAction(taskId: TaskId, action: BrowserAction): Promise<void>;

  // 会话历史
  /** projectId 为 null 时列出所有项目的会话。只读 ~/.omp。 */
  listSessions(projectId: ProjectId | null): Promise<SessionSummary[]>;
  /** 以会话自己的 cwd 新建任务并恢复它；已挂在任务上时返回那个任务。 */
  resumeSession(sessionId: string): Promise<TaskState>;
  /** 把会话的 cwd 加入项目（已存在则复用）但不创建任务；侧栏里只有历史会话的文件夹点"+"时用。目录已不存在时拒绝。 */
  ensureSessionProject(sessionId: string): Promise<Project>;
  /** 归档一条历史会话（还没挂在任务上的，或挂在任务上的按任务归档）：不在列表里列出，从"已归档"点开恢复。会话文件不动。 */
  archiveSession(sessionId: string): Promise<void>;
  /** 删除一条历史会话（已归档的、终端里开的；挂在任务上的按任务删），同 deleteTask。别的 omp 正开着这个会话时拒绝。 */
  deleteSession(sessionId: string): Promise<void>;
  // 会话管理（设置页）：盘点 omp 会话目录里的主会话、回溯旧版本、隐藏项目、空壳会话和附属记录。
  getSessionStorageSnapshot(): Promise<SessionStorageSnapshot>;
  /** 在系统文件管理器里打开 omp 的会话目录（主进程按自己的路径算，渲染进程不传路径）。 */
  openSessionsFolder(): Promise<void>;
  /** 恢复被"移出列表"的项目：只取消 hidden，不丢任务和会话。 */
  restoreSessionProject(projectId: ProjectId): Promise<void>;
  /** 把一个回溯旧版本（leftSessionFiles）恢复正常历史会话（从任务的隐藏列表里拿掉，不动文件）。 */
  restoreLeftSession(sessionId: string): Promise<void>;
  /** 删除设置页里列出的一条主会话：任务会话走 deleteTask、历史/回溯旧版/空壳走 omp `/delete`，并清掉残留 left 引用。 */
  deleteManagedSession(sessionId: string): Promise<void>;
  /** 把没有主会话文件的孤立附属目录移到系统回收站（可还原），只收快照里的 artifactKey。 */
  trashOrphanSessionArtifacts(artifactKeys: string[]): Promise<TrashOrphanResult>;
  // 侧栏整理（userData/sidebar-organize.json）：语义文件夹归属和标签；变更接口都返回最新完整快照。
  getSidebarOrganize(): Promise<SidebarOrganize>;
  /** 新建语义文件夹；parentId 为 null 是顶层。 */
  createSemanticFolder(name: string, parentId: string | null): Promise<SidebarOrganize>;
  renameSemanticFolder(folderId: string, name: string): Promise<SidebarOrganize>;
  /** 拖拽语义文件夹：改父文件夹（null = 根）并插到目标同级的 beforeId 前（null = 同级最后）；整棵子树跟着移动。 */
  moveSemanticFolder(folderId: string, parentId: string | null, beforeId: string | null): Promise<SidebarOrganize>;
  /** 递归删除文件夹分支；里面会话的归属清掉（会话本身不动）。 */
  deleteSemanticFolder(folderId: string): Promise<SidebarOrganize>;
  /** 会话归属语义文件夹；folderId 为 null 清回未分类。 */
  assignSessionFolder(sessionId: string, folderId: string | null): Promise<SidebarOrganize>;
  /** 跨语义文件夹拖拽：改归属并同时写入目标分组的手动顺序（folderId 为 null = 未分类）；旧分组里的该会话 key 一起清掉。 */
  moveSemanticSession(sessionId: string, folderId: string | null, order: string[]): Promise<SidebarOrganize>;
  /** 设置会话标签（去重、规范化、忽略大小写复用已有名字）；未使用的标签自动移除。 */
  setSessionTags(sessionId: string, tags: string[]): Promise<SidebarOrganize>;
  /** 记住某个分组（路径 / 语义 / 标签）里的手动行顺序；为空表示恢复默认排序。 */
  setSidebarItemOrder(groupKey: string, order: string[]): Promise<SidebarOrganize>;
  /** 在系统文件管理器里显示项目目录（主进程用自己记的路径，渲染进程不传路径）。 */
  revealProject(projectId: ProjectId): Promise<void>;
  /** 在系统文件管理器里选中任务的会话文件；任务还没有会话文件时拒绝。 */
  revealTaskSession(taskId: TaskId): Promise<void>;
  /** 任务的会话 id 和文件路径，用于侧栏菜单的"复制"；还没有会话文件时返回 null。 */
  getTaskSessionRef(taskId: TaskId): Promise<TaskSessionRef | null>;
  /** 本会话按模型的 token 和费用：读任务的会话文件（只读）；还没有会话文件时 models 为空。 */
  getSessionModelUsage(taskId: TaskId): Promise<SessionModelUsage>;
  /** 会话信息对话框的数据：会话文件头、置顶（只读 `<agentDir>/session-pins.json`）、按模型的用量（会话文件，和输入框同口径）。不碰 stats.db。 */
  getTaskSessionInfo(taskId: TaskId): Promise<TaskSessionInfo>;
  /** 构建会话的批准计划（没有或不是构建会话时为 null）；只读会话文件 `mode_change`，不写 ~/.omp。 */
  getTaskPlan(taskId: TaskId): Promise<TaskPlanInfo | null>;
  /** 请求记录：`stats.db` 的 messages + tool_calls，按时间从新到旧；`refresh` = 先让 omp 自己跑一次 `omp stats --json` 同步 stats.db 再读（它只在 omp stats 运行时同步，见 omp-usage.md）。表结构对不上时 reject（StatsSchemaError）。 */
  getTaskSessionTrace(taskId: TaskId, refresh: boolean): Promise<SessionTrace>;
  /** 分享确认框要说明的设置：`omp config list --json` 在任务目录下的 share.serverUrl / share.store / share.redactSecrets。 */
  getShareSettings(taskId: TaskId): Promise<ShareSettings>;
  /**
   * 分享：`omp share <会话文件> [--gist]`，把加密快照上传到 share.serverUrl（或 gist）。**会上传会话内容**，界面必须先经确认框。
   * 会话文件还没有时 reject；omp 非 0 退出时 reject（带 omp 的错误行）。
   */
  shareTask(taskId: TaskId, gist: boolean): Promise<ShareResult>;
  /** 任务当前可用的斜杠命令（get_available_commands）；`null` = 草稿页（还没有任务），用服务进程的列表。没有可用的 omp 进程时返回空数组。 */
  listSlashCommands(taskId: TaskId | null): Promise<AvailableSlashCommand[]>;
  /** 输入框草稿（文字）：key 是任务 id 或 `new:<projectId>`。主进程持久化，重启不丢。 */
  getDrafts(): Promise<Record<string, string>>;
  saveDraft(key: string, text: string): Promise<void>;
  /** 这个项目发过的消息（studio 自己存在 userData/input-history.json，从旧到新，最多 200 条）：输入框 ↑ 翻看和 Ctrl+R 搜索用。 */
  getInputHistory(projectId: ProjectId): Promise<string[]>;
  /** 记一条发出去的消息（只存文字；空的、太长的、和上一条相同的不记）。 */
  recordInputHistory(projectId: ProjectId, text: string): Promise<void>;
  /** 压缩上下文：发 `/compact`，等 omp 画出压缩分隔；失败（会话太小等）以 omp 的原文 reject。任务没有进程时先拉起。 */
  compactTask(taskId: TaskId): Promise<void>;
  /** 重开会话：结束这个任务的 omp 进程，再用 `--resume` 恢复同一个会话文件（等于终端里退出再进）。`restartable` 为 false 时 reject。 */
  restartTask(taskId: TaskId): Promise<void>;
  /**
   * 关掉任务的标签页：结束这个任务的 omp 进程，任务和对话快照留着（状态 stopped）；忙（在跑、在等你、后台还有工作）也关，
   * 确认由渲染进程在关标签页前做。再打开它或发消息时用 `--resume` 恢复同一个会话文件。没有进程时什么也不做。
   */
  closeTask(taskId: TaskId): Promise<void>;
  /**
   * 会话级斜杠命令（native-ui-plan I1）：封闭联合类型，主进程拼命令文本，在该任务自己的 omp 里执行；返回 omp 的状态 toast 原文。
   * 任务没有进程时先拉起；omp 报错（别的 toast）时以原文 reject。渲染进程不传自由文本。
   */
  runTaskCommand(taskId: TaskId, cmd: TaskCommand): Promise<{ text: string }>;
  /**
   * 和会话无关的内置命令（native-ui-plan I2）：scope=null 在服务进程（用户范围）执行；`{ projectId }` 在该项目目录里的短命 rpc-ui 执行。
   * 只放行 get_available_commands 里 source 为 builtin 的命令；omp 应答 agentInvoked:true（会调模型）视为失败。
   */
  runBuiltin(cmd: BuiltinCommand, scope: { projectId: ProjectId } | null): Promise<{ text: string }>;
  /**
   * 导出对话为 HTML（对会话文件跑 `omp --export`）：主进程弹保存对话框（默认桌面、`<标题>-<日期>.html`）并决定路径，渲染进程不传路径。
   * 用户取消返回 null；成功返回写出的文件名。还没有会话文件时 reject。
   */
  exportTaskHtml(taskId: TaskId): Promise<{ fileName: string } | null>;
  /** 在系统文件管理器里选中该任务最近一次导出的文件（只认主进程自己写过的路径）；没导出过时拒绝。 */
  revealTaskExport(taskId: TaskId): Promise<void>;
  /**
   * 目标模式（`/goal`）：`create` 带目标文字（1–`limits.goalObjectiveMaxChars` 字符）创建，`pause` / `resume` / `drop` 作用于当前目标，
   * `get` 只读。返回操作后的目标（没有目标为 null）。omp 拒绝时（已有目标、计划模式、没有可恢复的目标…）reject，原文透传。
   */
  taskGoal(taskId: TaskId, op: GoalOp, objective?: string): Promise<TaskGoal | null>;
  /**
   * 用系统默认应用打开任务工作目录里的文件。relPath 相对根目录，或为根内的绝对路径，主进程校验落在根之内；`root` 缺省 / 0 = 任务 cwd，
   * 1…n = 第 n 个额外工作区目录（`TaskState.workspaceDirs`，主进程按自己记的列表取，渲染进程不传绝对路径）。
   */
  openTaskFile(taskId: TaskId, relPath: string, root?: number): Promise<void>;
  /** 在系统文件管理器里选中任务根目录里的文件。校验同 openTaskFile。 */
  revealTaskFile(taskId: TaskId, relPath: string, root?: number): Promise<void>;
  /** 弹系统文件夹选择框（主进程），选中后在这个任务里执行 `/add-dir`；返回 omp 的输出，取消返回 null。omp 拒绝时以原文 reject。 */
  addWorkspaceDir(taskId: TaskId): Promise<{ text: string } | null>;
  /** 移除第 `root`（1…n，同 ProjectFilesTarget.root）个额外工作区目录：主进程按它自己记的列表取路径执行 `/remove-dir`。 */
  removeWorkspaceDir(taskId: TaskId, root: number): Promise<{ text: string }>;
  /** 向 omp 重新问一次 `/dirs`，更新 TaskState.workspaceDirs（任务没有进程时什么都不做，列表本来就是空的）。 */
  refreshWorkspaceDirs(taskId: TaskId): Promise<void>;
  /** 在系统文件管理器里打开任务的工作目录（项目目录，或开了工作树时的 worktree 根）；不是会话文件所在的 ~/.omp 目录。 */
  openTaskFolder(taskId: TaskId): Promise<void>;
  /**
   * 读根目录（任务工作目录，或草稿的项目目录）里的文件供右侧预览：relPath 相对根目录（落在根内的绝对路径会换算），越界 reject。
   * 文本 > 2 MB、图片 > 20 MB、PDF > 100 MB 返回 too_large；文件不存在返回 missing（不 reject）。位图和 PDF 不读内容，给
   * `imageUrl` / `pdfUrl`（见 PreviewFile）。
   */
  readPreviewFile(target: ProjectFilesTarget, relPath: string): Promise<PreviewFile>;
  /** 显式文件链接直接预览本机文件，不弹选择或授权；目录外只读，不改变文件树及自动图片的工作区限制。 */
  readLinkedPreviewFile(taskId: TaskId, path: string): Promise<PreviewFile>;
  /** 用系统默认浏览器打开回答里内嵌的本地网页（`.html` / `.htm`，可以在任务目录外；路径规则同 readLinkedPreviewFile）。只在用户点按钮时调。 */
  openLinkedHtml(taskId: TaskId, path: string): Promise<void>;
  /**
   * 查看已预览文件在磁盘上的当前大小和修改时间（不读内容），供 PDF 阅读器提示「有更新版本」。
   * target / path 用打开时的同一组参数；fromLink 对应用 readLinkedPreviewFile 打开的链接（path 是返回的绝对路径）。
   */
  previewFileVersion(target: ProjectFilesTarget, path: string, fromLink?: boolean): Promise<PreviewFileVersion>;
  /** 分叉 / 回溯带回来的 `[IMG]` 占位：读本地图片字节让输入框恢复附件；相对路径按任务工作目录解析，读不到或不支持返回 null。 */
  readLinkedImage(taskId: TaskId, path: string): Promise<LinkedImageBytes | null>;
  /** Resolve prose path candidates against the task cwd/workspace roots without reading file contents. */
  resolvePathLinks(taskId: TaskId, paths: readonly string[]): Promise<ResolvedPathLink[]>;
  /** Open an existing local file or folder with the OS default action (Ctrl+right-click menu row 2). */
  openPathWithSystem(path: string): Promise<void>;
  /** Shell icon for a local file/folder, as a PNG data URL; null when the OS cannot provide one. */
  getPathIcon(path: string): Promise<string | null>;
  /** 原生文件右键菜单：仅复制完整路径或在系统文件管理器中定位，不读取内容或授予目录权限。 */
  showFileContextMenu(target: ProjectFilesTarget, path: string): Promise<void>;
  /**
   * 文件预览里的网页（HTML 文件、回答里的 html 片段）交给主进程放在内存里，返回随机 token；iframe 加载
   * `previewUrl(token)`。那是独立的源，响应头带固定 CSP（主进程 window/preview-protocol.ts），应用页面的 CSP 管不到它的脚本。
   * 超过 `limits.htmlPreviewMaxChars` reject。用完（面板关、内容换）调 releaseHtmlPreview；主窗口重载或关闭时主进程全部清掉。
   */
  registerHtmlPreview(html: string): Promise<string>;
  /** 丢掉 registerHtmlPreview 登记的网页，之后那个地址 404；不认识的 token 什么都不做。 */
  releaseHtmlPreview(token: string): Promise<void>;
  /**
   * 文件面板的文件树：列根目录（任务 cwd，开了工作树就是工作树目录；或草稿的项目目录）下 relDir 这一层（"" = 根）。
   * 目录在前、文件在后按名字排序，`.git` 不列出，被 .gitignore 忽略的条目带 ignored 标记；
   * relDir 越界（绝对路径、`..`、符号链接指到根外）reject；目录不存在返回空列表；符号链接指到根外的条目不列出。
   */
  listDirectory(target: ProjectFilesTarget, relDir: string): Promise<DirListing>;
  /** `@` 文件引用补全：目录由主进程按任务（或新任务草稿的项目）查出，只返回相对路径，最多 20 条；query 含绝对路径或 `..` 时 reject。 */
  listProjectFiles(target: ProjectFilesTarget, query: string): Promise<string[]>;

  // 会话树与分叉（docs/architecture/session-tree.md）
  /**
   * 给会话树里的条目（用户消息 / 压缩点 / 分支摘要）打标签；`label` 为 null 或空串 = 清除。由 omp 的 `/tree` 选择器（Shift+L）完成，
   * 要求这一轮已结束；标签写进会话文件的 `label` 条目，下次读树时带出。
   */
  labelTreeEntry(taskId: TaskId, entryId: string, label: string | null): Promise<void>;
  /** 会话里的用户消息树：只读会话文件（不拉起进程，还没有会话文件时 nodes 为空）。 */
  getSessionTree(taskId: TaskId): Promise<SessionTreeView>;
  /** 主聊天区显示压缩前历史：默认开，存进设置（全局，不是每个任务）。 */
  setShowPreCompactionHistory(on: boolean): Promise<void>;
  /**
   * 当前分支上最后一次压缩之前的历史：用户消息、AI 回复、压缩分隔点和分支摘要。
   * 只读会话文件；没压缩过、文件缺失或损坏时 nodes 为空。
   */
  getPreCompactionHistory(taskId: TaskId): Promise<PreCompactionHistory>;
  /**
   * 这个任务的项目装了 omp-dynamic-workflows 插件吗（用户范围或项目范围）：只读 omp 的插件登记文件，不拉起进程、不调 CLI。
   * 右上角的 workflow 面板入口只在装了以后出现，没装时面板永远是空的。
   */
  workflowsAvailable(taskId: TaskId): Promise<boolean>;
  /**
   * 这个任务会话的 workflow web console 地址（插件写在 run record 旁边，带进程内 token）；
   * 没有、进程已退出或会话不匹配时为 null。面板里的「Web 控制台」按钮只在有地址时出现。
   */
  getWorkflowWebConsole(taskId: TaskId): Promise<string | null>;
  /**
   * 这个任务的 workflow 触发设置（与插件共用 `~/.omp/workflows/settings.json`，项目覆盖文件存在时合并）。
   * 文件缺失 / 损坏时返回默认值（自动触发开、模式 keyword、触发词 workflow）。
   */
  getWorkflowSettings(taskId: TaskId): Promise<WorkflowTriggerSettings>;
  /**
   * 保存触发设置：合并进全局文件（未知字段原样保留），已存在的项目覆盖文件同样改写；
   * 返回保存后实际生效的设置。保存后插件的下一次输入 / 回合立即读取新值，无需重启会话。
   */
  saveWorkflowSettings(taskId: TaskId, patch: Partial<WorkflowTriggerSettings>): Promise<WorkflowTriggerSettings>;
  /**
   * 从暂停 / 失败的工作流 run 继续执行（经插件 `/workflows resume <id>`）：已完成的 subagent 从
   * journal 回放，不会重跑；任务进程不在时会先拉起。runId 只能由字母、数字和 `._-` 组成。
   */
  resumeWorkflow(taskId: TaskId, runId: string): Promise<void>;
  /**
   * 从一条用户消息分叉出新任务，同项目、同工作目录（worktree 任务的分叉共用同一个 worktree）。
   * `entryId` 是会话条目 id（会话树面板的节点 `SessionTreeNode.entryId`），null 表示当前分支最后一条用户消息。
   * `mode`：`before-user` = 新任务的会话是这条消息之前的历史；`after-answer` = 到这条消息在当前分支上的回答为止（含回答）；
   * `at-entry` / `before-entry` = 包含 / 不包含目标 AI Output 或用户节点。
   * 新任务由 studio 按 `root → 分叉点` 裁剪出一份线性会话文件（`pruneSessionForFork`）后用 `--resume` 起；原任务不动。
   */
  forkTask(taskId: TaskId, entryId: string | null, mode: ForkMode): Promise<ForkResult>;
  /**
   * 项目会话图（Chat Graph）：这个文件夹下全部未归档会话的用户消息轮次，跨会话分叉按会话头的 `parentSession` 连起来。
   * 只读 omp 的会话目录；单个文件坏掉时跳过并计入 `skippedSessions`，不阻塞整张图。
   */
  getProjectChatGraph(projectCwd: string): Promise<ProjectChatGraphView>;
  /**
   * Chat Graph 合并：把选中的每条线（从根到终点）连成一条新的线性派生会话；共享前缀只保留一份。
   * 只新建会话文件，不改任何源会话。
   */
  mergeChatGraphLines(
    projectCwd: string,
    lines: ChatGraphLineRef[],
    title: string | null,
  ): Promise<ChatGraphCreatedSession>;
  /**
   * Chat Graph 压缩：为每条选中的线新建派生会话，再用临时 omp 进程执行对应压缩命令（soft / remote / snapcompact / handoff）。
   * 每条线返回一条结果；失败项会清掉派生文件，成功的派生会话带 summary 节点。
   */
  compressChatGraphLines(
    projectCwd: string,
    lines: ChatGraphLineRef[],
    mode: ChatGraphCompressionMode,
  ): Promise<ChatGraphCompressResult>;
  /**
   * Chat Graph 精确删除：移除选中线条对应的会话消息记录。
   * 如果某个会话还有未选中的线条（`remaining` 里对应会话有条目），只原子裁剪该会话文件，保留共享前缀和剩余分支；
   * 如果该会话已经没有剩余线条，则经 omp `/delete` 彻底删除会话文件。
   */
  deleteChatGraphLines(
    projectCwd: string,
    lines: ChatGraphLineRef[],
    remaining: ChatGraphLineRef[],
  ): Promise<ChatGraphDeleteResult>;
  /**
   * 从一条纯历史会话（还没挂在任务上）分叉：先把会话恢复成一个任务，再用 `forkTask` 分叉；新会话头自动写入 `parentSession`。
   * `entryId` 是图上的用户节点，null 表示当前分支最后一条用户消息；`mode` 同 forkTask。
   */
  forkSession(sessionId: string, entryId: string | null, mode: ForkMode): Promise<ForkResult>;
  /**
   * 就地回到树里的一个用户消息或 AI Output 节点：驱动 omp 自己的 `/tree`（同一个会话文件里移动叶子，不新建文件，原来的分支留在文件里），
   * 节点树由 omp 自己重画；`include` = 历史包含这个节点本身（默认 false，保持旧行为）。
   * 返回被回溯的用户消息文字（AI Output / 包含节点时为空串）。只在任务空闲时可用。
   * `summarize` 为真时让 omp 给被放弃的分支写摘要（调一次模型，写进会话文件一个 branch_summary 条目）。
   */
  branchTask(taskId: TaskId, entryId: string, summarize?: boolean, include?: boolean): Promise<BranchTaskResult>;

  // 子代理面板（S1，spec §4.28）：omp 只在 Agent Hub 里提供插话 / 结束 / 恢复，主进程在后台驱动它再恢复（tasks/tsp-hub-driver.ts）。
  /** 子代理的记录（会话文件）和最终输出（`.md`），只读 omp 存档；读不到时 `unavailable` + 原因，不抛错。 */
  getTspSubagentRecord(taskId: TaskId, name: string): Promise<TspSubagentRecord>;
  /** 聚焦一个子代理（omp 里 Hub 的 Enter；parked / aborted 的先复活）：成功后 omp 留在聚焦模式，输入框的话到子代理。名字必须是文档里确有的子代理。 */
  focusTspSubagent(taskId: TaskId, name: string): Promise<void>;
  /** 给子代理插一句话（Hub → 聚焦 → send → 退出聚焦）；名字必须是文档里确有的子代理，文字限长 subagentLimits.steerChars。 */
  steerTspSubagent(taskId: TaskId, name: string, text: string): Promise<void>;
  /** 结束（kill）一个子代理；已经结束时什么也不做。 */
  killTspSubagent(taskId: TaskId, name: string): Promise<void>;
  /** 恢复被结束或挂起的子代理；omp 不允许时以它给的原因 reject。 */
  reviveTspSubagent(taskId: TaskId, name: string): Promise<void>;

  // 旁路提问（/btw）
  /**
   * 发一条旁路提问（`/btw`）：不进主对话流，主轮在跑时也能问。recordId 给了就是对那个话题追问。返回话题 id；答案经 btw 事件流回来。
   * model 给了就先把会话换成它再问，问完（答完、取消、出错）换回会话原来的模型和档位；不传 = 用会话当前的。
   * omp 同一时刻只许一条在跑（再问会被拒绝）；问题限长（btwLimits.questionChars）；任务没有进程时先拉起。
   */
  askBtw(taskId: TaskId, question: string, recordId?: string, model?: BtwAskModel | null): Promise<string>;
  /** 取消在跑的旁路提问；recordId 省略时取消正在跑的那条。返回是否真的取消了。没有进程时返回 false。 */
  cancelBtw(taskId: TaskId, recordId?: string): Promise<boolean>;
  /** 旁路提问记录（新到旧，含追问；历史随会话落盘）。没有进程时返回主进程已知的部分，不拉起 omp。 */
  getBtw(taskId: TaskId): Promise<BtwHistoryRecord[]>;

  // 账号和模型（走服务进程）
  /** 服务进程的 get_available_models。`refresh` 为 false 时缓存优先（启动缓存里的目录对得上 omp 的输入就不起服务进程）；打开模型选择器、设置页传 true，一定现读。 */
  listModels(refresh: boolean): Promise<ModelOption[]>;
  /** 非对话模型（见 RunnerModel）；跑一次 `omp models --kind all --json`，几秒内返回。 */
  listRunnerModels(): Promise<RunnerModel[]>;
  listLoginProviders(): Promise<LoginProvider[]>;
  /** 登录结束（成功、失败或取消）时 resolve；过程中的 URL、进度、输入请求走 onLogin。 */
  startLogin(providerId: string): Promise<LoginOutcome>;
  /** value 为 null 表示取消这个输入。 */
  answerLoginInput(inputId: string, value: string | null): Promise<void>;
  cancelLogin(): Promise<void>;
  /**
   * 应用内登录那些只能在终端里走完的 provider（`loginKind` = terminal）：主进程起一个临时的交互式 omp 跑 `/login <providerId>`，
   * 界面经 TERMINAL_LOGIN_ID 的 TSP 通道画 omp 的登录窗。登录结束（成功、失败、取消）时 resolve，进程已关；取消的 `message` 是 "cancelled"。
   * providerId 必须是 omp 登录 provider 列表里的 id，否则 reject；已有一个在进行时先结束它。
   */
  startTerminalLogin(providerId: string): Promise<LoginOutcome>;
  /** 结束正在进行的终端登录（关临时 omp）；没有时什么都不做。 */
  cancelTerminalLogin(): Promise<void>;
  /**
   * MCP 服务器的 OAuth 登录：主进程在一个专用的短命 rpc-ui 里跑 `/mcp reauth <name>`（项目范围在项目目录里，用户范围 = null 在中性目录里），
   * omp 自己开浏览器、等回调；授权地址经 `mcpReauthUrl` 事件推来。登录结束（成功、失败、取消、超时）时 resolve，进程已关。
   * name 必须是 omp 能管理的服务器名（isManageableMcpName），否则 reject；已有一个在进行时先取消它。
   */
  startMcpReauth(name: string, projectId: ProjectId | null): Promise<McpReauthOutcome>;
  /** 取消正在进行的 MCP 登录（关进程，startMcpReauth 以 cancelled 结束）；没有时什么都不做。 */
  cancelMcpReauth(): Promise<void>;
  listAccounts(providerId: string): Promise<LogoutAccount[]>;
  /**
   * 删掉这个账号的凭据。返回 omp 的 `signOutError`（omp 19.4.1 起：provider 没确认吊销这次登录，本机凭据照样删了，
   * 但 token 在 provider 那边可能还有效）；没有时 null。
   */
  logout(providerId: string, credentialId: number): Promise<string | null>;
  /**
   * 设置某个 provider 的 API key：主进程经 `omp auth import` 存进 omp 自己的凭据库（和终端版共用），替换这个 provider 已有的 key，
   * OAuth 凭据不动。之后它是一条 `type: "api_key"` 的账号（listAccounts），清除走 logout。
   * key 只能从渲染进程发往主进程，主进程永远不回传。providerId 必须是能填 key 的 provider（shared/provider-keys.ts 的 acceptsApiKey）。
   */
  saveApiKey(providerId: string, key: string): Promise<void>;
  /**
   * 能填 key 的内置 provider 各自的 key 实际取自哪个环境变量、设在哪（系统 / agent 目录的 `.env` / 都没有），一次读全。
   * 只回变量名和位置，不回值。设置页卡片的元信息和"设置 API key"对话框的说明用它。
   */
  apiKeyEnvSources(): Promise<Record<string, ProviderKeyEnv>>;
  /**
   * Tavily 备用 key：`keys` 是界面里粘贴的文字，按空白和换行拆成一个个 key，整体换掉已存的；空串清空。
   * 存在 studio 内置扩展的目录里（`tavily-keys.json`）：扩展在 omp 的 Tavily 请求遇到 key 用完时当场换下一个重发（正在跑的任务也一样），
   * 并把 agent 目录 `.env` 里的 `TAVILY_API_KEY` 换成它、旧 key 挪到备用列表末尾。key 只进不出：返回存了几个。
   */
  setTavilyBackupKeys(keys: string): Promise<number>;
  /** 存了几个 Tavily 备用 key。 */
  tavilyBackupKeyCount(): Promise<number>;
  /** omp 现在用的 Tavily key 和每个备用 key 的用量（联网查 Tavily，几秒）。 */
  tavilyKeyUsage(): Promise<TavilyKeyUsage[]>;

  // 自定义模型：直接读写 omp 的 models.yml（src/main/omp-config/models-file.ts；规则见 docs/architecture/omp-boundaries.md「自己写 omp 配置的例外」）
  /** 读 models.yml 里的 providers。key 只有状态，没有内容。文件读不懂时 reject。 */
  listCustomProviders(): Promise<CustomModelsFileInfo>;
  /** 新增（add）或修改（edit）一个 provider；校验不过返回 {ok:false, code}。成功后主进程关掉服务进程，下次读模型列表时 omp 重新加载。 */
  saveCustomProvider(mode: "add" | "edit", input: CustomProviderInput): Promise<CustomModelsOutcome>;
  deleteCustomProvider(providerId: string): Promise<CustomModelsOutcome>;
  /**
   * 改只覆盖 omp 内置 provider 的条目（比如 `anthropic` 下只有 `modelOverrides`）：`apiKey` 和 `modelOverrides` 里各模型的
   * 能力参数，条目里别的键不动；条目因此空了就删掉条目。key 只进不出。
   */
  saveProviderOverride(providerId: string, input: ProviderOverrideInput): Promise<CustomModelsOutcome>;
  /** 一键拉取：主进程 GET <baseUrl>/models。key 为 keep 时用文件里这个 provider 已有的 key。 */
  fetchProviderModels(request: FetchModelsRequest): Promise<FetchModelsOutcome>;
  /** 在公开模型目录（models.dev）里按 id 查能力，给表单预填 omp 认不出的模型；目录里没有的 id 不在结果里，下载失败返回空。 */
  lookupModelCapabilities(ids: string[]): Promise<Record<string, ModelCapabilities>>;
  /** 用系统默认程序打开 models.yml（还不存在时打开它所在的目录）。 */
  openModelsFile(): Promise<void>;
  /** 用系统默认程序打开 omp agent 目录的 `.env`（omp 启动时读它，环境变量形式的 key 常写在这里；还不存在时打开目录）。 */
  openEnvFile(): Promise<void>;
  /** 环境变量形式的 key：这个变量名现在设在哪（系统 / agent 目录的 `.env` / 都没有）。只回位置，不回值。 */
  envKeySource(name: string): Promise<EnvSource>;
  /** 跑 `omp models refresh`（强制重新拉各 provider 的模型目录，自动发现的模型也在内），完成后关掉服务进程，下次读模型列表时重新加载。omp 报错时抛出它的原话。 */
  refreshModels(): Promise<void>;

  // omp 管理
  getOmpStatus(): Promise<OmpStatus>;
  /** 只有脚本形式（omp-studio 启动不了）会问：是否安装一份官方 omp。 */
  answerTakeover(accept: boolean): Promise<void>;
  /** 自管 omp 的 bin 不在用户 PATH 上时，放回最前面。 */
  addManagedOmpToPath(): Promise<void>;
  /**
   * 用户自装 / 他人管理的 omp 安装一份由 omp-studio 单独管理的副本：后台下载自管副本、放到用户 PATH 最前，装好后状态换成 studio_managed；
   * 期间状态保持 ready、用原来的 omp。原来安装的文件保留。
   */
  takeOverOmp(): Promise<void>;
  /** 下载、校验或发现失败后重试。 */
  retryOmpSetup(): Promise<void>;
  /** 只对 PATH 上用户自装的 omp 执行 omp update；自管和他人管理的会拒绝。 */
  upgradePathOmp(): Promise<OmpUpgradeResult>;
  /**
   * 立即向构建服务检查一次。自管的 omp：有新版就下载、校验并替换 bin/omp.exe（新任务用新版本），返回 installedVersion；
   * 用户自装、他人管理的 omp：只比较版本，有新版时返回 availableVersion（状态里也带上），不动文件。已是最新时两个都是 null。
   */
  checkOmpUpdate(): Promise<{ installedVersion: string | null; availableVersion: string | null }>;
  /** PATH 上没有 omp（状态 missing）时，用户点"下载并安装"：下载、校验并装好自管副本，进度走 ompStatus（installing）。 */
  installOmp(): Promise<void>;
  /** 取消正在进行的下载；已下载的部分丢弃，状态回到 missing。 */
  cancelOmpInstall(): Promise<void>;
  /** omp 的全部设置（`omp config list`）：schema 按 omp 版本缓存，值每次现读。 */
  getOmpConfig(): Promise<OmpConfigSnapshot>;
  /** `omp config set <key> <value> --json`。valueJson 是 JSON 文本（字符串值也要带引号）；omp 拒绝时 reject，message 是 omp 的原话。 */
  setOmpConfig(key: string, valueJson: string): Promise<OmpConfigWriteResult>;
  /** `omp config reset <key> --json`：删掉全局配置里的这个键，回到别的层或默认值。 */
  resetOmpConfig(key: string): Promise<OmpConfigWriteResult>;
  /** 订阅账号额度总览：`omp usage --json`，只读。refresh=true 先 `omp usage invalidate` 清掉 omp 约 5 分钟的缓存再取。 */
  getUsageQuota(refresh: boolean): Promise<QuotaSnapshot>;
  /**
   * 近一年每日消耗，只读 omp 的 stats.db。refresh=true 先让 omp 自己跑一次 `omp stats --json` 同步新会话（首次可能要几分钟），
   * 再读；false 直接读现有的库。
   */
  getUsageHeatmap(refresh: boolean): Promise<UsageHeatmap>;
  // 插件和市场：`omp plugin …` CLI（src/main/plugins/plugin-cli.ts）。动作是封闭联合，渲染进程不传命令文本。
  /** 已装插件（npm / link / 市场）和已配置的市场。projectId 非空时在该项目目录里读，列表里多出该项目范围的安装。 */
  listPlugins(projectId: ProjectId | null): Promise<PluginsSnapshot>;
  /** 某个市场里可装的插件。 */
  discoverPlugins(marketplace: string): Promise<DiscoverEntry[]>;
  /** npm / link 插件的设置值和设置项（市场插件没有，会 reject）。 */
  getPluginConfig(plugin: string): Promise<PluginConfig>;
  /**
   * 安装 / 卸载 / 升级 / 启停 / 功能 / 设置 / 市场增删 / 诊断；text 是 omp 的结果句，doctor 时 checks 有内容。失败 reject，message 是 omp 的原话。
   * `action.scope === "project"` 时 projectId 必须非空：主进程用项目记录里的目录当 cwd 跑 `omp plugin … --scope project`。
   */
  runPluginAction(
    action: PluginAction,
    projectId: ProjectId | null,
  ): Promise<{ text: string; checks: DoctorCheck[] | null }>;
  // 设置 → 集成 → SSH 主机：`omp ssh … --json`（src/main/integrations/ssh.ts）。projectId 非空时在该项目目录里跑（项目范围的主机在 `.omp/ssh.json`）。
  /** 用户范围的主机；projectId 非空时再加上该项目的主机。 */
  listSshHosts(projectId: ProjectId | null): Promise<SshHost[]>;
  /** 添加一台主机；scope 为 project 时 projectId 必须非空。返回 omp 的结果句；omp 拒绝时 reject，message 是它的原话。 */
  addSshHost(input: SshHostInput, projectId: ProjectId | null): Promise<{ text: string }>;
  removeSshHost(name: string, scope: SshScope, projectId: ProjectId | null): Promise<{ text: string }>;
  /**
   * `omp skill list --json` 的结果（src/main/integrations/skills.ts）：projectId 为 null 是用户级，非空时再加上该项目目录里的；
   * 被 `disabledExtensions` 停用的 skill 补成"已停用"行。
   */
  listSkills(projectId: ProjectId | null): Promise<SkillEntry[]>;
  /** 停用 / 启用：经 `omp config get|set disabledExtensions` 只加减 `skill:<name>`（用户配置，对新任务生效）。 */
  setSkillEnabled(name: string, enabled: boolean): Promise<void>;
  /** 把 skill 文件夹移进回收站：主进程按名字和范围重新取 `baseDir` 并校验（插件带的 skill 会 reject）；scope 为 project 时 projectId 必须非空。 */
  removeSkill(name: string, scope: SkillScope, projectId: ProjectId | null): Promise<void>;
  /** 弹出选文件夹对话框并校验 SKILL.md；取消返回 null，不合法 reject（message 是原因）。路径留在主进程。 */
  pickSkillFolder(): Promise<SkillCandidate | null>;
  /** 把 `pickSkillFolder` 选中的文件夹复制到目标；scope 为 project 时 projectId 必须非空。同名文件夹已存在会 reject。返回 skill 名字。 */
  addSkill(
    token: string,
    target: SkillTarget,
    scope: SkillScope,
    projectId: ProjectId | null,
  ): Promise<{ name: string }>;
  // 设置 → 集成 → MCP 编辑：主进程直接读写 omp 自己的 mcp.json（用户级 agent 目录、项目 `.omp/`）里的 `mcpServers.<name>`（src/main/integrations/mcp-file.ts）。
  // 文件路径由主进程按范围算；scope 为 project 时 projectId 必须非空。token 的值不返回，只给"有没有"。
  /** 编辑表单的初值。 */
  getMcpServerFile(
    name: string,
    scope: McpEditScope,
    projectId: ProjectId | null,
  ): Promise<McpEditOutcome<McpServerFile>>;
  /** 只改表单管的字段；解析不了的文件、找不到的服务器不写，返回错误码。 */
  saveMcpServerFile(input: McpEditInput, projectId: ProjectId | null): Promise<McpEditOutcome<null>>;
  setReduceMotion(on: boolean): Promise<void>;
  setEnterWhileRunning(mode: "steer" | "followUp"): Promise<void>;
  setSoundOnDone(on: boolean): Promise<void>;
  setCopyOnSelect(on: boolean): Promise<void>;
  setToolHeadsOnly(on: boolean): Promise<void>;
  setGroupToolCalls(on: boolean): Promise<void>;
  /** 内嵌 Dynamic Workflow：打开时自动安装/启用插件，关闭时立即隐藏入口并停用插件。 */
  setDynamicWorkflowEnabled(on: boolean): Promise<void>;
  setPetEnabled(on: boolean): Promise<void>;
  setPetTalk(on: boolean): Promise<void>;
  /** 摸一下 / 打开属性卡（宠物没显示时先显示）。 */
  petAction(action: "pet" | "card"): Promise<void>;
  /** 改名（1–24 个字符，首尾空白去掉）；不合法时 reject。 */
  renamePet(name: string): Promise<void>;
  /** 宠物调模型（起名、说话）的花费，今天和累计（docs/architecture/pet.md「花费」）；宠物没启动过（e2e 默认）时 null。 */
  getPetSpend(): Promise<PetSpend | null>;
  /** 记下用户已经确认过"全自动"，之后选它不再弹确认。 */
  setYoloConfirmed(): Promise<void>;
  /** 新任务实际会用的默认模型和思考强度：服务进程 get_state 读出的当前值（缓存优先，同 listModels(false)）；读不到（没登录、没有可用模型）时为 null。 */
  getDefaultModel(): Promise<DefaultModelInfo | null>;
  /** 工具行上次读到的数据（见 StartupSnapshot），只读文件，不问 omp。 */
  getStartupSnapshot(): Promise<StartupSnapshot>;
  /** projectId 为 null 时只看全局配置。 */
  getModelDefaults(projectId: ProjectId | null): Promise<ModelDefaults>;
  /** 项目目录里生效的 modelRoles（角色 → `provider/model[:thinking]` 原文）；projectId 为 null 时只看全局。 */
  getModelRoles(projectId: ProjectId | null): Promise<Record<string, string>>;
  /** 项目目录里生效的审批模式和来源；projectId 为 null 时只看全局配置。 */
  getApprovalMode(projectId: ProjectId | null): Promise<ApprovalModeInfo>;
  /**
   * 给某个角色（default、smol、task…）指定模型和思考强度（null = 不带强度后缀）；model 为 null = 去掉角色；default 即新任务的默认模型。
   * 一律写全局（`omp config set modelRoles`，值是 `provider/model[:thinking]`）。
   */
  setModelRole(role: string, model: ModelKey | null, thinking: string | null): Promise<void>;
  /** omp 记下的这些模型的实测速度（agent.db 的 model_perf，只读，不起 omp）；键 `provider/modelId`，没有实测的不在表里。 */
  getModelPerf(keys: ModelKey[]): Promise<Record<string, ModelPerf>>;
  /** 模型选择对话框右栏的速度、智能分和压缩设置；只读 omp 的 agent.db / models.db / `omp config list`。 */
  getModelInsights(projectId: ProjectId | null, keys: ModelKey[]): Promise<ModelInsights>;
  /** 转发给 omp 的键位：默认键位加 `<agent 目录>/keybindings.yml` 的覆盖（只读），已去掉 studio 占用的键。 */
  getOmpKeybindings(): Promise<OmpKeybinding[]>;
  /** omp-studio 自身的更新状态（设置 → 关于）。 */
  getUpdateState(): Promise<UpdateState>;
  /** 手动检查更新；有可用更新时自动开始下载。 */
  checkForUpdate(): Promise<void>;
  /** 安装已下载的更新：先走退出流程关掉所有 omp 子进程，再安装并重新启动。 */
  installUpdate(): Promise<void>;

  // 评审（阶段 3）和 worktree / git（阶段 4）。路径一律相对仓库根；仓库根 = 任务 cwd 所在的 git 仓库（有 worktree 时是 worktree）。
  /** 任务 cwd 的 git 状态；不是仓库或没有 git 是正常的类型化结果，不 reject。 */
  getGitStatus(taskId: TaskId): Promise<GitStatus>;
  /** 一个文件一侧的 diff（结构化的 hunk 和新旧行号）；二进制和过大文件有对应的 kind。context = file 时整个文件连成一个 hunk（评审的"文件"视图），hunk 级操作只认 hunks。ignoreWhitespace = `git diff -w`，只影响显示，hunk / 行级操作不认。 */
  getGitFileDiff(
    taskId: TaskId,
    path: string,
    area: GitDiffArea,
    context: GitDiffContext,
    ignoreWhitespace: boolean,
  ): Promise<GitFileDiff>;
  /** 所有改动文件每一侧的 `+a −d`（评审文件树）；二进制、过大的文件没有这一项。 */
  getGitChangeStats(taskId: TaskId): Promise<GitChangeStat[]>;
  stageGitFile(taskId: TaskId, path: string): Promise<void>;
  unstageGitFile(taskId: TaskId, path: string): Promise<void>;
  /** 把文件的所有改动退回 HEAD（未跟踪的文件直接删除）。不确认，确认由界面做。 */
  discardGitFile(taskId: TaskId, path: string): Promise<void>;
  /** hunk 用 GitHunkRef 定位；diff 在两次调用之间变过时 reject（请刷新后重试）。 */
  stageGitHunk(taskId: TaskId, path: string, hunk: GitHunkRef): Promise<void>;
  unstageGitHunk(taskId: TaskId, path: string, hunk: GitHunkRef): Promise<void>;
  /** 丢弃一个没暂存的 hunk（area = unstaged 里看到的）。 */
  discardGitHunk(taskId: TaskId, path: string, hunk: GitHunkRef): Promise<void>;
  /** 暂存 / 取消暂存 / 丢弃 hunk 里选中的行（lines 是 hunk.lines 的下标）；hunk 变过时 reject。丢弃只针对没暂存的那一侧。 */
  stageGitLines(taskId: TaskId, path: string, ref: GitLinesRef): Promise<void>;
  unstageGitLines(taskId: TaskId, path: string, ref: GitLinesRef): Promise<void>;
  discardGitLines(taskId: TaskId, path: string, ref: GitLinesRef): Promise<void>;
  /** 校验每条评论的文件路径在任务目录内，格式化成一条消息（formatReviewComments）并作为 prompt 发出。 */
  sendReviewComments(taskId: TaskId, comments: ReviewComment[], whenBusy: PromptInput["whenBusy"]): Promise<void>;
  /** 草稿项目能不能开 worktree 任务（git 可用且目录正好是仓库根）及当前分支；不能为 null，顶栏就不显示草稿的分支胶囊。 */
  getDraftGit(projectId: ProjectId): Promise<DraftGitInfo | null>;
  /** 项目仓库里的 setup 脚本（name 相对仓库根，如 `.omp-studio/setup.ps1`）及内容哈希；没有为 null。新建 worktree 任务时会运行它：只运行用户确认过这份内容（approved）的，界面先用 approveWorktreeSetup 征得同意。 */
  getWorktreeSetupScript(projectId: ProjectId): Promise<WorktreeSetupInfo | null>;
  /** 记下用户同意运行这个项目的这份 setup 脚本；sha256 必须是用户看到的那份，脚本此后变了就 reject（重新确认）。 */
  approveWorktreeSetup(projectId: ProjectId, sha256: string): Promise<void>;
  /** 任务的 worktree 信息；任务没有 worktree 返回 null。 */
  getTaskWorktree(taskId: TaskId): Promise<TaskWorktreeInfo | null>;
  /** 把 worktree 分支合进基分支（在主仓库里）。有冲突时不留下半成品，返回 conflict。不删除 worktree。 */
  mergeTaskWorktree(taskId: TaskId): Promise<GitMergeResult>;
  /** 关掉任务进程、移除 worktree 和分支（含未提交和未合并的改动），并归档任务。 */
  discardTaskWorktree(taskId: TaskId): Promise<void>;
  /** 清理这个项目下没有任务记录引用的 worktree；有未提交改动或未合并提交的保留并报告。 */
  cleanupOrphanWorktrees(projectId: ProjectId): Promise<WorktreeCleanupResult>;
  /** stageAll 为 true 时先暂存全部；否则只提交已暂存的。amend 为 true 时改写上一次提交（不要求有暂存内容）；已推送的提交由界面先确认。 */
  commitGit(taskId: TaskId, message: string, stageAll: boolean, amend: boolean): Promise<GitCommitResult>;
  /** HEAD 的完整提交信息和是否已推送（提交框"修改上一次提交"）；还没有提交为 null。 */
  getLastCommit(taskId: TaskId): Promise<GitLastCommit | null>;
  /**
   * 用 omp 为已暂存的改动生成提交信息（`omp commit --dry-run`，模型是 omp 的 commit 角色）：不提交、不改文件。
   * 每个任务同时只有一次；没有暂存内容时不运行 omp（返回 nothing_staged）。
   */
  generateCommitMessage(taskId: TaskId): Promise<GitCommitMessageResult>;
  /** 取消这个任务正在进行的"生成提交信息"；没有进行中的就什么也不做。 */
  cancelCommitMessage(taskId: TaskId): Promise<void>;
  /**
   * 提示词优化：`omp -p` 一次性改写草稿文字（不进会话、不带工具和上下文文件，可按开关附带精简对话或 git 文件清单；docs/architecture/prompt-enhance.md）。
   * 模型是 omp 的 smol 角色；smol 和 default 都没配时用 fallback（当前任务 / 草稿页的模型）。同一个输入框再发起会取消上一次。
   */
  enhancePrompt(
    target: PromptEnhanceTarget,
    text: string,
    fallback: ModelKey | null,
    options?: PromptEnhanceOptions,
  ): Promise<PromptEnhanceResult>;
  /** 取消这个输入框正在进行的提示词优化；没有就什么也不做。 */
  cancelEnhancePrompt(target: PromptEnhanceTarget): Promise<void>;
  /** 更新提示词优化偏好（默认风格、自定义要求、上下文开关），持久化在 settings.json。 */
  setPromptEnhanceSettings(patch: Partial<PromptEnhanceSettings>): Promise<void>;
  /** 推送当前分支（需要时设置 upstream），从不强推。 */
  pushGit(taskId: TaskId): Promise<GitPushResult>;
  /** 任务目录仓库的本地分支（按最近提交排）和本地没有的远端分支。 */
  listGitBranches(taskId: TaskId): Promise<GitBranches>;
  /** `git switch` 到 target（不带 force）；worktree 任务、omp 正在干活时 reject。 */
  switchGitBranch(taskId: TaskId, target: GitSwitchTarget): Promise<GitSwitchResult>;
  /** `gh pr create`，基分支是任务的 worktreeBase（没有 worktree 时由 gh 决定）。 */
  createPullRequest(taskId: TaskId, input: GitPullRequestInput): Promise<GitPullRequestResult>;
  /** 用系统浏览器打开任务当前分支的 PR 页面（PR 号来自 omp 标题后缀 `TaskState.prNumber`，地址由分支的 remote 推出，只开 https）；没有 PR 或推不出地址时 reject。 */
  openTaskPullRequest(taskId: TaskId): Promise<void>;
}

export interface StudioEventPayloads {
  taskState: TaskState;
  taskRemoved: TaskId;
  /** 点了"等你确认"系统通知：主进程已聚焦窗口，渲染进程切到这个任务（selectTask）。 */
  focusTask: TaskId;
  tspBatch: TspFeedBatch;
  taskNotice: TaskNotice;
  login: LoginEvent;
  ompStatus: OmpStatus;
  /** MCP 登录（startMcpReauth）里 omp 给出的授权地址：它也会自己开浏览器，没开时用户从对话框里点。 */
  mcpReauthUrl: string;
  settings: StudioSettings;
  /** 用户把文件夹拖进了窗口，主进程已把它加入项目。 */
  projectDropped: Project;
  /** 用户把文件拖进了输入框 / 粘贴了文件：preload 取到路径交给主进程，主进程校验是普通文件后登记并推送（渲染进程拿不到路径）。 */
  composerFilesAdded: ComposerFile[];
  /** 新任务实际会用的默认模型变了（在 omp 设置里改了 modelRoles、defaultThinkingLevel 等）；null = 读不到。 */
  defaultModel: DefaultModelInfo | null;
  /** 主进程自己改了 omp 的设置（启动时 goal.continuationModes 的默认值）；设置页静默重读。 */
  ompConfigChanged: { key: string };
  /** 旁路提问的变化：新记录 / 生命周期变化（整条记录）、流式增量、整份对齐。 */
  btw: { taskId: TaskId; event: BtwUiEvent };
  /** 任务目录的项目 rpc-ui 主动推来的命令列表（`available_commands_update`：技能 / 扩展加载完、重新加载插件之后）。只含 omp 的列表，TUI 才有的命令由渲染进程合并。 */
  slashCommands: { taskId: TaskId; commands: AvailableSlashCommand[] };
  /** omp 往它自己的输入框里写了 studio 没发的草稿（Ctrl+R 选中的历史、`/annotate`、`/plan` 预填、排队消息的 Edit，可带图片）：主进程已清空 omp 那边，渲染进程把它接进这个任务的草稿。 */
  composerPrefill: { taskId: TaskId; draft: RestoredDraft };
  /** 终端输出（主进程已按 ~16ms 合并）。key 是这个终端标签的 TerminalSlotKey。 */
  terminalData: { key: TerminalSlotKey; data: string };
  /** 终端里的 shell 自己退出了（主动 closeTerminal 不发这个事件）。 */
  terminalExit: { key: TerminalSlotKey; exitCode: number };
  /** 浏览器面板的页面状态变了（地址、标题、加载中、能否前进后退）。 */
  browserState: BrowserState;
  /** omp 连上了这个任务的浏览器（AI 开始用它）：当前任务是它时，渲染进程打开浏览器面板。 */
  browserConnected: TaskId;
  /** omp 关掉了它自己打开的浏览器页面（`Target.closeTarget`）：渲染进程收起这个任务的浏览器面板。 */
  browserClosed: TaskId;
  /** 应用页面里一次 Ctrl+滚轮页面自己没处理（落在文件预览的网页 iframe 这类拦不到滚轮的地方）：整页缩放仍锁在字号档位上，渲染进程按光标位置（页面 CSS 像素）决定缩放什么。 */
  zoomGesture: { direction: "in" | "out"; x: number; y: number };
  /** 焦点在应用页面的子框架（回答里内嵌的网页）里时按了 Esc：子框架里的按键到不了应用页面，主进程看见后通知；焦点所在的内嵌网页退回不可交互的状态。 */
  frameEscape: null;
  /** omp-studio 自身的更新状态变化。 */
  updateState: UpdateState;
  /** 提示词优化流式预览（主进程已清洗 ANSI、思考块和外层围栏）。 */
  promptEnhanceStream: PromptEnhanceStreamEvent;
  /** Tauri 自绘窗口三键的标题栏淡出状态。 */
  titleBarDimmed: { dimmed: boolean; fade: "scrim" | "palette" | "zoom" };
}

type StudioEventApi = {
  [K in keyof StudioEventPayloads as `on${Capitalize<K>}`]: (
    listener: (payload: StudioEventPayloads[K]) => void,
  ) => Unsubscribe;
};

export type StudioApi = StudioInvokeApi & StudioEventApi;

/** 主进程侧的 handler：参数一律是 unknown，先校验再用。 */
export type InvokeHandlers = {
  [K in keyof StudioInvokeApi]: (...args: unknown[]) => ReturnType<StudioInvokeApi[K]>;
};

/** 一个 *-handlers.ts 负责的那一组 handler；register.ts 把各组拼成完整的 InvokeHandlers。 */
export type HandlerGroup<K extends keyof StudioInvokeApi> = Pick<InvokeHandlers, K>;

export const invokeChannel = <K extends keyof StudioInvokeApi>(name: K) => `studio:${name}` as const;
export const eventChannel = <K extends keyof StudioEventPayloads>(name: K) => `studio:event:${name}` as const;

/**
 * 拖放文件夹：preload 在隔离世界里监听 drop，用 webUtils.getPathForFile 取路径，经这个通道发给主进程（路径不经过渲染进程，
 * 也没有任何渲染进程可调用的"传路径"函数）。主进程校验是目录后加入项目，并推送 projectDropped；不是目录就什么也不发生。
 */
export const dropFolderChannel = "studio:dropFolder";

/**
 * 拖入 / 粘贴到输入框的文件：同 dropFolderChannel，路径只在 preload 里取。载荷 `{ paths, paste }`；主进程把普通文件登记成 ComposerFile 并推送
 * composerFilesAdded，返回其余路径（目录等，只有粘贴时用得上：preload 把它们当文字插进输入框，和终端一样）。
 */
export const composerFilesChannel = "studio:composerFiles";

export const limits = {
  titleMaxChars: 200,
  /** getTspFigureSources 的签名（一段回复被 svg 围栏切开后的文字）最多多少字符。 */
  figureSignatureMaxChars: 500_000,
  promptMaxImages: 8,
  promptMaxFiles: 20,
  apiKeyMaxChars: 4096,
  /** 一次 writeTerminal 的最大字符数（粘贴大段文本时界面分块发）。 */
  terminalInputMaxChars: 65_536,
  terminalSizeRange: [2, 1000],
  terminalHeightRange: [120, 4000],
  /** 对话列宽度占主区的百分比：下限放得很低，宽屏上也能拖到 --content-w-min（840）；像素上下限由 CSS 夹（2026-11-09）。 */
  conversationWidthRange: [10, 100],
  /** 侧栏文件区占列表 + 文件区总高的百分比：两边都至少留几行。 */
  sidebarFilesShareRange: [15, 85],
  urlMaxChars: 8192,
  /** `/goal` 的目标文字最大字符数。 */
  goalObjectiveMaxChars: 4_096,
  /** 自选背景图的大小上限。 */
  backdropMaxBytes: 20 * 1024 * 1024,
  /** 预览网页（registerHtmlPreview）的最大字符数。 */
  htmlPreviewMaxChars: 20 * 1024 * 1024,
  /** 侧栏文件夹顺序 / 置顶（ShellState.folderOrder / pinnedFolders）：最多记多少个、每个 key 多长。 */
  folderOrderMax: 500,
  folderKeyMaxChars: 4096,
  /** 任务标签（ShellState.openTabs）只是防坏数据的上限，界面不限制个数。 */
  openTabsMax: 1000,
  /** 任务颜色（ShellState.taskColors）的条数上限，同样只防坏数据。 */
  taskColorsMax: 1000,
  /** 任务颜色的色板数（--chart-1…--chart-N）。 */
  taskColorCount: 6,
} as const;

/** userData/backdrops 里自选背景图的文件名：内容的 sha256 + 扩展名（复制进来时定的，见 main/settings/backdrop-image.ts）。
 *  主进程校验设置、协议放行 app://studio/@backdrop/ 和渲染进程拼背景图地址都只认这种名字。 */
export const backdropFilePattern = /^[0-9a-f]{64}\.(?:png|jpe?g|webp|gif|avif)$/;

/** 文件预览的协议（主进程 window/preview-protocol.ts）：网页和位图；地址 = `studio-preview://<token>/`。 */
export const previewScheme = "studio-preview";

/**
 * Tauri 的自定义协议地址：Windows 上 WebView2 只认 `http://<scheme>.localhost/...`，
 * 其它平台是 `<scheme>://localhost/...`（Electron 版的 `scheme://<token>/` 在 Tauri 里不通用）。
 */
const tauriCustomScheme = (scheme: string, path: string): string => {
  const windows = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
  return windows ? `http://${scheme}.localhost${path}` : `${scheme}://localhost${path}`;
};

/** 文件预览的位图 / 网页：token 是主进程登记的 id，协议响应见 src-tauri 的协议注册。 */
export const previewUrl = (token: string) => tauriCustomScheme(previewScheme, `/${token}/`);

/** 自选背景图：`<文件名>` 是 sha256 + 扩展名，主进程只放行这种名字。 */
export const backdropUrl = (name: string) => tauriCustomScheme("app", `/@backdrop/${name}`);

/**
 * StudioInvokeApi 的全部函数名（运行时可枚举；preload 靠它生成转发）。
 * `satisfies Record<keyof …>` 保证与接口逐个对齐：漏一个或多一个都编译失败。
 */
export const invokeNames = {
  getAppInfo: true,
  getSettings: true,
  setLocale: true,
  setTheme: true,
  setBackdrop: true,
  setBackdropStrength: true,
  chooseBackdropImage: true,
  setGlass: true,
  setFontSize: true,
  setChatFontSize: true,
  setComposerFontSize: true,
  setProxy: true,
  openExternal: true,
  openLogsFolder: true,
  exportDiagnostics: true,
  getShellState: true,
  setShellState: true,
  setTitleBarDimmed: true,
  setTitleBarTheme: true,
  windowReady: true,
  editField: true,
  listProjects: true,
  addProject: true,
  ensureChatsProject: true,
  removeProject: true,
  listTasks: true,
  createTask: true,
  openTask: true,
  getTspSnapshot: true,
  releaseTspDocument: true,
  getTspBlob: true,
  getTspSeq: true,
  getTspSessionExtras: true,
  getTspFigureSources: true,
  readTspContext: true,
  readTspContextDetail: true,
  sendTspEvent: true,
  sendTspKeys: true,
  resizeTsp: true,
  sendPrompt: true,
  deferPrompt: true,
  editDeferredPrompt: true,
  removeDeferredPrompt: true,
  reorderDeferredPrompts: true,
  sendDeferredPromptNow: true,
  submitQueuedMessages: true,
  submitQueuedMessageNow: true,
  editQueuedMessage: true,
  removeQueuedMessage: true,
  reorderQueuedMessages: true,
  stopTask: true,
  renameTask: true,
  archiveTask: true,
  deleteTask: true,
  listTaskModels: true,
  setTaskModel: true,
  setTaskThinkingLevel: true,
  setTaskFastMode: true,
  setTaskSlowMode: true,
  setTaskAutoCompactThreshold: true,
  listSessions: true,
  resumeSession: true,
  ensureSessionProject: true,
  archiveSession: true,
  deleteSession: true,
  getSessionStorageSnapshot: true,
  openSessionsFolder: true,
  restoreSessionProject: true,
  restoreLeftSession: true,
  deleteManagedSession: true,
  trashOrphanSessionArtifacts: true,
  getSidebarOrganize: true,
  createSemanticFolder: true,
  renameSemanticFolder: true,
  moveSemanticFolder: true,
  deleteSemanticFolder: true,
  assignSessionFolder: true,
  moveSemanticSession: true,
  setSessionTags: true,
  setSidebarItemOrder: true,
  revealProject: true,
  revealTaskSession: true,
  getTaskSessionRef: true,
  getSessionModelUsage: true,
  // 会话信息、请求记录、分享（S3，docs/architecture/session-history.md）
  getTaskSessionInfo: true,
  getTaskPlan: true,
  getTaskSessionTrace: true,
  getShareSettings: true,
  shareTask: true,
  listSlashCommands: true,
  getDrafts: true,
  saveDraft: true,
  getInputHistory: true,
  recordInputHistory: true,
  compactTask: true,
  restartTask: true,
  closeTask: true,
  runTaskCommand: true,
  runBuiltin: true,
  exportTaskHtml: true,
  revealTaskExport: true,
  taskGoal: true,
  openTaskFile: true,
  revealTaskFile: true,
  addWorkspaceDir: true,
  removeWorkspaceDir: true,
  refreshWorkspaceDirs: true,
  openTaskFolder: true,
  readPreviewFile: true,
  readLinkedPreviewFile: true,
  openLinkedHtml: true,
  previewFileVersion: true,
  readLinkedImage: true,
  resolvePathLinks: true,
  openPathWithSystem: true,
  getPathIcon: true,
  showFileContextMenu: true,
  registerHtmlPreview: true,
  releaseHtmlPreview: true,
  listDirectory: true,
  listProjectFiles: true,
  getSessionTree: true,
  setShowPreCompactionHistory: true,
  getPreCompactionHistory: true,
  workflowsAvailable: true,
  getWorkflowWebConsole: true,
  getWorkflowSettings: true,
  saveWorkflowSettings: true,
  resumeWorkflow: true,
  forkTask: true,
  getProjectChatGraph: true,
  mergeChatGraphLines: true,
  compressChatGraphLines: true,
  deleteChatGraphLines: true,
  forkSession: true,
  branchTask: true,
  labelTreeEntry: true,
  openTerminal: true,
  writeTerminal: true,
  resizeTerminal: true,
  unsubscribeTerminal: true,
  closeTerminal: true,
  rekeyTerminal: true,
  listTerminalShells: true,
  setTerminalShell: true,
  chooseTerminalShell: true,
  placeBrowser: true,
  navigateBrowser: true,
  browserAction: true,
  askBtw: true,
  cancelBtw: true,
  getBtw: true,
  getTspSubagentRecord: true,
  focusTspSubagent: true,
  steerTspSubagent: true,
  killTspSubagent: true,
  reviveTspSubagent: true,
  listModels: true,
  listRunnerModels: true,
  listLoginProviders: true,
  startLogin: true,
  answerLoginInput: true,
  cancelLogin: true,
  startTerminalLogin: true,
  cancelTerminalLogin: true,
  startMcpReauth: true,
  cancelMcpReauth: true,
  listAccounts: true,
  logout: true,
  saveApiKey: true,
  apiKeyEnvSources: true,
  setTavilyBackupKeys: true,
  tavilyBackupKeyCount: true,
  tavilyKeyUsage: true,
  listCustomProviders: true,
  saveCustomProvider: true,
  deleteCustomProvider: true,
  saveProviderOverride: true,
  fetchProviderModels: true,
  lookupModelCapabilities: true,
  openModelsFile: true,
  openEnvFile: true,
  envKeySource: true,
  refreshModels: true,
  getOmpStatus: true,
  answerTakeover: true,
  addManagedOmpToPath: true,
  takeOverOmp: true,
  retryOmpSetup: true,
  checkOmpUpdate: true,
  upgradePathOmp: true,
  installOmp: true,
  cancelOmpInstall: true,
  getOmpConfig: true,
  setOmpConfig: true,
  resetOmpConfig: true,
  getUsageQuota: true,
  getUsageHeatmap: true,
  listPlugins: true,
  discoverPlugins: true,
  getPluginConfig: true,
  runPluginAction: true,
  listSshHosts: true,
  addSshHost: true,
  removeSshHost: true,
  listSkills: true,
  setSkillEnabled: true,
  removeSkill: true,
  pickSkillFolder: true,
  addSkill: true,
  getMcpServerFile: true,
  saveMcpServerFile: true,
  setReduceMotion: true,
  setEnterWhileRunning: true,
  setSoundOnDone: true,
  setCopyOnSelect: true,
  setToolHeadsOnly: true,
  setGroupToolCalls: true,
  setDynamicWorkflowEnabled: true,
  setPetEnabled: true,
  setPetTalk: true,
  petAction: true,
  renamePet: true,
  getPetSpend: true,
  setYoloConfirmed: true,
  getDefaultModel: true,
  getStartupSnapshot: true,
  getModelDefaults: true,
  getModelRoles: true,
  setModelRole: true,
  getApprovalMode: true,
  getModelPerf: true,
  getModelInsights: true,
  getOmpKeybindings: true,
  getUpdateState: true,
  checkForUpdate: true,
  installUpdate: true,
  getGitStatus: true,
  getGitFileDiff: true,
  getGitChangeStats: true,
  stageGitFile: true,
  unstageGitFile: true,
  discardGitFile: true,
  stageGitHunk: true,
  unstageGitHunk: true,
  discardGitHunk: true,
  stageGitLines: true,
  unstageGitLines: true,
  discardGitLines: true,
  sendReviewComments: true,
  getDraftGit: true,
  getWorktreeSetupScript: true,
  approveWorktreeSetup: true,
  getTaskWorktree: true,
  mergeTaskWorktree: true,
  discardTaskWorktree: true,
  cleanupOrphanWorktrees: true,
  commitGit: true,
  getLastCommit: true,
  generateCommitMessage: true,
  cancelCommitMessage: true,
  enhancePrompt: true,
  cancelEnhancePrompt: true,
  setPromptEnhanceSettings: true,
  pushGit: true,
  listGitBranches: true,
  switchGitBranch: true,
  createPullRequest: true,
  openTaskPullRequest: true,
} satisfies Record<keyof StudioInvokeApi, true>;

/** StudioEventPayloads 的全部事件名；订阅函数叫 `on` + 首字母大写的名字。 */
export const eventNames = {
  taskState: true,
  taskRemoved: true,
  focusTask: true,
  tspBatch: true,
  taskNotice: true,
  login: true,
  ompStatus: true,
  mcpReauthUrl: true,
  settings: true,
  projectDropped: true,
  composerFilesAdded: true,
  defaultModel: true,
  ompConfigChanged: true,
  btw: true,
  slashCommands: true,
  composerPrefill: true,
  updateState: true,
  terminalData: true,
  terminalExit: true,
  browserState: true,
  browserConnected: true,
  browserClosed: true,
  zoomGesture: true,
  frameEscape: true,
  promptEnhanceStream: true,
  titleBarDimmed: true,
} satisfies Record<keyof StudioEventPayloads, true>;
