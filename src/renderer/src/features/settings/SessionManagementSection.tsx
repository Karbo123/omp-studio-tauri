// 设置 → 会话管理：全局盘点 omp 会话目录（设置页 spec §4.19 的新增分节）。
// 页面只读盘点数据，按用途分区列出主会话和附属记录；恢复 / 删除 / 移到回收站都逐个确认。
// 附属目录（子代理记录、local 挂载、blobs、btw 历史、changes 台账）只统计和说明；删除主会话时由 omp 一并清理。
// 没有主会话文件的孤立附属目录可以移到系统回收站（trash::delete，可还原）。
import { useEffect, useMemo, useState, type ReactNode } from "react";
import type { MessageKey } from "../../../../shared/i18n/index.ts";
import type {
  ManagedAuxiliaryCategory,
  ManagedAuxiliaryKind,
  ManagedOrphanArtifact,
  ManagedSession,
  SessionStorageSnapshot,
} from "../../../../shared/ipc.ts";
import { stripIconGlyphs } from "../../../../shared/ui/clean-title.ts";
import { errorDetail } from "../../../../shared/ui/errors.ts";
import { useLocale, useT } from "../../i18n/use-t.ts";
import {
  Diff,
  FileIcon,
  Folder,
  ImageIcon,
  Quote,
  Restart,
  Rewind,
  TextLines,
  Trash,
  Users,
} from "../../icons.tsx";
import { Badge, Button, IconButton, ListRow, Notice, SectionHead } from "../../ui/controls.tsx";
import { ConfirmDialog } from "../../ui/Dialog.tsx";
import { pushToast } from "../dialogs/toast-store.ts";
import { refreshProjects } from "../sidebar/projects-store.ts";
import { refreshHistorySessions } from "../sidebar/use-history-sessions.ts";
import { PageHeadActions } from "./PageHeadActions.tsx";
import "./sessions.css";

const AUXILIARY_KINDS: readonly ManagedAuxiliaryKind[] = [
  "subagent",
  "changes",
  "local",
  "blobs",
  "btw",
  "other",
];

type PendingAction =
  | { kind: "session"; session: ManagedSession }
  | { kind: "orphans"; keys: string[]; dirs: number; files: number; bytes: number };

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit === 0 ? 0 : value >= 100 ? 0 : 1;
  const text = value.toFixed(digits);
  return `${text} ${units[unit]}`;
}

function formatDateTime(ms: number, locale: string): string {
  if (!Number.isFinite(ms) || ms <= 0) return "—";
  return new Date(ms).toLocaleString(locale, {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function cleanTitle(raw: string | null): string | null {
  if (raw === null) return null;
  const cleaned = stripIconGlyphs(raw);
  return cleaned === "" ? null : cleaned;
}

function orphanTitle(artifact: ManagedOrphanArtifact): string {
  const match = /^(\d{4}-\d{2}-\d{2})T(\d{2})-(\d{2})-(\d{2})/.exec(artifact.name);
  return match ? `${match[1]} ${match[2]}:${match[3]}` : artifact.name;
}

function auxiliaryLabelKey(kind: ManagedAuxiliaryKind): MessageKey {
  switch (kind) {
    case "subagent":
      return "settings.sessions.auxiliary.subagent.label";
    case "changes":
      return "settings.sessions.auxiliary.changes.label";
    case "local":
      return "settings.sessions.auxiliary.local.label";
    case "blobs":
      return "settings.sessions.auxiliary.blobs.label";
    case "btw":
      return "settings.sessions.auxiliary.btw.label";
    case "other":
      return "settings.sessions.auxiliary.other.label";
  }
}

function auxiliaryDescKey(kind: ManagedAuxiliaryKind): MessageKey {
  switch (kind) {
    case "subagent":
      return "settings.sessions.auxiliary.subagent.desc";
    case "changes":
      return "settings.sessions.auxiliary.changes.desc";
    case "local":
      return "settings.sessions.auxiliary.local.desc";
    case "blobs":
      return "settings.sessions.auxiliary.blobs.desc";
    case "btw":
      return "settings.sessions.auxiliary.btw.desc";
    case "other":
      return "settings.sessions.auxiliary.other.desc";
  }
}

function auxiliaryIcon(kind: ManagedAuxiliaryKind): ReactNode {
  switch (kind) {
    case "subagent":
      return <Users />;
    case "changes":
      return <Diff />;
    case "local":
      return <FileIcon />;
    case "blobs":
      return <ImageIcon />;
    case "btw":
      return <Quote />;
    case "other":
      return <Folder />;
  }
}

function sessionIcon(session: ManagedSession): ReactNode {
  switch (session.kind) {
    case "left":
      return <Rewind />;
    case "empty":
      return <FileIcon />;
    default:
      return <TextLines />;
  }
}

function auxiliarySummary(
  categories: readonly ManagedAuxiliaryCategory[],
  t: ReturnType<typeof useT>,
): string {
  return categories
    .filter((category) => category.fileCount > 0)
    .map((category) => `${t(auxiliaryLabelKey(category.kind))} ${category.fileCount}`)
    .join(" · ");
}

export function SessionManagementSection() {
  const t = useT();
  const locale = useLocale();
  const [snapshot, setSnapshot] = useState<SessionStorageSnapshot | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [working, setWorking] = useState<string | null>(null);
  const [pending, setPending] = useState<PendingAction | null>(null);

  useEffect(() => {
    let live = true;
    setLoading(true);
    window.studio.getSessionStorageSnapshot().then(
      (next) => {
        if (!live) return;
        setSnapshot(next);
        setError(null);
        setLoading(false);
      },
      (caught: unknown) => {
        if (!live) return;
        setError(errorDetail(caught));
        setLoading(false);
      },
    );
    return () => {
      live = false;
    };
  }, []);

  const refreshSnapshot = async (): Promise<void> => {
    setRefreshing(true);
    try {
      const next = await window.studio.getSessionStorageSnapshot();
      setSnapshot(next);
      setError(null);
    } catch (caught) {
      setError(errorDetail(caught));
    } finally {
      setRefreshing(false);
    }
  };

  const openFolder = async (): Promise<void> => {
    try {
      await window.studio.openSessionsFolder();
    } catch (caught) {
      const detail = errorDetail(caught);
      pushToast({
        level: "error",
        message: t("settings.sessions.action.failed", { message: detail }),
        title: detail,
      });
    }
  };

  const runAction = async (
    key: string,
    action: () => Promise<void>,
    success: string,
  ): Promise<void> => {
    if (working !== null) return;
    setWorking(key);
    try {
      await action();
      await Promise.allSettled([refreshSnapshot(), refreshHistorySessions(), refreshProjects()]);
      pushToast({ message: success });
    } catch (caught) {
      const detail = errorDetail(caught);
      pushToast({
        level: "error",
        message: t("settings.sessions.action.failed", { message: detail }),
        title: detail,
      });
    } finally {
      setWorking(null);
    }
  };

  const trashOrphans = async (keys: string[]): Promise<void> => {
    if (working !== null) return;
    setWorking("orphans");
    try {
      const result = await window.studio.trashOrphanSessionArtifacts(keys);
      await refreshSnapshot();
      if (result.failures.length > 0) {
        const first = result.failures[0]?.message ?? "";
        pushToast({
          level: result.trashed > 0 ? "warning" : "error",
          message: t("settings.sessions.action.trashedPartial", {
            trashed: result.trashed,
            failed: result.failures.length,
            message: first,
          }),
          title: result.failures
            .map((failure) => `${failure.artifactKey}: ${failure.message}`)
            .join("\n"),
        });
      } else {
        pushToast({
          message: t("settings.sessions.action.trashed", {
            count: result.trashed,
            size: formatBytes(result.bytes),
          }),
        });
      }
    } catch (caught) {
      const detail = errorDetail(caught);
      pushToast({
        level: "error",
        message: t("settings.sessions.action.failed", { message: detail }),
        title: detail,
      });
    } finally {
      setWorking(null);
    }
  };

  const groups = useMemo(() => {
    const sessions = snapshot?.sessions ?? [];
    const hiddenByProject = new Map<string, ManagedSession[]>();
    for (const session of sessions) {
      if (session.kind !== "hidden-project" || session.projectId === null) continue;
      const list = hiddenByProject.get(session.projectId) ?? [];
      list.push(session);
      hiddenByProject.set(session.projectId, list);
    }
    return {
      left: sessions.filter((session) => session.kind === "left"),
      empty: sessions.filter((session) => session.kind === "empty"),
      visible: sessions.filter(
        (session) => session.kind === "task" || session.kind === "history" || session.kind === "archived",
      ),
      hiddenByProject,
    };
  }, [snapshot]);

  const askDelete = (session: ManagedSession): void => {
    setPending({ kind: "session", session });
  };

  const restoreLeft = (session: ManagedSession): void => {
    void runAction(
      `left:${session.sessionId}`,
      () => window.studio.restoreLeftSession(session.sessionId),
      t("settings.sessions.action.restoredLeft"),
    );
  };

  const renderSessionRow = (session: ManagedSession): ReactNode => {
    const title = cleanTitle(session.title) ?? t("settings.sessions.session.untitled");
    const badges: ReactNode[] = [];
    if (session.kind === "left") {
      badges.push(
        <Badge key="left" tone="warning">
          {t("settings.sessions.left.badge")}
        </Badge>,
      );
    } else if (session.kind === "empty") {
      badges.push(<Badge key="empty">{t("settings.sessions.empty.badge")}</Badge>);
    } else if (session.kind === "task") {
      badges.push(
        <Badge key="task" tone="accent">
          {t("settings.sessions.kind.task")}
        </Badge>,
      );
    } else if (session.kind === "history") {
      badges.push(<Badge key="history">{t("settings.sessions.kind.history")}</Badge>);
    } else if (session.kind === "archived") {
      badges.push(<Badge key="archived">{t("settings.sessions.kind.archived")}</Badge>);
    } else {
      badges.push(
        session.taskId !== null ? (
          <Badge key="task" tone="accent">
            {t("settings.sessions.kind.task")}
          </Badge>
        ) : (
          <Badge key="history">{t("settings.sessions.kind.history")}</Badge>
        ),
      );
      if (session.archived) {
        badges.push(<Badge key="archived">{t("settings.sessions.kind.archived")}</Badge>);
      }
    }
    const meta: string[] = [];
    const taskTitle = cleanTitle(
      session.kind === "left" ? session.leftTaskTitle : session.taskTitle,
    );
    if (taskTitle !== null && taskTitle !== title) {
      meta.push(t("settings.sessions.session.meta.task", { title: taskTitle }));
    }
    const place = session.projectName ?? session.cwd;
    if (place !== "") meta.push(place);
    meta.push(formatDateTime(session.modifiedAt, locale));
    meta.push(formatBytes(session.sizeBytes));
    if (session.auxiliaryFileCount > 0) {
      meta.push(
        t("settings.sessions.session.meta.aux", {
          count: session.auxiliaryFileCount,
          size: formatBytes(session.auxiliaryBytes),
        }),
      );
    }
    const actions: ReactNode[] = [];
    if (session.kind === "left" && session.canRestoreHistory) {
      actions.push(
        <Button
          key="restore"
          variant="quiet"
          size="sm"
          disabled={working !== null}
          loading={working === `left:${session.sessionId}`}
          onClick={() => restoreLeft(session)}
        >
          {t("settings.sessions.left.restore")}
        </Button>,
      );
    }
    if (session.canDelete) {
      actions.push(
        <IconButton
          key="delete"
          label={t("settings.sessions.delete.action")}
          disabled={working !== null}
          onClick={() => askDelete(session)}
        >
          <Trash />
        </IconButton>,
      );
    }
    return (
      <ListRow
        key={session.sessionId}
        icon={sessionIcon(session)}
        title={title}
        badges={<>{badges}</>}
        meta={meta.join(" · ")}
        actions={<>{actions}</>}
        testId={`sessions-session-${session.sessionId}`}
      />
    );
  };

  const askTrashOrphans = (artifacts: readonly ManagedOrphanArtifact[]): void => {
    if (artifacts.length === 0) return;
    setPending({
      kind: "orphans",
      keys: artifacts.map((artifact) => artifact.artifactKey),
      dirs: artifacts.length,
      files: artifacts.reduce((sum, artifact) => sum + artifact.fileCount, 0),
      bytes: artifacts.reduce((sum, artifact) => sum + artifact.bytes, 0),
    });
  };

  let dialog: ReactNode = null;
  if (pending !== null) {
    if (pending.kind === "session") {
      const session = pending.session;
      const title = cleanTitle(session.title) ?? t("settings.sessions.session.untitled");
      let heading: string;
      let body: string;
      if (session.kind === "left") {
        heading = t("settings.sessions.delete.leftTitle", { title });
        body = t("settings.sessions.delete.leftBody");
      } else if (session.kind === "empty") {
        heading = t("settings.sessions.delete.emptyTitle");
        body = t("settings.sessions.delete.emptyBody");
      } else if (session.taskId !== null) {
        const taskTitle = cleanTitle(session.taskTitle) ?? title;
        heading = t("settings.sessions.delete.taskTitle", { title: taskTitle });
        body = t("settings.sessions.delete.taskBody", { task: taskTitle });
      } else {
        heading = t("settings.sessions.delete.title", { title });
        body = t("settings.sessions.delete.body");
      }
      dialog = (
        <ConfirmDialog
          key={`session:${session.sessionId}`}
          danger
          testId="sessions-delete-dialog"
          title={heading}
          body={body}
          confirmLabel={t("settings.sessions.delete.confirm")}
          onCancel={() => setPending(null)}
          onConfirm={() => {
            setPending(null);
            void runAction(
              `delete:${session.sessionId}`,
              () => window.studio.deleteManagedSession(session.sessionId),
              t("settings.sessions.action.deleted"),
            );
          }}
        />
      );
    } else {
      const { keys, dirs, files, bytes } = pending;
      dialog = (
        <ConfirmDialog
          key="orphans"
          danger
          testId="sessions-orphans-dialog"
          title={
            dirs === 1
              ? t("settings.sessions.orphan.confirmOneTitle")
              : t("settings.sessions.orphan.confirmAllTitle", { count: dirs })
          }
          body={t("settings.sessions.orphan.confirmBody", {
            size: formatBytes(bytes),
            count: files,
          })}
          confirmLabel={t("settings.sessions.orphan.confirmLabel")}
          onCancel={() => setPending(null)}
          onConfirm={() => {
            setPending(null);
            void trashOrphans(keys);
          }}
        />
      );
    }
  }

  const summary = snapshot?.summary;
  const orphans = snapshot?.orphanArtifacts ?? [];

  return (
    <>
      <PageHeadActions>
        <IconButton
          label={t("settings.sessions.refresh")}
          onClick={() => void refreshSnapshot()}
          loading={refreshing || loading}
          disabled={working !== null}
          testId="sessions-refresh"
        >
          <Restart />
        </IconButton>
        <Button
          size="sm"
          icon={<Folder />}
          disabled={working !== null}
          onClick={() => void openFolder()}
          testId="sessions-open-folder"
        >
          {t("settings.sessions.openFolder")}
        </Button>
      </PageHeadActions>

      {error !== null && (
        <div className="smg-notice">
          <Notice
            tone="error"
            testId="sessions-error"
            action={
              <Button size="sm" onClick={() => void refreshSnapshot()} disabled={refreshing}>
                {t("settings.sessions.retry")}
              </Button>
            }
          >
            {t("settings.sessions.loadFailed", { message: error })}
          </Notice>
        </div>
      )}

      {snapshot === null ? (
        loading ? (
          <p className="st-muted smg-loading">{t("settings.sessions.loading")}</p>
        ) : null
      ) : (
        <div className="smg" data-testid="session-management">
          <SectionHead
            title={t("settings.sessions.overview.title")}
            note={t("settings.sessions.overview.note")}
          />
          {summary !== undefined && (
            <>
              <div className="smg-summary" data-testid="sessions-summary">
                <div className="smg-stat">
                  <span className="smg-stat-label">{t("settings.sessions.stat.main")}</span>
                  <strong className="smg-stat-value">{formatBytes(summary.mainBytes)}</strong>
                  <span className="smg-stat-detail">
                    {t("settings.sessions.stat.sessions", { count: summary.mainCount })}
                  </span>
                </div>
                <div className="smg-stat">
                  <span className="smg-stat-label">{t("settings.sessions.stat.attached")}</span>
                  <strong className="smg-stat-value">{formatBytes(summary.attachedAuxBytes)}</strong>
                  <span className="smg-stat-detail">
                    {t("settings.sessions.stat.auxFiles", { count: summary.attachedAuxFileCount })}
                  </span>
                </div>
                <div className="smg-stat">
                  <span className="smg-stat-label">{t("settings.sessions.stat.orphans")}</span>
                  <strong className="smg-stat-value">{formatBytes(summary.orphanAuxBytes)}</strong>
                  <span className="smg-stat-detail">
                    {t("settings.sessions.stat.dirs", { count: summary.orphanDirCount })}
                  </span>
                </div>
                <div className="smg-stat">
                  <span className="smg-stat-label">{t("settings.sessions.stat.total")}</span>
                  <strong className="smg-stat-value">{formatBytes(summary.totalBytes)}</strong>
                  <span className="smg-stat-detail">{t("settings.sessions.stat.totalDetail")}</span>
                </div>
              </div>
              {summary.skippedCount > 0 && (
                <p className="smg-skipped" data-testid="sessions-skipped">
                  {t("settings.sessions.stat.skipped", { count: summary.skippedCount })}
                </p>
              )}
              <div className="smg-location">
                <span>{t("settings.sessions.location")}</span>
                <code title={snapshot.sessionsDir}>{snapshot.sessionsDir}</code>
              </div>
            </>
          )}

          <SectionHead
            title={t("settings.sessions.hiddenProject.title")}
            count={snapshot.hiddenProjects.length}
            note={t("settings.sessions.hiddenProject.note")}
          />
          {snapshot.hiddenProjects.length === 0 ? (
            <p className="smg-empty-text">{t("settings.sessions.hiddenProject.empty")}</p>
          ) : (
            snapshot.hiddenProjects.map((project) => {
              const projectSessions = groups.hiddenByProject.get(project.projectId) ?? [];
              const key = `project:${project.projectId}`;
              return (
                <div className="smg-project" key={project.projectId}>
                  <ListRow
                    icon={<Folder />}
                    title={project.name}
                    badges={
                      <Badge tone="warning">{t("settings.sessions.hiddenProject.badge")}</Badge>
                    }
                    meta={t("settings.sessions.hiddenProject.meta", {
                      path: project.path,
                      count: project.sessionCount,
                      size: formatBytes(project.bytes),
                    })}
                    actions={
                      <Button
                        size="sm"
                        disabled={working !== null}
                        loading={working === key}
                        onClick={() =>
                          void runAction(
                            key,
                            () => window.studio.restoreSessionProject(project.projectId),
                            t("settings.sessions.action.restoredProject", {
                              name: project.name,
                            }),
                          )
                        }
                      >
                        {t("settings.sessions.hiddenProject.restore")}
                      </Button>
                    }
                    testId={`sessions-hidden-project-${project.projectId}`}
                  />
                  {projectSessions.length > 0 && (
                    <div className="smg-sublist">
                      {projectSessions.map((session) => renderSessionRow(session))}
                    </div>
                  )}
                </div>
              );
            })
          )}

          <SectionHead
            title={t("settings.sessions.left.title")}
            count={groups.left.length}
            note={t("settings.sessions.left.note")}
          />
          {groups.left.length === 0 ? (
            <p className="smg-empty-text">{t("settings.sessions.left.empty")}</p>
          ) : (
            groups.left.map((session) => renderSessionRow(session))
          )}

          <SectionHead
            title={t("settings.sessions.empty.title")}
            count={groups.empty.length}
            note={t("settings.sessions.empty.note")}
          />
          {groups.empty.length === 0 ? (
            <p className="smg-empty-text">{t("settings.sessions.empty.empty")}</p>
          ) : (
            groups.empty.map((session) => renderSessionRow(session))
          )}

          <SectionHead
            title={t("settings.sessions.orphan.title")}
            count={orphans.length}
            note={t("settings.sessions.orphan.note")}
            actions={
              orphans.length > 0 ? (
                <Button
                  variant="danger"
                  size="sm"
                  icon={<Trash />}
                  disabled={working !== null}
                  onClick={() => askTrashOrphans(orphans)}
                  testId="sessions-trash-all-orphans"
                >
                  {t("settings.sessions.orphan.trashAll")}
                </Button>
              ) : undefined
            }
          />
          {orphans.length === 0 ? (
            <p className="smg-empty-text">{t("settings.sessions.orphan.empty")}</p>
          ) : (
            orphans.map((artifact) => {
              const breakdown = auxiliarySummary(artifact.categories, t);
              const meta = [
                artifact.name,
                formatBytes(artifact.bytes),
                t("settings.sessions.auxiliary.files", { count: artifact.fileCount }),
                breakdown,
              ]
                .filter((part) => part !== "")
                .join(" · ");
              return (
                <ListRow
                  key={artifact.artifactKey}
                  icon={<Folder />}
                  title={orphanTitle(artifact)}
                  badges={<Badge tone="warning">{t("settings.sessions.orphan.badge")}</Badge>}
                  meta={meta}
                  actions={
                    <IconButton
                      label={t("settings.sessions.orphan.trashOne")}
                      disabled={working !== null}
                      onClick={() => askTrashOrphans([artifact])}
                    >
                      <Trash />
                    </IconButton>
                  }
                  testId={`sessions-orphan-${artifact.artifactKey}`}
                />
              );
            })
          )}

          <SectionHead
            title={t("settings.sessions.visible.title")}
            count={groups.visible.length}
            note={t("settings.sessions.visible.note")}
          />
          {groups.visible.length === 0 ? (
            <p className="smg-empty-text">{t("settings.sessions.visible.empty")}</p>
          ) : (
            groups.visible.map((session) => renderSessionRow(session))
          )}

          <SectionHead
            title={t("settings.sessions.auxiliary.title")}
            note={t("settings.sessions.auxiliary.note")}
          />
          <div className="smg-aux-list" data-testid="sessions-auxiliary">
            {AUXILIARY_KINDS.map((kind) => {
              const category =
                snapshot.attachedAuxiliary.find((candidate) => candidate.kind === kind) ?? {
                  kind,
                  fileCount: 0,
                  bytes: 0,
                };
              return (
                <div className="smg-aux-row" key={kind}>
                  <span className="smg-aux-icon" aria-hidden="true">
                    {auxiliaryIcon(kind)}
                  </span>
                  <div className="smg-aux-main">
                    <div className="smg-aux-head">
                      <span className="smg-aux-title">{t(auxiliaryLabelKey(kind))}</span>
                      <Badge>
                        {t("settings.sessions.auxiliary.files", {
                          count: category.fileCount,
                        })}
                      </Badge>
                      <span className="smg-aux-size">{formatBytes(category.bytes)}</span>
                    </div>
                    <p className="smg-aux-desc">{t(auxiliaryDescKey(kind))}</p>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {dialog}
    </>
  );
}
