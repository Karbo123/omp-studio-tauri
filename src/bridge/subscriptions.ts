// 事件订阅表：与 Electron preload 的 ipcRenderer.on 语义一致——
// 同一个函数订阅两次是两份独立注册，各自退订；一个监听抛错不影响其它监听。
export type Listener = (payload: unknown) => void;

export type Subscriptions = {
  subscribe(name: string, listener: Listener): () => void;
  dispatch(name: string, payload: unknown): void;
};

export function createSubscriptions(): Subscriptions {
  // 每一项是独立的 entry，不能直接放函数：Set 会把同一个函数折叠成一次订阅。
  const byEvent = new Map<string, Set<{ listener: Listener }>>();
  return {
    subscribe(name, listener) {
      const entry = { listener };
      let set = byEvent.get(name);
      if (set === undefined) {
        set = new Set();
        byEvent.set(name, set);
      }
      set.add(entry);
      return () => {
        set.delete(entry);
      };
    },
    dispatch(name, payload) {
      for (const entry of byEvent.get(name) ?? []) {
        try {
          entry.listener(payload);
        } catch (error) {
          console.error(`studio event ${name} listener failed`, error);
        }
      }
    },
  };
}
