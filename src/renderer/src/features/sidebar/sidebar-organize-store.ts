// 侧栏整理元数据（语义文件夹 + 标签）：userData/sidebar-organize.json 的渲染进程镜像。
// 变更命令返回完整快照，调用方拿返回值 applySidebarOrganize；listSessions 刷新（剪掉不存在的会话）后再取一次。
import type { SidebarOrganize } from "../../../../shared/ipc.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";
import { reportErrorNow } from "../../ui/errors.ts";

const empty: SidebarOrganize = { folders: [], sessionFolders: {}, tags: [], sessionTags: {}, itemOrder: {} };

interface OrganizeState {
  loaded: boolean;
  data: SidebarOrganize;
  error: string | null;
}

const store = createStore<OrganizeState>({ loaded: false, data: empty, error: null });
/** 只认最后一次请求的结果：先发的请求晚回来时不覆盖新的。 */
let latest = 0;

export function refreshSidebarOrganize(): void {
  const request = ++latest;
  window.studio.getSidebarOrganize().then(
    (data) => {
      if (request !== latest) return;
      store.set({ loaded: true, data, error: null });
    },
    (error: unknown) => {
      if (request !== latest) return;
      store.set({ ...store.get(), loaded: true, error: error instanceof Error ? error.message : String(error) });
      reportErrorNow(error);
    },
  );
}

/** 变更命令返回了新快照：直接更新镜像，并作废还在路上的旧读取。 */
export function applySidebarOrganize(snapshot: SidebarOrganize): void {
  latest += 1;
  store.set({ loaded: true, data: snapshot, error: null });
}

export function useSidebarOrganize(): OrganizeState {
  return useStoreValue(store, (state) => state);
}
