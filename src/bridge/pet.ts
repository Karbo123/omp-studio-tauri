// 宠物窗口的 window.pet（src/preload/pet.ts 的 Tauri 版）：只暴露 PetApi，页面上没有 window.studio。
// 通道名和 Electron 版一致：调用走 pet_invoke（{ name, args }），主进程推送用 pet:event:<名字>。
// 参数校验在主进程（src-tauri/src/pet.rs 的 pet_invoke 只认 label 为 pet 的窗口）。
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { PetGaze, PetLayout, PetReaction, PetView } from "../shared/pet/model.ts";
import type { PetApi } from "../shared/pet/pet-ipc.ts";

function call<T>(name: string, args: unknown[] = []): Promise<T> {
  return invoke<T>("pet_invoke", { name, args }).catch((error: unknown) => {
    // Rust 侧返回的是字符串；页面上按 Error 判断。
    throw error instanceof Error ? error : new Error(typeof error === "string" ? error : JSON.stringify(error));
  });
}

/** 和 ipcRenderer.send 一样不等回执：失败只记日志（宠物动作不该挡住界面）。 */
function send(name: string, args: unknown[] = []): void {
  void call(name, args).catch((error: unknown) => console.error(`pet:${name} failed`, error));
}

/** Tauri 的事件监听是异步的：订阅时挂一个，取消时如果还没挂上就等挂上后立刻取消。 */
function subscribe<T>(name: string, listener: (payload: T) => void): () => void {
  let unlisten: UnlistenFn | null = null;
  let disposed = false;
  void listen<T>(`pet:event:${name}`, (event) => listener(event.payload)).then((off) => {
    if (disposed) off();
    else unlisten = off;
  });
  return () => {
    disposed = true;
    unlisten?.();
    unlisten = null;
  };
}

const api: PetApi = {
  getView: () => call<PetView>("getView"),
  onView: (listener) => subscribe<PetView>("view", listener),
  onReaction: (listener) => subscribe<PetReaction>("reaction", listener),
  onGaze: (listener) => subscribe<PetGaze>("gaze", listener),
  getLayout: () => call<PetLayout>("getLayout"),
  onLayout: (listener) => subscribe<PetLayout>("layout", listener),
  dragStart: () => send("dragStart"),
  dragEnd: () => send("dragEnd"),
  setInteractive: (on) => send("setInteractive", [on]),
  pet: () => send("pet"),
  openStudio: () => send("openStudio"),
  menu: () => send("menu"),
  setEditing: (on) => send("setEditing", [on]),
  rename: (name) => call<void>("rename", [name]),
  rehatch: () => send("rehatch"),
};

window.pet = api;
