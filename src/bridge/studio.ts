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

// 拖入：Tauri 的 drag-drop 事件带路径；页面里的覆盖层和输入框要的是 DOM 拖放事件。
// 这里合成 dragenter / dragover / dragleave / drop，DataTransfer 里放一个空类型的 File（= 文件夹），
// 和 Electron 里 Chromium 给的形状一致。路径本身交给 Rust 校验，渲染进程拿不到。
const dropView = getCurrentWebview();

function cssPoint(position: { x: number; y: number }): { x: number; y: number } {
  const ratio = window.devicePixelRatio || 1;
  return { x: position.x / ratio, y: position.y / ratio };
}

function folderTransfer(): DataTransfer {
  const transfer = new DataTransfer();
  transfer.items.add(new File([], "", { type: "" }));
  return transfer;
}

function dispatchDrag(type: "dragenter" | "dragover" | "dragleave" | "drop", target: EventTarget, x: number, y: number): void {
  const event = new DragEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX: x,
    clientY: y,
    dataTransfer: folderTransfer(),
  });
  target.dispatchEvent(event);
}

dropView
  .onDragDropEvent((event) => {
    const payload = event.payload;
    if (payload.type === "enter" || payload.type === "over") {
      const point = cssPoint(payload.position);
      dispatchDrag(payload.type === "enter" ? "dragenter" : "dragover", window, point.x, point.y);
      return;
    }
    if (payload.type === "leave") {
      dispatchDrag("dragleave", window, 0, 0);
      return;
    }
    // drop
    const point = cssPoint(payload.position);
    const target = document.elementFromPoint(point.x, point.y) ?? window;
    dispatchDrag("drop", target, point.x, point.y);
    dispatchDrag("dragleave", window, point.x, point.y);
    const paths = payload.paths ?? [];
    void invoke<boolean>("studio_drop_paths", { paths }).catch((error: unknown) => {
      console.error("studio_drop_paths failed", error);
    });
    if (target instanceof Element && target.closest("[data-composer-drop]") !== null) {
      void invoke<string[]>("studio_composer_files", { paths, paste: false }).catch((error: unknown) => {
        console.error("studio_composer_files failed", error);
      });
    }
  })
  .catch((error: unknown) => console.error("onDragDropEvent failed", error));

// 粘贴文件（资源管理器里复制的文件）：WebView2 的 clipboardData.files 拿不到路径；
// 先不拦截，等 Rust 侧补上剪贴板文件列表读取后接入（docs/architecture/composer-attachments.md）。

window.studio = api as unknown as StudioApi;
