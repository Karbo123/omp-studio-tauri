import path from "node:path";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const root = import.meta.dirname;

export default defineConfig({
  root: path.join(root, "src", "renderer"),
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  envPrefix: ["VITE_", "TAURI_"],
  worker: { format: "es" },
  build: {
    outDir: path.join(root, "dist"),
    emptyOutDir: true,
    // 两个页面：主窗口 index.html，桌面宠物 pet.html（docs/architecture/pet.md）。
    rollupOptions: {
      input: {
        index: path.join(root, "src", "renderer", "index.html"),
        pet: path.join(root, "src", "renderer", "pet.html"),
      },
    },
    // CSS 用 esbuild 压缩：lightningcss 会把 animation-timeline 并进 animation 简写，WebView2 的 Chromium 不认，
    // 滚动边缘渐隐（.ui-scroll-fade 的 scroll(self) 时间线）整个失效（2026-10-27 e2e 发现）；esbuild 不会合并简写。
    cssMinify: "esbuild",
  },
});
