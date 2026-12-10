// 窗口三键：Tauri 的无边框窗口没有系统按钮，这里按 Windows 11 的样子画（46×40，关闭悬停红）。
// 和 Electron 版的 titleBarOverlay 同一位置、同一尺寸；点击最小化 / 最大化 / 关闭（关闭由主进程拦成隐藏到托盘）。
import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

const iconProps = {
  width: 10,
  height: 10,
  viewBox: "0 0 10 10",
  "aria-hidden": true,
} as const;

export function WindowControls() {
  const window = getCurrentWindow();
  const [maximized, setMaximized] = useState(false);
  const [dimmed, setDimmed] = useState(false);
  useEffect(() => {
    let disposed = false;
    const update = () => {
      void window.isMaximized().then((value) => {
        if (!disposed) setMaximized(value);
      });
    };
    update();
    const unlisten = window.onResized(update);
    const unlistenDim = listen<{ dimmed: boolean }>("studio:event:titleBarDimmed", (event) =>
      setDimmed(event.payload.dimmed),
    );
    return () => {
      disposed = true;
      void unlisten.then((off) => off());
      void unlistenDim.then((off) => off());
    };
  }, [window]);

  return (
    <div className={`window-controls${dimmed ? " dimmed" : ""}`} data-testid="window-controls">
      <button
        type="button"
        className="window-control"
        aria-label="Minimize"
        title="Minimize"
        onClick={() => void window.minimize()}
      >
        <svg {...iconProps}>
          <path d="M1 5.5h8" stroke="currentColor" strokeWidth="1" />
        </svg>
      </button>
      <button
        type="button"
        className="window-control"
        aria-label={maximized ? "Restore" : "Maximize"}
        title={maximized ? "Restore" : "Maximize"}
        onClick={() => void window.toggleMaximize()}
      >
        {maximized ? (
          <svg {...iconProps}>
            <path d="M3 1h6v6H8M1 3h6v6H1z" fill="none" stroke="currentColor" strokeWidth="1" />
          </svg>
        ) : (
          <svg {...iconProps}>
            <rect x="1.5" y="1.5" width="7" height="7" fill="none" stroke="currentColor" strokeWidth="1" />
          </svg>
        )}
      </button>
      <button
        type="button"
        className="window-control close"
        aria-label="Close"
        title="Close"
        onClick={() => void window.close()}
      >
        <svg {...iconProps}>
          <path d="M1 1l8 8M9 1L1 9" stroke="currentColor" strokeWidth="1" />
        </svg>
      </button>
    </div>
  );
}
