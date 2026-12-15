// 用户消息里的图片引用（omp 会话文件的 `<IMG>` 占位，或 TSP md.marks 带 href 的 `#N`）：
// 外观复用输入框附件卡片（缩略图 + #N + 像素尺寸）。缩略图经主进程 readLinkedPreviewFile 读，点了开大图查看器。
import { useEffect, useState, type MouseEvent } from "react";
import type { TaskId } from "../../../shared/ipc.ts";
import { imagePathFromHref, isAbsoluteLocalPath } from "../../../shared/tsp/image-placeholders.ts";
import { ImageIcon } from "../icons.tsx";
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

/** 和输入框附件一样：缩略图 + #N + 可选尺寸。读不到缩略图时保留图片图标，点击仍按本地路径打开。 */
export function UserImageChip({ href, number, width, height, label, taskId }: UserImageChipProps) {
  const path = imagePathFromHref(href);
  const [loaded, setLoaded] = useState<{ href: string; src: string | null } | null>(null);
  useEffect(() => {
    if (taskId === undefined || path === null || typeof window === "undefined" || !("studio" in window)) return;
    let cancelled = false;
    setLoaded(null);
    window.studio.readLinkedPreviewFile(taskId, path).then(
      (file) => {
        if (!cancelled) setLoaded({ href, src: file.kind === "image" ? (file.imageUrl ?? null) : null });
      },
      () => {
        if (!cancelled) setLoaded({ href, src: null });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [href, path, taskId]);
  const src = loaded?.href === href ? loaded.src : null;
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
    if (path !== null && isAbsoluteLocalPath(path) && typeof window !== "undefined") {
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
      aria-label={label}
      title={path ?? href}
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
