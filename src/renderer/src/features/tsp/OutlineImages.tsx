// 对话大纲里的图片：默认只画很小的缩略图（不暴露 `<IMG>`、豆腐块或裸 `#N`），悬停时在大纲左侧弹出大图预览。
// 图片经主进程 readLinkedPreviewFile 读（和正文 UserImageChip 同一条路径），无路径 / 读取失败时退回图片图标。
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";
import type { TaskId } from "../../../../shared/ipc.ts";
import type { OutlineImagePart } from "../../../../shared/tsp/user-messages.ts";
import { ImageIcon } from "../../icons.tsx";
import { useT } from "../../i18n/use-t.ts";

export type OutlineImagePreviewState =
  | {
      readonly kind: "image";
      readonly src: string;
      readonly alt: string;
      readonly number: number;
      readonly anchor: DOMRect;
    }
  | {
      readonly kind: "missing";
      readonly alt: string;
      readonly number: number;
      readonly message: string;
      readonly anchor: DOMRect;
    };

const imageCache = new Map<string, Promise<string | null>>();

function loadOutlineImage(taskId: TaskId, path: string): Promise<string | null> {
  if (typeof window === "undefined" || !("studio" in window)) return Promise.resolve(null);
  const key = `${taskId}\u0000${path}`;
  let pending = imageCache.get(key);
  if (pending === undefined) {
    pending = window.studio.readLinkedPreviewFile(taskId, path).then(
      (file) => (file.kind === "image" ? (file.imageUrl ?? null) : null),
      () => null,
    );
    imageCache.set(key, pending);
  }
  return pending;
}

export function OutlineImageThumb({
  taskId,
  part,
  onPreview,
}: {
  taskId: TaskId;
  part: OutlineImagePart;
  onPreview: (preview: OutlineImagePreviewState | null) => void;
}) {
  const t = useT();
  const label = t("composer.attachment.image", { n: part.number });
  const [loadedImage, setLoadedImage] = useState<{ src: string | null; settled: boolean }>({
    src: null,
    settled: false,
  });
  const hovered = useRef(false);
  const lastRect = useRef<DOMRect | null>(null);

  useEffect(() => {
    if (part.path === null) {
      setLoadedImage({ src: null, settled: true });
      return;
    }
    let cancelled = false;
    setLoadedImage((previous) => ({ src: previous.src, settled: false }));
    void loadOutlineImage(taskId, part.path).then((loaded) => {
      if (!cancelled) setLoadedImage({ src: loaded, settled: true });
    });
    return () => {
      cancelled = true;
    };
  }, [taskId, part.path]);

  const show = (rect: DOMRect) => {
    if (!loadedImage.settled) return;
    if (loadedImage.src !== null) {
      onPreview({ kind: "image", src: loadedImage.src, alt: label, number: part.number, anchor: rect });
    } else {
      onPreview({
        kind: "missing",
        alt: label,
        number: part.number,
        message: t("composer.attachment.unavailable"),
        anchor: rect,
      });
    }
  };

  useEffect(() => {
    if (loadedImage.settled && hovered.current && lastRect.current !== null) {
      if (loadedImage.src !== null) {
        onPreview({
          kind: "image",
          src: loadedImage.src,
          alt: label,
          number: part.number,
          anchor: lastRect.current,
        });
      } else {
        onPreview({
          kind: "missing",
          alt: label,
          number: part.number,
          message: t("composer.attachment.unavailable"),
          anchor: lastRect.current,
        });
      }
    }
  }, [loadedImage.settled, loadedImage.src, label, part.number, onPreview, t]);

  useEffect(
    () => () => {
      if (hovered.current) onPreview(null);
    },
    [onPreview],
  );

  const onPointerEnter = (event: ReactPointerEvent<HTMLSpanElement>) => {
    hovered.current = true;
    lastRect.current = event.currentTarget.getBoundingClientRect();
    show(lastRect.current);
  };

  const onPointerLeave = () => {
    hovered.current = false;
    lastRect.current = null;
    onPreview(null);
  };

  return (
    <span
      className="tsp-outline-thumb"
      role="img"
      aria-label={label}
      data-testid="conversation-outline-image"
      data-loaded={loadedImage.settled && loadedImage.src !== null ? "true" : undefined}
      data-unavailable={loadedImage.settled && loadedImage.src === null ? "true" : undefined}
      onPointerEnter={onPointerEnter}
      onPointerLeave={onPointerLeave}
    >
      {loadedImage.src !== null ? <img src={loadedImage.src} alt="" draggable={false} /> : <ImageIcon size={12} />}
    </span>
  );
}

export function OutlineImagePreview({
  preview,
  outlineRef,
}: {
  preview: OutlineImagePreviewState;
  outlineRef: RefObject<HTMLElement | null>;
}) {
  const popup = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState<{
    preview: OutlineImagePreviewState;
    left: number;
    top: number;
  } | null>(null);
  const [loaded, setLoaded] = useState(0);

  useLayoutEffect(() => {
    const element = popup.current;
    if (element === null) return;
    const rect = element.getBoundingClientRect();
    const outlineRect = outlineRef.current?.getBoundingClientRect();
    const gap = 12;
    const preferredLeft = outlineRect
      ? outlineRect.left - rect.width - gap
      : preview.anchor.left - rect.width - gap;
    const left = Math.max(8, Math.min(preferredLeft, window.innerWidth - rect.width - 8));
    const preferredTop = preview.anchor.top + preview.anchor.height / 2 - rect.height / 2;
    const top = Math.max(8, Math.min(preferredTop, window.innerHeight - rect.height - 8));
    setPosition({ preview, left, top });
  }, [preview, loaded, outlineRef]);

  if (typeof document === "undefined") return null;
  const ready = position?.preview === preview;
  return createPortal(
    <div
      ref={popup}
      className="tsp-outline-image-preview"
      data-kind={preview.kind}
      data-testid="conversation-outline-image-preview"
      style={{
        left: ready ? position.left : 0,
        top: ready ? position.top : 0,
        visibility: ready ? "visible" : "hidden",
      }}
    >
      {preview.kind === "image" ? (
        <img src={preview.src} alt={preview.alt} draggable={false} onLoad={() => setLoaded((value) => value + 1)} />
      ) : (
        <div className="tsp-outline-image-missing">
          <ImageIcon size={16} />
          <span>{preview.message}</span>
        </div>
      )}
    </div>,
    document.body,
  );
}
