// 内置 PDF 阅读器：pdf.js 的 PDFViewer 负责页面渲染 / 文本层 / 搜索 / 链接，这里只做 Studio 风格的工具栏、
// 缩略图与目录侧栏、密码输入，以及「磁盘上出现新版本」的提示和重新加载。
// pdf.js 本身和它的样式只在打开 PDF 时按需加载（PreviewPage 用 React.lazy 引入），不占主包。
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type SVGProps,
} from "react";
import {
  getDocument,
  GlobalWorkerOptions,
  PasswordResponses,
  type PDFDocumentLoadingTask,
  type PDFDocumentProxy,
  type PDFPageProxy,
  type RenderTask,
} from "pdfjs-dist";
import workerUrl from "pdfjs-dist/build/pdf.worker.min.mjs?url";
import {
  EventBus,
  FindState,
  PDFFindController,
  PDFLinkService,
  PDFViewer as PdfJsViewer,
} from "pdfjs-dist/web/pdf_viewer.mjs";
import "pdfjs-dist/web/pdf_viewer.css";
import type { PreviewFile, ProjectFilesTarget } from "../../../../shared/ipc.ts";
import { useT } from "../../i18n/use-t.ts";
import {
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  Close,
  External,
  Folder,
  Restart,
  Search,
} from "../../icons.tsx";
import { Button, IconButton } from "../../ui/controls.tsx";
import "./pdf-viewer.css";

GlobalWorkerOptions.workerSrc = workerUrl;

type SidebarMode = "none" | "thumbs" | "outline";
type FitMode = "width" | "page" | null;
type UpdateState = "none" | "updated" | "missing";
type SearchState = "idle" | "pending" | "found" | "not_found";

interface OutlineNode {
  title?: string;
  dest?: string | unknown[] | null;
  url?: string | null;
  items?: OutlineNode[];
}

interface SavedView {
  page: number;
  scaleValue: string;
  fitMode: FitMode;
  scale: number;
  rotation: number;
}

const initialView: SavedView = {
  page: 1,
  scaleValue: "page-width",
  fitMode: "width",
  scale: 1,
  rotation: 0,
};

const ZOOM_MIN = 0.25;
const ZOOM_MAX = 6;
const ZOOM_STEP = 1.15;
const THUMB_WIDTH = 108;

// 停靠右栏 / 展开主区域来回切换时组件会重新挂载：按预览标签的 id 记住页码、缩放、旋转和侧栏，回来接着看。
const MAX_SAVED_VIEWS = 40;
const savedViews = new Map<string, SavedView>();
const savedSidebars = new Map<string, SidebarMode>();

function savedViewFor(key: string): SavedView {
  const saved = savedViews.get(key);
  return saved === undefined ? { ...initialView } : { ...saved };
}

function rememberView(key: string, view: SavedView): void {
  savedViews.delete(key);
  savedViews.set(key, { ...view });
  while (savedViews.size > MAX_SAVED_VIEWS) {
    const oldest = savedViews.keys().next().value;
    if (oldest === undefined) break;
    savedViews.delete(oldest);
  }
}

const assetBase = (() => {
  try {
    return new URL("pdfjs-assets/", document.baseURI).href;
  } catch {
    return "pdfjs-assets/";
  }
})();

const clampZoom = (value: number) => Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, value));

/** EventBus 的载荷没有类型定义：按字段名做运行时检查，不内联断言对象形状。 */
function readField(value: unknown, key: string): unknown {
  if (typeof value !== "object" || value === null || !(key in value)) return undefined;
  return Reflect.get(value, key) as unknown;
}

function iconProps(size: number) {
  return {
    width: size,
    height: size,
    viewBox: "0 0 16 16",
    fill: "none",
    stroke: "currentColor",
    strokeWidth: "var(--icon-stroke)",
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
    "aria-hidden": true,
  };
}

function ToolIcon({ size = 16, children, ...rest }: SVGProps<SVGSVGElement> & { size?: number; children: ReactNode }) {
  return (
    <svg {...iconProps(size)} {...rest}>
      {children}
    </svg>
  );
}

const ZoomInIcon = ({ size = 16 }: { size?: number }) => (
  <ToolIcon size={size}>
    <circle cx="7" cy="7" r="4" />
    <path d="m10 10 3.5 3.5M7 5.2v3.6M5.2 7h3.6" />
  </ToolIcon>
);
const ZoomOutIcon = ({ size = 16 }: { size?: number }) => (
  <ToolIcon size={size}>
    <circle cx="7" cy="7" r="4" />
    <path d="m10 10 3.5 3.5M5.2 7h3.6" />
  </ToolIcon>
);
const FitWidthIcon = ({ size = 16 }: { size?: number }) => (
  <ToolIcon size={size}>
    <path d="M2.5 4h11M2.5 12h11M5 6.5 3 8l2 1.5M11 6.5 13 8l-2 1.5M5.5 8h5" />
  </ToolIcon>
);
const FitPageIcon = ({ size = 16 }: { size?: number }) => (
  <ToolIcon size={size}>
    <rect x="3.5" y="2.5" width="9" height="11" rx="1.2" />
    <path d="M6.5 6.5 5 8l1.5 1.5M9.5 6.5 11 8l-1.5 1.5" />
  </ToolIcon>
);
const RotateIcon = ({ size = 16 }: { size?: number }) => (
  <ToolIcon size={size}>
    <path d="M12.8 6.2A5 5 0 1 0 13 9.8" />
    <path d="M13 2.8v3.5h-3.5" />
  </ToolIcon>
);
const ThumbsIcon = ({ size = 16 }: { size?: number }) => (
  <ToolIcon size={size}>
    <rect x="2.5" y="2.5" width="4.5" height="4.5" rx="0.8" />
    <rect x="9" y="2.5" width="4.5" height="4.5" rx="0.8" />
    <rect x="2.5" y="9" width="4.5" height="4.5" rx="0.8" />
    <rect x="9" y="9" width="4.5" height="4.5" rx="0.8" />
  </ToolIcon>
);
const OutlineIcon = ({ size = 16 }: { size?: number }) => (
  <ToolIcon size={size}>
    <path d="M3 4h1M6.5 4H13M3 8h1M6.5 8H13M3 12h1M6.5 12H13" />
  </ToolIcon>
);
const ExpandIcon = ({ size = 16 }: { size?: number }) => (
  <ToolIcon size={size}>
    <path d="M9.5 2.5h4v4M13.5 2.5 8.5 7.5M6.5 13.5h-4v-4M2.5 13.5 7.5 8.5" />
  </ToolIcon>
);
const CollapseIcon = ({ size = 16 }: { size?: number }) => (
  <ToolIcon size={size}>
    <path d="M13.5 6.5h-4v-4M9.5 6.5 14 2M2.5 9.5h4v4M6.5 9.5 2 14" />
  </ToolIcon>
);

async function outlinePage(doc: PDFDocumentProxy, dest: string | unknown[] | null | undefined): Promise<number | null> {
  try {
    let explicit: unknown[] | null = null;
    if (typeof dest === "string") explicit = await doc.getDestination(dest);
    else if (Array.isArray(dest)) explicit = dest;
    if (!explicit || explicit.length === 0) return null;
    const first = explicit[0];
    if (typeof first === "number") return first + 1;
    if (first && typeof first === "object") {
      const index = await doc.getPageIndex(first as { num: number; gen: number });
      return index + 1;
    }
    return null;
  } catch {
    return null;
  }
}

function openUrl(url: string | null | undefined): void {
  if (!url) return;
  if (!/^(https?:|mailto:)/i.test(url)) return;
  void window.studio.openExternal(url).catch(() => undefined);
}

export interface PdfViewerProps {
  file: PreviewFile;
  target: ProjectFilesTarget;
  fromLink: boolean;
  reloading: boolean;
  onReload: () => void;
  /** 同一个预览标签在停靠面板和主区域之间切换时用来恢复页码 / 缩放。 */
  viewKey: string;
  /** 当前在主区域标签页里展开显示。 */
  expanded: boolean;
  onToggleExpanded: () => void;
  /** 用系统默认应用打开 / 在资源管理器中显示（没有对应能力时为 null）。 */
  onOpen: (() => void) | null;
  onReveal: (() => void) | null;
}

export function PdfViewer({
  file,
  target,
  fromLink,
  reloading,
  onReload,
  viewKey,
  expanded,
  onToggleExpanded,
  onOpen,
  onReveal,
}: PdfViewerProps) {
  const t = useT();
  const scrollerRef = useRef<HTMLDivElement>(null);
  const viewerDivRef = useRef<HTMLDivElement>(null);
  const viewerApiRef = useRef<PdfJsViewer | null>(null);
  const docRef = useRef<PDFDocumentProxy | null>(null);
  const busRef = useRef<EventBus | null>(null);
  const viewKeyRef = useRef(viewKey);
  viewKeyRef.current = viewKey;
  const savedRef = useRef<SavedView>(savedViewFor(viewKey));
  const searchInputRef = useRef<HTMLInputElement>(null);

  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [numPages, setNumPages] = useState(0);
  const [page, setPage] = useState(1);
  const [pageInput, setPageInput] = useState("1");
  const [scale, setScale] = useState(1);
  const [fitMode, setFitMode] = useState<FitMode>("width");
  const [rotation, setRotation] = useState(0);
  const [outline, setOutline] = useState<OutlineNode[]>([]);
  const [sidebar, setSidebar] = useState<SidebarMode>(() => savedSidebars.get(viewKey) ?? "none");
  const [updateState, setUpdateState] = useState<UpdateState>("none");
  const [searchOpen, setSearchOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [matches, setMatches] = useState({ current: 0, total: 0 });
  const [searchState, setSearchState] = useState<SearchState>("idle");
  const [passwordPrompt, setPasswordPrompt] = useState<{ update: (password: string) => void } | null>(null);
  const [passwordWrong, setPasswordWrong] = useState(false);
  const [passwordValue, setPasswordValue] = useState("");

  const closeSearch = useCallback(() => {
    busRef.current?.dispatch("findbarclose", { source: null });
    setSearchOpen(false);
    setQuery("");
    setMatches({ current: 0, total: 0 });
    setSearchState("idle");
  }, []);

  const toggleSidebar = (mode: Exclude<SidebarMode, "none">) => {
    const next = sidebar === mode ? "none" : mode;
    setSidebar(next);
    const key = viewKeyRef.current;
    if (next === "none") savedSidebars.delete(key);
    else {
      savedSidebars.delete(key);
      savedSidebars.set(key, next);
    }
  };

  // 展开到主区域时把焦点放进阅读器，Ctrl+F / 方向键 / Esc 立刻可用（从侧栏文件树打开的停靠面板不抢焦点）。
  useEffect(() => {
    if (expanded) scrollerRef.current?.focus({ preventScroll: true });
  }, [expanded]);

  // 加载文档：每次 pdfUrl 变化（首次打开、重新加载拿到新 token）都新建一个 PDFViewer，保留页码 / 缩放 / 旋转 / 目录栏。
  useEffect(() => {
    const container = scrollerRef.current;
    const viewerEl = viewerDivRef.current;
    const url = file.pdfUrl;
    if (!container || !viewerEl || !url) {
      setLoading(false);
      setLoadError(t("preview.pdfLoadFailed", { message: "missing preview url" }));
      return;
    }
    let disposed = false;
    let loadingTask: PDFDocumentLoadingTask | null = null;
    let viewer: PdfJsViewer | null = null;

    setLoading(true);
    setLoadError(null);
    setLoaded(false);
    setUpdateState("none");
    setOutline([]);
    setPasswordPrompt(null);
    setPasswordWrong(false);
    setPasswordValue("");
    setSearchOpen(false);
    setQuery("");
    setMatches({ current: 0, total: 0 });
    setSearchState("idle");
    viewerEl.replaceChildren();

    const remember = () => rememberView(viewKeyRef.current, savedRef.current);
    const eventBus = new EventBus();
    busRef.current = eventBus;
    const linkService = new PDFLinkService({ eventBus });
    const findController = new PDFFindController({ eventBus, linkService, updateMatchesCountOnProgress: true });
    // pdf.js 的 PDFViewerOptions 类型没有写 abortSignal，但运行时支持：abort 时断开它的 ResizeObserver 和滚动监听。
    const lifecycle = new AbortController();
    const viewerOptions = {
      container,
      viewer: viewerEl,
      eventBus,
      linkService,
      findController,
      removePageBorders: true,
      maxCanvasPixels: 4096 * 8192,
      abortSignal: lifecycle.signal,
    };
    const pdfViewer = new PdfJsViewer(viewerOptions);
    linkService.setViewer(pdfViewer);
    viewer = pdfViewer;
    viewerApiRef.current = pdfViewer;

    eventBus.on("pagesinit", () => {
      if (disposed) return;
      const saved = savedRef.current;
      if (saved.scaleValue === "page-width" || saved.scaleValue === "page-fit" || saved.scaleValue === "auto") {
        pdfViewer.currentScaleValue = saved.scaleValue;
      } else {
        pdfViewer.currentScale = clampZoom(saved.scale);
      }
      if (saved.rotation !== 0) pdfViewer.pagesRotation = saved.rotation;
      const count = pdfViewer.pagesCount || 1;
      const restored = Math.min(Math.max(1, saved.page), count);
      if (restored > 1) pdfViewer.currentPageNumber = restored;
      setLoaded(true);
      setLoading(false);
    });
    eventBus.on("pagechanging", (event: object) => {
      if (disposed) return;
      const next = Math.trunc(Number(readField(event, "pageNumber")) || 1);
      savedRef.current.page = next;
      remember();
      setPage(next);
      setPageInput(String(next));
    });
    eventBus.on("scalechanging", (event: object) => {
      if (disposed) return;
      const next = Number(readField(event, "scale")) || 1;
      const rawPreset = readField(event, "presetValue");
      const preset = typeof rawPreset === "string" ? rawPreset : null;
      const nextFit: FitMode = preset === "page-width" ? "width" : preset === "page-fit" ? "page" : null;
      savedRef.current.scale = next;
      savedRef.current.fitMode = nextFit;
      savedRef.current.scaleValue = preset ?? String(next);
      remember();
      setScale(next);
      setFitMode(nextFit);
    });
    eventBus.on("rotationchanging", (event: object) => {
      if (disposed) return;
      const next = Number(readField(event, "pagesRotation")) || 0;
      savedRef.current.rotation = next;
      remember();
      setRotation(next);
    });
    eventBus.on("updatefindmatchescount", (event: object) => {
      if (disposed) return;
      const count = readField(event, "matchesCount");
      setMatches({
        current: Number(readField(count, "current")) || 0,
        total: Number(readField(count, "total")) || 0,
      });
    });
    eventBus.on("updatefindcontrolstate", (event: object) => {
      if (disposed) return;
      const state = Number(readField(event, "state"));
      if (state === FindState.PENDING) setSearchState("pending");
      else if (state === FindState.NOT_FOUND) {
        setSearchState("not_found");
        setMatches({ current: 0, total: 0 });
      } else if (state === FindState.FOUND || state === FindState.WRAPPED) {
        setSearchState("found");
      }
    });

    const task = getDocument({
      url,
      cMapUrl: `${assetBase}cmaps/`,
      cMapPacked: true,
      standardFontDataUrl: `${assetBase}standard_fonts/`,
      disableRange: true,
      disableStream: true,
      disableAutoFetch: true,
      isEvalSupported: false,
    });
    loadingTask = task;
    task.onPassword = (updatePassword: (password: string) => void, reason: number) => {
      if (disposed) return;
      setPasswordPrompt({ update: (password: string) => updatePassword(password) });
      setPasswordWrong(reason === PasswordResponses.INCORRECT_PASSWORD);
      setPasswordValue("");
    };
    task.promise.then(
      (doc) => {
        if (disposed) {
          void doc.destroy().catch(() => undefined);
          return;
        }
        docRef.current = doc;
        setNumPages(doc.numPages);
        savedRef.current.page = Math.min(Math.max(1, savedRef.current.page), doc.numPages);
        linkService.setDocument(doc, null);
        pdfViewer.setDocument(doc);
        void doc
          .getOutline()
          .then((nodes) => {
            if (!disposed) setOutline((nodes ?? []) as unknown as OutlineNode[]);
          })
          .catch(() => undefined);
      },
      (error: unknown) => {
        if (disposed) return;
        setLoading(false);
        setLoadError(error instanceof Error ? error.message : String(error));
      },
    );

    return () => {
      disposed = true;
      rememberView(viewKeyRef.current, savedRef.current);
      lifecycle.abort();
      if (viewer) {
        try {
          viewer.cleanup();
        } catch {
          // ignore cleanup races on a destroyed document
        }
      }
      viewerApiRef.current = null;
      docRef.current = null;
      busRef.current = null;
      if (loadingTask) void loadingTask.destroy().catch(() => undefined);
    };
    // t is stable for the current locale; reopening triggers a fresh effect through pdfUrl.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [file.pdfUrl]);

  // 面板宽度变化时，适应宽度 / 适应整页模式跟着重算。
  useEffect(() => {
    const container = scrollerRef.current;
    if (!container || !loaded) return;
    let frame = 0;
    const observer = new ResizeObserver(() => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        const viewer = viewerApiRef.current;
        if (!viewer) return;
        const value = viewer.currentScaleValue;
        if (value === "page-width" || value === "page-fit" || value === "auto") viewer.currentScaleValue = value;
      });
    });
    observer.observe(container);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
    };
  }, [loaded]);

  // 定时（以及窗口重新获得焦点时）检查磁盘上有没有新版 PDF；不自动刷新，交给用户点“重新加载”。
  useEffect(() => {
    if (!loaded) return;
    let cancelled = false;
    let checking = false;
    setUpdateState("none");
    const check = () => {
      if (cancelled || checking || document.hidden) return;
      checking = true;
      const linked = fromLink && target.kind === "task";
      void window.studio
        .previewFileVersion(target, file.path, linked)
        .then(
          (version) => {
            if (cancelled) return;
            if (!version.exists) {
              setUpdateState("missing");
              return;
            }
            const changed =
              version.size !== file.size || version.modifiedAt !== (file.modifiedAt ?? null);
            setUpdateState(changed ? "updated" : "none");
          },
          () => undefined,
        )
        .finally(() => {
          checking = false;
        });
    };
    check();
    const timer = window.setInterval(check, 1200);
    window.addEventListener("focus", check);
    document.addEventListener("visibilitychange", check);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      window.removeEventListener("focus", check);
      document.removeEventListener("visibilitychange", check);
    };
  }, [loaded, target, file.path, file.size, file.modifiedAt, fromLink]);

  // Ctrl + 滚轮缩放（和预览里的图片 / 文字一致）。
  useEffect(() => {
    const container = scrollerRef.current;
    if (!container) return;
    const onWheel = (event: WheelEvent) => {
      if (!event.ctrlKey) return;
      const viewer = viewerApiRef.current;
      if (!viewer) return;
      event.preventDefault();
      viewer.currentScale = clampZoom(viewer.currentScale * (event.deltaY < 0 ? 1.1 : 1 / 1.1));
    };
    container.addEventListener("wheel", onWheel, { passive: false });
    return () => container.removeEventListener("wheel", onWheel);
  }, []);

  // PDF 里的外链不让 WebView 导航，交给系统浏览器打开；内部链接仍由 pdf.js 的 linkService 处理。
  useEffect(() => {
    const container = scrollerRef.current;
    if (!container) return;
    const onClick = (event: MouseEvent) => {
      const targetEl = event.target;
      if (!(targetEl instanceof Element)) return;
      const anchor = targetEl.closest("a[href]");
      if (!(anchor instanceof HTMLAnchorElement)) return;
      if (anchor.closest("[data-internal-link]")) return;
      const href = anchor.getAttribute("href") ?? "";
      if (!/^(https?:|mailto:)/i.test(href)) return;
      event.preventDefault();
      event.stopPropagation();
      openUrl(href);
    };
    container.addEventListener("click", onClick, true);
    return () => container.removeEventListener("click", onClick, true);
  }, []);

  useEffect(() => {
    if (!searchOpen) return;
    searchInputRef.current?.focus();
    searchInputRef.current?.select();
  }, [searchOpen]);

  const goToPage = (value: number) => {
    const viewer = viewerApiRef.current;
    if (!viewer || numPages === 0) return;
    const next = Math.min(numPages, Math.max(1, Math.trunc(value)));
    viewer.currentPageNumber = next;
    setPageInput(String(next));
  };

  const commitPageInput = () => {
    const parsed = Number.parseInt(pageInput, 10);
    if (Number.isFinite(parsed)) goToPage(parsed);
    else setPageInput(String(page));
  };

  const zoomBy = (factor: number) => {
    const viewer = viewerApiRef.current;
    if (!viewer) return;
    viewer.currentScale = clampZoom(viewer.currentScale * factor);
  };

  const applyFit = (value: "page-width" | "page-fit") => {
    const viewer = viewerApiRef.current;
    if (!viewer) return;
    viewer.currentScaleValue = value;
  };

  const rotate = () => {
    const viewer = viewerApiRef.current;
    if (!viewer) return;
    viewer.pagesRotation = (viewer.pagesRotation + 90) % 360;
  };

  const setActualSize = () => {
    const viewer = viewerApiRef.current;
    if (!viewer) return;
    viewer.currentScale = 1;
  };

  const setPageFromOutline = async (node: OutlineNode) => {
    if (node.url) {
      openUrl(node.url);
      return;
    }
    const doc = docRef.current;
    if (!doc) return;
    const next = await outlinePage(doc, node.dest);
    if (next !== null) goToPage(next);
  };

  const dispatchFind = (type: "" | "again" | "highlightallchange", findPrevious = false, text = query) => {
    const bus = busRef.current;
    if (!bus || text.trim() === "") return;
    bus.dispatch("find", {
      source: null,
      type,
      query: text,
      caseSensitive: false,
      entireWord: false,
      highlightAll: true,
      findPrevious,
      matchDiacritics: false,
    });
  };

  const updateQuery = (next: string) => {
    setQuery(next);
    const bus = busRef.current;
    if (next.trim() === "") {
      bus?.dispatch("findbarclose", { source: null });
      setMatches({ current: 0, total: 0 });
      setSearchState("idle");
      return;
    }
    setSearchState("pending");
    dispatchFind("", false, next);
  };

  const stepMatch = (findPrevious: boolean) => {
    if (!loaded || query.trim() === "") return;
    dispatchFind("again", findPrevious);
  };

  const onSearchKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    event.stopPropagation();
    if (event.key === "Enter") {
      event.preventDefault();
      stepMatch(event.shiftKey);
    } else if (event.key === "Escape") {
      event.preventDefault();
      closeSearch();
    }
  };

  const onViewerKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const targetEl = event.target;
    const typing =
      targetEl instanceof HTMLElement &&
      (targetEl.closest("input, textarea, select, [contenteditable='true']") !== null || targetEl.tagName === "INPUT");
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") {
      event.preventDefault();
      event.stopPropagation();
      if (loaded) setSearchOpen(true);
      return;
    }
    if (event.key === "Escape") {
      if (searchOpen) {
        event.preventDefault();
        event.stopPropagation();
        closeSearch();
      }
      return;
    }
    if (typing || !loaded) return;
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      goToPage(page - 1);
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      goToPage(page + 1);
    } else if (event.key === "+" || event.key === "=") {
      event.preventDefault();
      zoomBy(ZOOM_STEP);
    } else if (event.key === "-") {
      event.preventDefault();
      zoomBy(1 / ZOOM_STEP);
    }
  };

  const onScrollerPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    const targetEl = event.target;
    if (targetEl instanceof HTMLElement && targetEl.closest("input, textarea, select, button, a")) return;
    scrollerRef.current?.focus({ preventScroll: true });
  };

  const submitPassword = () => {
    const prompt = passwordPrompt;
    if (!prompt) return;
    const value = passwordValue;
    setPasswordPrompt(null);
    setPasswordWrong(false);
    prompt.update(value);
  };

  const zoomLabel = `${Math.round(scale * 100)}%`;
  const searchLabel =
    query.trim() === ""
      ? ""
      : searchState === "not_found"
        ? t("preview.pdfNoMatches")
        : searchState === "pending" && matches.total === 0
          ? t("preview.pdfSearching")
          : t("preview.pdfMatchCount", { current: matches.current, total: matches.total });

  return (
    <div
      className="studio-pdf"
      data-testid="pdf-viewer"
      tabIndex={-1}
      onKeyDown={onViewerKeyDown}
    >
      <div className="pdf-toolbar" role="toolbar" aria-label={t("preview.pdfToolbar")}>
        <div className="pdf-toolbar-group">
          <IconButton
            label={t("preview.pdfSidebarThumbs")}
            pressed={sidebar === "thumbs"}
            disabled={!loaded}
            onClick={() => toggleSidebar("thumbs")}
            testId="pdf-sidebar-thumbs"
          >
            <ThumbsIcon size={16} />
          </IconButton>
          <IconButton
            label={t("preview.pdfSidebarOutline")}
            pressed={sidebar === "outline"}
            disabled={!loaded}
            onClick={() => toggleSidebar("outline")}
            testId="pdf-sidebar-outline"
          >
            <OutlineIcon size={16} />
          </IconButton>
        </div>
        <span className="pdf-toolbar-sep" aria-hidden="true" />
        <div className="pdf-toolbar-group pdf-page-nav">
          <IconButton label={t("preview.pdfPrevPage")} disabled={!loaded || page <= 1} onClick={() => goToPage(page - 1)}>
            <ChevronLeft size={16} />
          </IconButton>
          <input
            className="pdf-page-input"
            aria-label={t("preview.pdfPage")}
            inputMode="numeric"
            value={pageInput}
            disabled={!loaded}
            onChange={(event) => setPageInput(event.target.value.replace(/[^0-9]/g, ""))}
            onBlur={commitPageInput}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                commitPageInput();
                event.currentTarget.blur();
              } else if (event.key === "Escape") {
                setPageInput(String(page));
                event.currentTarget.blur();
              }
            }}
          />
          <span className="pdf-page-total" data-testid="pdf-page-total">
            / {numPages || "–"}
          </span>
          <IconButton
            label={t("preview.pdfNextPage")}
            disabled={!loaded || page >= numPages}
            onClick={() => goToPage(page + 1)}
          >
            <ChevronRight size={16} />
          </IconButton>
        </div>
        <span className="pdf-toolbar-sep" aria-hidden="true" />
        <div className="pdf-toolbar-group">
          <IconButton label={t("preview.pdfZoomOut")} disabled={!loaded} onClick={() => zoomBy(1 / ZOOM_STEP)}>
            <ZoomOutIcon size={16} />
          </IconButton>
          <button
            type="button"
            className="pdf-zoom-value"
            title={t("preview.pdfZoomReset")}
            disabled={!loaded}
            onClick={setActualSize}
            data-testid="pdf-zoom-value"
          >
            {zoomLabel}
          </button>
          <IconButton label={t("preview.pdfZoomIn")} disabled={!loaded} onClick={() => zoomBy(ZOOM_STEP)}>
            <ZoomInIcon size={16} />
          </IconButton>
          <IconButton
            label={t("preview.pdfFitWidth")}
            pressed={fitMode === "width"}
            disabled={!loaded}
            onClick={() => applyFit("page-width")}
            testId="pdf-fit-width"
          >
            <FitWidthIcon size={16} />
          </IconButton>
          <IconButton
            label={t("preview.pdfFitPage")}
            pressed={fitMode === "page"}
            disabled={!loaded}
            onClick={() => applyFit("page-fit")}
            testId="pdf-fit-page"
          >
            <FitPageIcon size={16} />
          </IconButton>
        </div>
        <span className="pdf-toolbar-sep" aria-hidden="true" />
        <div className="pdf-toolbar-group">
          <IconButton
            label={t("preview.pdfRotate")}
            tip={rotation !== 0 ? t("preview.pdfRotation", { degrees: rotation }) : undefined}
            pressed={rotation !== 0}
            disabled={!loaded}
            onClick={rotate}
            testId="pdf-rotate"
          >
            <RotateIcon size={16} />
          </IconButton>
          <IconButton
            label={t("preview.pdfSearch")}
            pressed={searchOpen}
            disabled={!loaded}
            onClick={() => {
              if (searchOpen) closeSearch();
              else setSearchOpen(true);
            }}
            testId="pdf-search-toggle"
          >
            <Search size={16} />
          </IconButton>
        </div>
        <span className="pdf-toolbar-spacer" />
        {(onOpen !== null || onReveal !== null) && (
          <>
            <span className="pdf-toolbar-sep" aria-hidden="true" />
            <div className="pdf-toolbar-group">
              {onOpen !== null && (
                <IconButton label={t("preview.open")} testId="file-preview-open" onClick={onOpen}>
                  <External size={16} />
                </IconButton>
              )}
              {onReveal !== null && (
                <IconButton label={t("preview.reveal")} testId="file-preview-reveal" onClick={onReveal}>
                  <Folder size={16} />
                </IconButton>
              )}
            </div>
          </>
        )}
        <span className="pdf-toolbar-sep" aria-hidden="true" />
        <div className="pdf-toolbar-group">
          <IconButton
            label={expanded ? t("preview.pdfCollapse") : t("preview.pdfExpand")}
            tip={expanded ? t("preview.pdfCollapse") : `${t("preview.pdfExpand")} · ${t("preview.pdfExpandTip")}`}
            pressed={expanded}
            onClick={onToggleExpanded}
            testId="pdf-expand"
          >
            {expanded ? <CollapseIcon size={16} /> : <ExpandIcon size={16} />}
          </IconButton>
        </div>
      </div>
      {searchOpen && (
        <div className="pdf-searchbar">
          <Search size={14} />
          <input
            ref={searchInputRef}
            className="pdf-search-input"
            value={query}
            placeholder={t("preview.pdfFindPlaceholder")}
            aria-label={t("preview.pdfSearch")}
            disabled={!loaded}
            onChange={(event) => updateQuery(event.target.value)}
            onKeyDown={onSearchKeyDown}
            data-testid="pdf-search-input"
          />
          <span className="pdf-search-count" aria-live="polite" data-testid="pdf-search-count">
            {searchLabel}
          </span>
          <IconButton
            label={t("preview.pdfFindPrev")}
            disabled={!loaded || query.trim() === "" || matches.total === 0}
            onClick={() => stepMatch(true)}
          >
            <ChevronUp size={14} />
          </IconButton>
          <IconButton
            label={t("preview.pdfFindNext")}
            disabled={!loaded || query.trim() === "" || matches.total === 0}
            onClick={() => stepMatch(false)}
          >
            <ChevronDown size={14} />
          </IconButton>
          <IconButton label={t("preview.pdfCloseSearch")} onClick={closeSearch} testId="pdf-search-close">
            <Close size={14} />
          </IconButton>
        </div>
      )}
      {loaded && updateState !== "none" && (
        <div
          className="pdf-update-banner"
          data-missing={updateState === "missing" ? "true" : undefined}
          role="status"
          data-testid="pdf-update-banner"
        >
          <span className="pdf-update-banner-text">
            {updateState === "missing" ? t("preview.pdfMissing") : t("preview.pdfUpdated")}
          </span>
          <Button
            size="sm"
            variant="secondary"
            icon={<Restart size={14} />}
            loading={reloading}
            onClick={onReload}
            testId="pdf-reload"
          >
            {reloading ? t("preview.pdfReloading") : t("preview.pdfReload")}
          </Button>
        </div>
      )}
      <div className="pdf-workspace">
        {sidebar !== "none" && loaded && (
          <PdfSidebar
            mode={sidebar}
            doc={docRef.current}
            numPages={numPages}
            page={page}
            outline={outline}
            onSelectPage={goToPage}
            onSelectOutline={(node) => void setPageFromOutline(node)}
          />
        )}
        <div className="pdf-main">
          <div
            ref={scrollerRef}
            className="pdf-scroll ui-scroll-fade"
            tabIndex={0}
            aria-label={t("preview.pdfViewerLabel")}
            onPointerDown={onScrollerPointerDown}
          >
            <div ref={viewerDivRef} className="pdfViewer" />
          </div>
        </div>
        {loading && !passwordPrompt && (
          <div className="pdf-overlay" role="status" data-testid="pdf-loading">
            <span className="pdf-spinner" aria-hidden="true" />
            <span>{reloading ? t("preview.pdfReloading") : t("preview.pdfLoading")}</span>
          </div>
        )}
        {loadError !== null && !passwordPrompt && (
          <div className="pdf-overlay" role="alert">
            <div className="pdf-card">
              <p className="pdf-card-title">{t("preview.pdfLoadFailed", { message: loadError })}</p>
              <div className="pdf-card-actions">
                <Button
                  size="sm"
                  variant="primary"
                  icon={<Restart size={14} />}
                  loading={reloading}
                  onClick={onReload}
                >
                  {t("preview.pdfReload")}
                </Button>
              </div>
            </div>
          </div>
        )}
        {passwordPrompt && (
          <div className="pdf-overlay" role="dialog" aria-modal="true" aria-label={t("preview.pdfPasswordTitle")}>
            <div className="pdf-card">
              <p className="pdf-card-title">{t("preview.pdfPasswordTitle")}</p>
              {passwordWrong && <p className="pdf-card-error">{t("preview.pdfPasswordWrong")}</p>}
              <input
                className="pdf-card-input"
                type="password"
                autoFocus
                value={passwordValue}
                placeholder={t("preview.pdfPasswordPlaceholder")}
                onChange={(event) => setPasswordValue(event.target.value)}
                onKeyDown={(event) => {
                  event.stopPropagation();
                  if (event.key === "Enter") {
                    event.preventDefault();
                    submitPassword();
                  }
                }}
                data-testid="pdf-password-input"
              />
              <div className="pdf-card-actions">
                <Button
                  size="sm"
                  variant="primary"
                  disabled={passwordValue === ""}
                  onClick={submitPassword}
                  testId="pdf-password-submit"
                >
                  {t("preview.pdfPasswordSubmit")}
                </Button>
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

function PdfSidebar({
  mode,
  doc,
  numPages,
  page,
  outline,
  onSelectPage,
  onSelectOutline,
}: {
  mode: Exclude<SidebarMode, "none">;
  doc: PDFDocumentProxy | null;
  numPages: number;
  page: number;
  outline: OutlineNode[];
  onSelectPage: (page: number) => void;
  onSelectOutline: (node: OutlineNode) => void;
}) {
  const t = useT();
  return (
    <aside className="pdf-sidebar" data-testid="pdf-sidebar">
      {mode === "thumbs" ? (
        <div className="pdf-thumb-list" role="list" aria-label={t("preview.pdfSidebarThumbs")}>
          {doc !== null &&
            Array.from({ length: numPages }, (_, index) => (
              <PdfThumbnail
                key={index + 1}
                doc={doc}
                pageNumber={index + 1}
                active={page === index + 1}
                onSelect={onSelectPage}
              />
            ))}
        </div>
      ) : (
        <div className="pdf-outline-list" role="tree" aria-label={t("preview.pdfSidebarOutline")}>
          {outline.length === 0 ? (
            <p className="pdf-sidebar-empty">{t("preview.pdfOutlineEmpty")}</p>
          ) : (
            <OutlineTree nodes={outline} depth={0} onSelect={onSelectOutline} />
          )}
        </div>
      )}
    </aside>
  );
}

function OutlineTree({
  nodes,
  depth,
  onSelect,
}: {
  nodes: OutlineNode[];
  depth: number;
  onSelect: (node: OutlineNode) => void;
}) {
  const t = useT();
  return (
    <>
      {nodes.map((node, index) => {
        const title = node.title?.trim() || t("preview.pdfOutlineUntitled");
        return (
          <div key={index} className="pdf-outline-group" role="treeitem" aria-expanded={node.items && node.items.length > 0 ? true : undefined}>
            <button
              type="button"
              className="pdf-outline-item"
              style={{ paddingLeft: 8 + depth * 12 }}
              title={title}
              onClick={() => onSelect(node)}
            >
              {title}
            </button>
            {node.items && node.items.length > 0 && (
              <OutlineTree nodes={node.items} depth={depth + 1} onSelect={onSelect} />
            )}
          </div>
        );
      })}
    </>
  );
}

function PdfThumbnail({
  doc,
  pageNumber,
  active,
  onSelect,
}: {
  doc: PDFDocumentProxy;
  pageNumber: number;
  active: boolean;
  onSelect: (page: number) => void;
}) {
  const t = useT();
  const buttonRef = useRef<HTMLButtonElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [visible, setVisible] = useState(false);
  const [ratio, setRatio] = useState(1.294);

  useEffect(() => {
    const node = buttonRef.current;
    if (!node || visible) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setVisible(true);
          observer.disconnect();
        }
      },
      { rootMargin: "320px 0px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [visible]);

  useEffect(() => {
    if (!visible) return;
    let cancelled = false;
    let task: RenderTask | null = null;
    let pageProxy: PDFPageProxy | null = null;
    void doc
      .getPage(pageNumber)
      .then((page) => {
        if (cancelled) return;
        pageProxy = page;
        const base = page.getViewport({ scale: 1 });
        const cssScale = THUMB_WIDTH / base.width;
        const cssViewport = page.getViewport({ scale: cssScale });
        const pixelRatio = Math.min(2, window.devicePixelRatio || 1);
        const viewport = page.getViewport({ scale: cssScale * pixelRatio });
        const canvas = canvasRef.current;
        if (!canvas) return;
        canvas.width = Math.max(1, Math.floor(viewport.width));
        canvas.height = Math.max(1, Math.floor(viewport.height));
        canvas.style.width = `${Math.round(cssViewport.width)}px`;
        canvas.style.height = `${Math.round(cssViewport.height)}px`;
        setRatio(cssViewport.height / Math.max(1, cssViewport.width));
        const context = canvas.getContext("2d");
        if (!context) return;
        task = page.render({ canvasContext: context, viewport });
        task.promise.catch(() => undefined);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      if (task) {
        try {
          task.cancel();
        } catch {
          // already finished
        }
      }
      pageProxy?.cleanup();
    };
  }, [doc, pageNumber, visible]);

  return (
    <button
      ref={buttonRef}
      type="button"
      className="pdf-thumb"
      data-active={active ? "true" : undefined}
      aria-label={t("preview.pdfThumbPage", { page: pageNumber })}
      aria-current={active ? "page" : undefined}
      title={t("preview.pdfThumbPage", { page: pageNumber })}
      onClick={() => onSelect(pageNumber)}
      data-testid={`pdf-thumb-${pageNumber}`}
    >
      <span className="pdf-thumb-canvas-wrap" style={visible ? undefined : { aspectRatio: `1 / ${ratio}` }}>
        {visible && <canvas ref={canvasRef} />}
      </span>
      <span className="pdf-thumb-num">{pageNumber}</span>
    </button>
  );
}
