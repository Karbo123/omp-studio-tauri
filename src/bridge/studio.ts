// window.studio 的 Tauri 适配层：把 Electron preload 暴露的同一套函数换成 Tauri 命令 / 事件。
// 渲染进程的代码不改：它只认 StudioApi（src/shared/ipc.ts）。
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  eventNames,
  invokeNames,
  type EditCommand,
  type StudioApi,
  type StudioEventPayloads,
  type TspBlobBytes,
} from "../shared/ipc.ts";

type Listener = (payload: unknown) => void;

const subscriptions = new Map<string, Set<Listener>>();

function dispatchEvent(name: string, payload: unknown): void {
  for (const listener of subscriptions.get(name) ?? []) {
    try {
      listener(payload);
    } catch (error) {
      console.error(`studio event ${name} listener failed`, error);
    }
  }
}

async function call(name: string, args: unknown[]): Promise<unknown> {
  try {
    return await invoke("studio_invoke", { name, args });
  } catch (error) {
    // Rust 侧返回的是字符串；渲染进程里到处按 Error 判断（errorDetail / instanceof Error）。
    throw error instanceof Error ? error : new Error(typeof error === "string" ? error : JSON.stringify(error));
  }
}

const api: Record<string, unknown> = {};

for (const name of Object.keys(invokeNames)) {
  api[name] = (...args: unknown[]) => call(name, args);
}

for (const name of Object.keys(eventNames) as (keyof StudioEventPayloads)[]) {
  const subscribe = (listener: (payload: StudioEventPayloads[typeof name]) => void): (() => void) => {
    let set = subscriptions.get(name);
    if (set === undefined) {
      set = new Set();
      subscriptions.set(name, set);
    }
    set.add(listener as Listener);
    return () => {
      set?.delete(listener as Listener);
    };
  };
  api[`on${name.charAt(0).toUpperCase()}${name.slice(1)}`] = subscribe;
}

// Tauri 的事件监听是异步的：订阅时挂一个，取消时如果还没挂上就等挂上后立刻取消。
const listening = new Map<string, Promise<UnlistenFn>>();

function ensureEventBridge(name: string): void {
  if (listening.has(name)) return;
  const ready = listen(`studio:event:${name}`, (event) => dispatchEvent(name, event.payload));
  listening.set(name, ready);
}

for (const name of Object.keys(eventNames)) ensureEventBridge(name);

/** 输入框右键菜单的编辑命令：Tauri 没有 webContents 的编辑方法，用页面自己的 execCommand。 */
function editField(command: EditCommand): void {
  const field = document.activeElement;
  switch (command) {
    case "undo":
    case "cut":
    case "copy":
    case "selectAll":
      document.execCommand(command);
      return;
    case "paste": {
      if (!(field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement)) return;
      void navigator.clipboard.readText().then((text) => {
        const start = field.selectionStart ?? field.value.length;
        const end = field.selectionEnd ?? start;
        field.setRangeText(text, start, end, "end");
        field.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertFromPaste", data: text }));
      });
      return;
    }
  }
}

api["editField"] = (command: unknown) => {
  editField(command as EditCommand);
  return Promise.resolve();
};

/** getTspBlob：Rust 侧传 blob 的原始字节（base64，`{mime,data}`），契约要的是 `{mime,bytes: Uint8Array}`。 */
api["getTspBlob"] = async (taskId: unknown, blobId: unknown): Promise<TspBlobBytes | null> => {
  const value = await call("getTspBlob", [taskId, blobId]);
  if (typeof value !== "object" || value === null) return null;
  const record = value as { mime?: unknown; data?: unknown };
  if (typeof record.data !== "string") return null;
  return {
    mime: typeof record.mime === "string" ? record.mime : null,
    bytes: decodeBase64(record.data),
  };
};

// 拖入：Tauri 的 drag-drop 事件带路径；页面里的覆盖层和输入框要的是 DOM 拖放事件。
// 这里合成 dragenter / dragover / dragleave / drop，DataTransfer 里放一个空类型的 File（= 文件夹），
// 和 Electron 里 Chromium 给的形状一致。路径本身交给 Rust 校验，渲染进程拿不到。
const dropView = getCurrentWebview();

function cssPoint(position: { x: number; y: number }): { x: number; y: number } {
  const ratio = window.devicePixelRatio || 1;
  return { x: position.x / ratio, y: position.y / ratio };
}

const IMAGE_TYPES: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  bmp: "image/bmp",
  ico: "image/x-icon",
  svg: "image/svg+xml",
};

function baseName(path: string): string {
  return path.split(/[\\/]/).pop() ?? "";
}

function imageType(path: string): string | null {
  const extension = baseName(path).toLowerCase().split(".").pop() ?? "";
  return IMAGE_TYPES[extension] ?? null;
}

/** 和 Chromium 给的形状一致：文件夹是空类型的 File，图片是 image/*，普通文件按扩展名给类型。 */
function transferFor(paths: readonly string[]): DataTransfer {
  const transfer = new DataTransfer();
  const images = paths.filter((path) => imageType(path) !== null);
  if (paths.length > 0 && images.length === paths.length) {
    for (const path of paths) {
      transfer.items.add(new File([], baseName(path), { type: imageType(path) ?? "application/octet-stream" }));
    }
  } else {
    transfer.items.add(new File([], baseName(paths[0] ?? ""), { type: "" }));
  }
  return transfer;
}

function dispatchDrag(
  type: "dragenter" | "dragover" | "dragleave" | "drop",
  target: EventTarget,
  x: number,
  y: number,
  transfer: DataTransfer = transferFor([]),
): void {
  const event = new DragEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX: x,
    clientY: y,
    dataTransfer: transfer,
  });
  target.dispatchEvent(event);
}

interface DroppedImage {
  name: string;
  type: string;
  data: string;
}

function droppedImage(value: unknown): DroppedImage | null {
  if (typeof value !== "object" || value === null) return null;
  const record = value as Record<string, unknown>;
  const name = record["name"];
  const type = record["type"];
  const data = record["data"];
  if (typeof name !== "string" || typeof type !== "string" || typeof data !== "string") return null;
  return { name, type, data };
}

function decodeBase64(data: string): Uint8Array<ArrayBuffer> {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return bytes;
}

/** 主进程读回的图片变成 File：输入框自己的 onDrop 会把它们转成图片附件（和 Electron 里一样）。 */
function droppedFiles(value: unknown): File[] {
  if (!Array.isArray(value)) return [];
  const files: File[] = [];
  for (const item of value) {
    const image = droppedImage(item);
    if (image === null) continue;
    try {
      const blob = new Blob([decodeBase64(image.data)], { type: image.type });
      files.push(new File([blob], image.name, { type: image.type }));
    } catch (error) {
      console.error("dropped image could not be decoded", error);
    }
  }
  return files;
}

let dragPaths: string[] = [];

dropView
  .onDragDropEvent((event) => {
    const payload = event.payload;
    if (payload.type === "enter") {
      dragPaths = payload.paths;
      const point = cssPoint(payload.position);
      dispatchDrag("dragenter", window, point.x, point.y, transferFor(dragPaths));
      return;
    }
    if (payload.type === "over") {
      const point = cssPoint(payload.position);
      dispatchDrag("dragover", window, point.x, point.y, transferFor(dragPaths));
      return;
    }
    if (payload.type === "leave") {
      dragPaths = [];
      dispatchDrag("dragleave", window, 0, 0);
      return;
    }
    const point = cssPoint(payload.position);
    const target = document.elementFromPoint(point.x, point.y) ?? window;
    const paths = payload.paths;
    dragPaths = [];
    const composer = target instanceof Element && target.closest("[data-composer-drop]") !== null;
    // 先合成一次 drop：覆盖层借此复位；输入框收到的标记不含图片内容，不会被当成真的图片去转换。
    dispatchDrag("drop", target, point.x, point.y, composer ? transferFor([]) : transferFor(paths));
    dispatchDrag("dragleave", window, point.x, point.y);
    void invoke<boolean>("studio_drop_paths", { paths }).catch((error: unknown) => {
      console.error("studio_drop_paths failed", error);
    });
    if (!composer) return;
    const images = paths.filter((path) => imageType(path) !== null && !path.endsWith("/"));
    const files = paths.filter((path) => imageType(path) === null);
    // 普通文件登记成文件附件；图片读成 base64 后再合成一次带图片 File 的 drop（输入框据此转成图片附件）。
    if (files.length > 0) {
      void invoke<string[]>("studio_composer_files", { paths: files, paste: false }).catch((error: unknown) => {
        console.error("studio_composer_files failed", error);
      });
    }
    if (images.length === 0) return;
    void call("readDroppedImages", [images])
      .then((value) => {
        const dropped = droppedFiles(value);
        if (dropped.length === 0) return;
        const transfer = new DataTransfer();
        for (const file of dropped) transfer.items.add(file);
        dispatchDrag("drop", target, point.x, point.y, transfer);
      })
      .catch((error: unknown) => console.error("readDroppedImages failed", error));
  })
  .catch((error: unknown) => console.error("onDragDropEvent failed", error));

// 粘贴文件（资源管理器里复制的文件、文件夹）进输入框：路径在 WebView2 里拿不到，由主进程读剪贴板文件列表。
// 普通文件登记成文件附件；其余（文件夹）和终端里一样插入路径，有空白的加引号、多个用空格隔开。
// 图片不管，交给输入框自己的 onPaste 作附件。
window.addEventListener(
  "paste",
  (event) => {
    const target = event.target;
    if (!(target instanceof HTMLElement) || !target.hasAttribute("data-composer-input")) return;
    const files = [...(event.clipboardData?.files ?? [])];
    if (!files.some((file) => !file.type.startsWith("image/"))) return;
    event.preventDefault();
    void call("adoptClipboardFiles", [])
      .then((value) => {
        const rest = Array.isArray(value)
          ? value.filter((item): item is string => typeof item === "string" && item !== "")
          : [];
        if (rest.length === 0) return;
        const quoted = rest.map((path) => (/\s/.test(path) ? `"${path}"` : path));
        document.execCommand("insertText", false, quoted.join(" "));
      })
      .catch((error: unknown) => console.error("adoptClipboardFiles failed", error));
  },
  true,
);

window.studio = api as unknown as StudioApi;
