import path from "node:path";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

const root = import.meta.dirname;

/** KaTeX 的 CSS 同时声明 WOFF2 / WOFF / TTF；WebView2 支持 WOFF2，只保留 WOFF2。 */
function woff2OnlyKatexFonts(): Plugin {
  return {
    name: "woff2-only-katex-fonts",
    apply: "build",
    enforce: "post",
    generateBundle(_options, bundle) {
      const legacyFont = /(?:^|\/)KaTeX_[^/]+\.(?:woff|ttf)$/i;
      const legacySource =
        /(?:,\s*)?url\([^)]*\.(?:woff|ttf)(?:\?[^)]*)?\)\s*format\(["'](?:woff|truetype)["']\)/g;
      for (const [fileName, output] of Object.entries(bundle)) {
        if (legacyFont.test(fileName)) {
          delete bundle[fileName];
          continue;
        }
        if (output.type === "asset" && fileName.endsWith(".css")) {
          const source =
            typeof output.source === "string"
              ? output.source
              : new TextDecoder().decode(output.source);
          if (source.includes("KaTeX_")) output.source = source.replace(legacySource, "");
        }
      }
    },
  };
}

export default defineConfig({
  root: path.join(root, "src", "renderer"),
  plugins: [react(), woff2OnlyKatexFonts()],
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
