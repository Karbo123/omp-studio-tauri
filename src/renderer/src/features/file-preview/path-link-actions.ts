// Conversation path-link actions: files go to the preview panel when Studio
// supports them, folders become a temporary file-tree root, and the system
// choice delegates to the OS. Ctrl+click is handled by the link component.
import type { ResolvedPathLink, TaskId } from "../../../../shared/ipc.ts";
import { setDrawerOpen, setSidebarCollapsed, setSidebarFilesOpen } from "../../app/shell-store.ts";
import { showView } from "../../store/index.ts";
import { reportErrorNow } from "../../ui/errors.ts";
import { focusSidebarFiles } from "./SidebarFiles.tsx";
import { showLinkedFolder } from "./linked-folder.ts";
import { openFilePreview } from "./preview-store.ts";

export function openPathLinkInStudio(taskId: TaskId, target: ResolvedPathLink, forceStudio = false): void {
  if (target.kind === "directory") {
    showLinkedFolder(taskId, target.path);
    setSidebarCollapsed(false);
    setSidebarFilesOpen(true);
    setDrawerOpen(false);
    showView("conversation");
    focusSidebarFiles();
    return;
  }
  if (target.kind !== "file") return;
  if (!target.previewable && !forceStudio) {
    openPathLinkWithSystem(target.path);
    return;
  }
  openFilePreview(
    taskId,
    target.path,
    target.line === undefined
      ? undefined
      : {
          line: target.line,
          ...(target.endLine === undefined ? {} : { endLine: target.endLine }),
          ...(target.column === undefined ? {} : { column: target.column }),
        },
  );
  showView("conversation");
}

export function openPathLinkWithSystem(path: string): void {
  window.studio.openPathWithSystem(path).catch(reportErrorNow);
}
