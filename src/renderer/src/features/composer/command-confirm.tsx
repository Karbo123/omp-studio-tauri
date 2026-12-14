// 敏感的自然语言 Studio 命令（全自动审批、开启电脑操作）执行前的确认框：和 GUI 里对应的确认用同一套文案，
// 挂在 App 根部。确认结果只来自用户点按钮 / Esc，模型输出无法触发它。
import type { ReactNode } from "react";
import { createStore, useStoreValue } from "../../store/create-store.ts";
import { ConfirmDialog } from "../../ui/Dialog.tsx";

interface ConfirmRequest {
  key: number;
  title: string;
  body: ReactNode;
  confirmLabel: string;
  danger: boolean;
  testId?: string | undefined;
  resolve: (ok: boolean) => void;
}

const store = createStore<ConfirmRequest | null>(null);
let serial = 0;

export interface StudioCommandConfirmOptions {
  title: string;
  body: ReactNode;
  confirmLabel: string;
  danger?: boolean;
  testId?: string;
}

/** 弹出确认框，等待用户选择；取消 / Esc 返回 false。 */
export function confirmStudioCommand(options: StudioCommandConfirmOptions): Promise<boolean> {
  const previous = store.get();
  if (previous !== null) {
    store.set(null);
    previous.resolve(false);
  }
  serial += 1;
  const { promise, resolve } = Promise.withResolvers<boolean>();
  store.set({
    key: serial,
    title: options.title,
    body: options.body,
    confirmLabel: options.confirmLabel,
    danger: options.danger === true,
    testId: options.testId,
    resolve,
  });
  return promise;
}

export function StudioCommandConfirmHost() {
  const current = useStoreValue(store, (state) => state);
  if (current === null) return null;
  const settle = (ok: boolean) => {
    if (store.get()?.key !== current.key) return;
    store.set(null);
    current.resolve(ok);
  };
  return (
    <ConfirmDialog
      key={current.key}
      danger={current.danger}
      testId={current.testId}
      title={current.title}
      body={current.body}
      confirmLabel={current.confirmLabel}
      onCancel={() => settle(false)}
      onConfirm={() => settle(true)}
    />
  );
}
