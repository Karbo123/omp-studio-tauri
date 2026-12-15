// 主题色相锚点：读取当前主题的 --accent 色相写到根元素的 --theme-hue，
// 标签（--tag-offset）和选择器头像（--tspi-hue）各自的哈希偏移在 CSS 里叠加到它上面，
// 得到与当前主题同色系的颜色。监听 data-theme / 系统深浅切换，切换主题时整体跟着变，不需要重新挂载组件。
import { onThemeChange } from "./theme-change.ts";

/** 从 #rgb / #rrggbb / rgb() / rgba() 里取色相（0..359）；灰色或认不出的格式返回 null。 */
export function colorHue(value: string): number | null {
  const text = value.trim();
  let red: number;
  let green: number;
  let blue: number;
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(text);
  if (hex) {
    let digits = hex[1] ?? "";
    if (digits.length === 3) {
      digits = [...digits].map((digit) => `${digit}${digit}`).join("");
    }
    red = parseInt(digits.slice(0, 2), 16);
    green = parseInt(digits.slice(2, 4), 16);
    blue = parseInt(digits.slice(4, 6), 16);
  } else {
    const rgb = /^rgba?\(\s*([0-9.]+)[,\s]+([0-9.]+)[,\s]+([0-9.]+)/i.exec(text);
    if (!rgb) return null;
    red = Number(rgb[1]);
    green = Number(rgb[2]);
    blue = Number(rgb[3]);
  }
  const r = red / 255;
  const g = green / 255;
  const b = blue / 255;
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const delta = max - min;
  if (delta < 1e-6) return null;
  let hue: number;
  if (max === r) hue = (g - b) / delta + (g < b ? 6 : 0);
  else if (max === g) hue = (b - r) / delta + 2;
  else hue = (r - g) / delta + 4;
  return Math.round(((hue * 60) % 360 + 360) % 360);
}

function syncThemeHue(): void {
  const root = document.documentElement;
  const accent = getComputedStyle(root).getPropertyValue("--accent").trim();
  const hue = colorHue(accent);
  if (hue !== null) root.style.setProperty("--theme-hue", String(hue));
}

let installed = false;

/** 启动时调用一次：把当前主题的强调色相写出来，并在主题变化时更新。 */
export function installThemeHue(): void {
  if (installed) return;
  installed = true;
  syncThemeHue();
  onThemeChange(syncThemeHue);
}
