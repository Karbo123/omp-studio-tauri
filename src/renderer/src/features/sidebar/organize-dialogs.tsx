// 会话的语义文件夹归属对话框和标签编辑对话框：模块级请求 store（同 delete-session.tsx），OrganizeDialogs 挂在侧栏里。
// 保存调主进程命令并用返回的完整快照更新 sidebar-organize-store；失败 toast，对话框保持打开。
import { useState } from "react";
import type { SemanticFolder } from "../../../../shared/ipc.ts";
import { normalizeTag, tagKey } from "../../../../shared/ui/sidebar-model.ts";
import { Check } from "../../icons.tsx";
import { useT } from "../../i18n/use-t.ts";
import { createStore, useStoreValue } from "../../store/create-store.ts";
import { Button, Checkbox, TextField } from "../../ui/controls.tsx";
import { Dialog } from "../../ui/Dialog.tsx";
import { reportError } from "../../ui/errors.ts";
import { applySidebarOrganize, useSidebarOrganize } from "./sidebar-organize-store.ts";
import { TagChip } from "./TagChips.tsx";

type OrganizeRequest =
  | { key: number; kind: "tags"; sessionId: string; title: string }
  | { key: number; kind: "semantic"; sessionId: string; title: string; currentFolderId: string | null };

let serial = 0;
const request = createStore<OrganizeRequest | null>(null);

/** 打开标签编辑对话框。 */
export function openTagEditor(sessionId: string, title: string): void {
  serial += 1;
  request.set({ key: serial, kind: "tags", sessionId, title });
}

/** 打开语义文件夹归属对话框；currentFolderId 是该会话当前的归属（null = 未分类）。 */
export function openSemanticFolderPicker(sessionId: string, title: string, currentFolderId: string | null): void {
  serial += 1;
  request.set({ key: serial, kind: "semantic", sessionId, title, currentFolderId });
}

const maxTagChars = 32;
const maxSessionTags = 20;

function TagEditorDialog({
  sessionId,
  title,
  onClose,
}: {
  sessionId: string;
  title: string;
  onClose(): void;
}) {
  const t = useT();
  const organize = useSidebarOrganize();
  const initial = organize.data.sessionTags[sessionId] ?? [];
  const [options, setOptions] = useState<string[]>(() => {
    const list = organize.data.tags.slice();
    const keys = new Set(list.map(tagKey));
    for (const tag of initial) {
      const key = tagKey(tag);
      if (key !== "" && !keys.has(key)) {
        keys.add(key);
        list.push(tag);
      }
    }
    return list;
  });
  const [selected, setSelected] = useState<ReadonlySet<string>>(() => new Set(initial.map(tagKey)));
  const [draft, setDraft] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const toggle = (tag: string, on: boolean) => {
    const key = tagKey(tag);
    if (on) {
      if (selected.has(key)) return;
      if (selected.size >= maxSessionTags) {
        setError(t("sidebar.tagsLimit"));
        return;
      }
      const next = new Set(selected);
      next.add(key);
      setSelected(next);
      setError(null);
      return;
    }
    const next = new Set(selected);
    next.delete(key);
    setSelected(next);
    setError(null);
  };

  const addFromInput = () => {
    const name = normalizeTag(draft);
    if (name === "") {
      setDraft("");
      setError(null);
      return;
    }
    if (name.length > maxTagChars) {
      setError(t("sidebar.tagsTooLong"));
      return;
    }
    if (selected.size >= maxSessionTags) {
      setError(t("sidebar.tagsLimit"));
      return;
    }
    const key = tagKey(name);
    if (!options.some((tag) => tagKey(tag) === key)) setOptions((current) => [...current, name]);
    if (!selected.has(key)) {
      const next = new Set(selected);
      next.add(key);
      setSelected(next);
    }
    setDraft("");
    setError(null);
  };

  const save = () => {
    if (saving) return;
    // 输入框里还没回车的标签也算这次保存要添加的标签：用户输入后直接点“保存”不能把文字悄悄丢掉。
    const pendingName = normalizeTag(draft);
    const pendingKey = pendingName === "" ? null : tagKey(pendingName);
    if (pendingKey !== null) {
      if (pendingName.length > maxTagChars) {
        setError(t("sidebar.tagsTooLong"));
        return;
      }
      if (!selected.has(pendingKey) && selected.size >= maxSessionTags) {
        setError(t("sidebar.tagsLimit"));
        return;
      }
    }
    const selectedKeys = new Set(selected);
    if (pendingKey !== null) selectedKeys.add(pendingKey);
    const withPending =
      pendingKey !== null && !options.some((tag) => tagKey(tag) === pendingKey)
        ? [...options, pendingName]
        : options;
    // 按选项顺序（organize.tags 顺序 + 本地新标签）发送选中的显示名，后端规范化并复用已有名字。
    const tags = withPending.filter((tag) => selectedKeys.has(tagKey(tag)));
    setSaving(true);
    window.studio.setSessionTags(sessionId, tags).then(
      (snapshot) => {
        applySidebarOrganize(snapshot);
        onClose();
      },
      (failure: unknown) => {
        setSaving(false);
        reportError(t, failure);
      },
    );
  };

  return (
    <Dialog
      open
      onClose={onClose}
      title={t("sidebar.tagsTitle")}
      desc={title === "" ? undefined : title}
      size="md"
      testId="tag-editor-dialog"
      footer={
        <>
          <Button onClick={onClose} disabled={saving}>
            {t("common.cancel")}
          </Button>
          <Button variant="primary" onClick={save} disabled={saving} testId="tag-editor-save">
            {t("sidebar.save")}
          </Button>
        </>
      }
    >
      <div className="sb-tag-editor">
        <TextField
          size="sm"
          width="100%"
          value={draft}
          placeholder={t("sidebar.tagsInput")}
          aria-label={t("sidebar.tagsInput")}
          invalid={error !== null}
          data-autofocus=""
          testId="tag-editor-input"
          onChange={(value) => {
            setDraft(value);
            if (error !== null) setError(null);
          }}
          onKeyDown={(event) => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
            event.preventDefault();
            addFromInput();
          }}
        />
        {error !== null && (
          <p className="sb-folder-error" role="alert">
            {error}
          </p>
        )}
        <div className="sb-pick-list">
          {options.map((tag) => {
            const key = tagKey(tag);
            return (
              <label key={key} className="sb-pick-item">
                <Checkbox
                  checked={selected.has(key)}
                  onChange={(on) => toggle(tag, on)}
                  testId={`tag-option-${key}`}
                />
                <span className="sb-pick-label">
                  <TagChip tag={tag} />
                </span>
              </label>
            );
          })}
        </div>
      </div>
    </Dialog>
  );
}

interface FolderRow {
  folder: SemanticFolder;
  depth: number;
}

function folderRows(folders: readonly SemanticFolder[]): FolderRow[] {
  const children = new Map<string | null, SemanticFolder[]>();
  for (const folder of folders) {
    const list = children.get(folder.parentId);
    if (list === undefined) children.set(folder.parentId, [folder]);
    else list.push(folder);
  }
  const rows: FolderRow[] = [];
  const visited = new Set<string>();
  const walk = (parentId: string | null, depth: number) => {
    for (const folder of children.get(parentId) ?? []) {
      if (visited.has(folder.id)) continue;
      visited.add(folder.id);
      rows.push({ folder, depth });
      walk(folder.id, depth + 1);
    }
  };
  walk(null, 0);
  return rows;
}

function SemanticFolderDialog({
  sessionId,
  title,
  currentFolderId,
  onClose,
}: {
  sessionId: string;
  title: string;
  currentFolderId: string | null;
  onClose(): void;
}) {
  const t = useT();
  const organize = useSidebarOrganize();
  const rows = folderRows(organize.data.folders);
  const [selected, setSelected] = useState<string | null>(() =>
    currentFolderId !== null && rows.some((row) => row.folder.id === currentFolderId) ? currentFolderId : null,
  );
  const [saving, setSaving] = useState(false);

  const save = () => {
    if (saving) return;
    setSaving(true);
    window.studio.assignSessionFolder(sessionId, selected).then(
      (snapshot) => {
        applySidebarOrganize(snapshot);
        onClose();
      },
      (failure: unknown) => {
        setSaving(false);
        reportError(t, failure);
      },
    );
  };

  return (
    <Dialog
      open
      onClose={onClose}
      title={t("sidebar.semanticPickerTitle")}
      desc={title === "" ? undefined : title}
      size="md"
      testId="semantic-picker-dialog"
      footer={
        <>
          <Button onClick={onClose} disabled={saving}>
            {t("common.cancel")}
          </Button>
          <Button variant="primary" onClick={save} disabled={saving} testId="semantic-picker-save">
            {t("sidebar.save")}
          </Button>
        </>
      }
    >
      <div className="sb-pick-list" role="radiogroup" aria-label={t("sidebar.semanticPickerTitle")}>
        <button
          type="button"
          role="radio"
          aria-checked={selected === null}
          className="sb-pick-item"
          onClick={() => setSelected(null)}
        >
          <span className="sb-pick-mark" aria-hidden="true">
            {selected === null && <Check size={14} />}
          </span>
          <span className="sb-pick-label">{t("sidebar.semanticPickerNone")}</span>
        </button>
        {rows.map(({ folder, depth }) => (
          <button
            key={folder.id}
            type="button"
            role="radio"
            aria-checked={selected === folder.id}
            className="sb-pick-item"
            style={{ paddingLeft: `calc(var(--space-2) + ${depth} * var(--space-3))` }}
            onClick={() => setSelected(folder.id)}
          >
            <span className="sb-pick-mark" aria-hidden="true">
              {selected === folder.id && <Check size={14} />}
            </span>
            <span className="sb-pick-label">{folder.name}</span>
          </button>
        ))}
      </div>
      {rows.length === 0 && <p className="sb-note">{t("sidebar.semanticPickerEmpty")}</p>}
    </Dialog>
  );
}

/** 挂在侧栏的对话框宿主：请求 store 有值时渲染对应的对话框。 */
export function OrganizeDialogs() {
  const current = useStoreValue(request, (state) => state);
  if (current === null) return null;
  const key = current.key;
  const close = () => {
    if (request.get()?.key === key) request.set(null);
  };
  if (current.kind === "tags") {
    return <TagEditorDialog key={key} sessionId={current.sessionId} title={current.title} onClose={close} />;
  }
  return (
    <SemanticFolderDialog
      key={key}
      sessionId={current.sessionId}
      title={current.title}
      currentFolderId={current.currentFolderId}
      onClose={close}
    />
  );
}
