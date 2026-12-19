import fs from "node:fs";
import path from "node:path";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

const root = import.meta.dirname;

/**
 * PDF.js 的 CMap 和标准字体是运行时按目录名取的静态文件，不能交给打包器重命名：
 * 开发时从 node_modules 直接提供，构建时原样拷到 dist/pdfjs-assets/（只有打开 PDF 才会请求）。
 */
function pdfjsAssets(): Plugin {
  const pdfRoot = path.join(root, "node_modules", "pdfjs-dist");
  const dirs = ["cmaps", "standard_fonts"];
  const mime = (file: string): string => {
    if (file.endsWith(".bcmap")) return "application/octet-stream";
    if (file.endsWith(".pfb")) return "application/x-font-type1";
    if (file.endsWith(".ttf")) return "font/ttf";
    return "application/octet-stream";
  };
  return {
    name: "pdfjs-assets",
    configureServer(server) {
      server.middlewares.use("/pdfjs-assets", (request, response, next) => {
        const raw = decodeURIComponent((request.url ?? "").split("?")[0] ?? "");
        const file = path.resolve(pdfRoot, raw.replace(/^\/+/, ""));
        const allowed = dirs.some((dir) => file.startsWith(path.join(pdfRoot, dir) + path.sep));
        if (!allowed) {
          next();
          return;
        }
        fs.readFile(file, (error, data) => {
          if (error) {
            response.statusCode = 404;
            response.end();
            return;
          }
          response.setHeader("Content-Type", mime(file));
          response.end(data);
        });
      });
    },
    writeBundle(options) {
      const outDir = options.dir ? path.resolve(root, options.dir) : path.join(root, "dist");
      for (const dir of dirs) {
        fs.cpSync(path.join(pdfRoot, dir), path.join(outDir, "pdfjs-assets", dir), { recursive: true });
      }
    },
  };
}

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
  plugins: [react(), woff2OnlyKatexFonts(), pdfjsAssets()],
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
