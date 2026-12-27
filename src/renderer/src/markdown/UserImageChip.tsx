// 用户消息里的图片引用（omp 会话文件的 `<IMG>` 占位，或 TSP md.marks 带 href 的 `#N`）：
// 外观复用输入框附件卡片（缩略图 + #N + 像素尺寸）。缩略图经主进程 readLinkedPreviewFile 读，点了开大图查看器。
import { useEffect, useState, type MouseEvent } from "react";
import type { TaskId } from "../../../shared/ipc.ts";
import { imagePathFromHref, isAbsoluteLocalPath } from "../../../shared/tsp/image-placeholders.ts";
import { useT } from "../i18n/use-t.ts";
import { ImageIcon } from "../icons.tsx";
import { pushToast } from "../features/dialogs/toast-store.ts";
import { reportErrorNow } from "../ui/errors.ts";
import { openZoom } from "../features/tsp/zoom-store.ts";

export interface UserImageChipProps {
  href: string;
  number: number;
  width?: number | null | undefined;
  height?: number | null | undefined;
  /** 无障碍名称，例如「图片 #1」。 */
  label: string;
  taskId?: TaskId | undefined;
}

/** 和输入框附件一样：缩略图 + #N + 可选尺寸。读不到缩略图时保留图片图标，点击说明图片文件已不存在。 */
export function UserImageChip({ href, number, width, height, label, taskId }: UserImageChipProps) {
  const t = useT();
  const path = imagePathFromHref(href);
  const [loaded, setLoaded] = useState<{ href: string; src: string | null; unavailable: boolean } | null>(null);
  useEffect(() => {
    if (taskId === undefined || path === null || typeof window === "undefined" || !("studio" in window)) return;
    let cancelled = false;
    setLoaded(null);
    window.studio.readLinkedPreviewFile(taskId, path).then(
      (file) => {
        if (cancelled) return;
        const next = file.kind === "image" ? (file.imageUrl ?? null) : null;
        setLoaded({ href, src: next, unavailable: next === null });
      },
      () => {
        if (!cancelled) setLoaded({ href, src: null, unavailable: true });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [href, path, taskId]);
  const current = loaded?.href === href ? loaded : null;
  const src = current?.src ?? null;
  const unavailable = current?.unavailable === true;
  const size =
    width !== undefined && width !== null && height !== undefined && height !== null ? `${width}×${height}` : null;
  const onClick = (event: MouseEvent<HTMLButtonElement>) => {
    event.preventDefault();
    if (src !== null) {
      const reduced =
        typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
      openZoom([{ src, alt: label }], 0, reduced);
      return;
    }
    if (unavailable) {
      pushToast({ level: "error", message: t("composer.attachment.unavailable"), title: path ?? href });
      return;
    }
    if (taskId === undefined && path !== null && isAbsoluteLocalPath(path) && typeof window !== "undefined") {
      window.studio.openPathWithSystem(path).catch(reportErrorNow);
    }
  };
  return (
    <button
      type="button"
      className="md-user-image"
      data-testid="md-user-image"
      data-n={number}
      data-loaded={src !== null ? "true" : undefined}
      data-unavailable={unavailable ? "true" : undefined}
      aria-label={unavailable ? `${label} · ${t("composer.attachment.unavailable")}` : label}
      title={unavailable ? t("composer.attachment.unavailable") : (path ?? href)}
      onClick={onClick}
    >
      <span className="md-user-image-thumb" aria-hidden="true">
        {src !== null ? <img src={src} alt="" draggable={false} /> : <ImageIcon size={16} />}
      </span>
      <span className="md-user-image-meta">
        <span className="md-user-image-n">#{number}</span>
        {size !== null && <span className="md-user-image-size">{size}</span>}
      </span>
    </button>
  );
}
