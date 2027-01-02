// 模型品牌小图标：模型胶囊 / 模型选择器 / 自定义 provider 模型表共用。
// 解析规则见 ProviderLogo.tsx 的 modelBrandLogo：模型 id → 模型显示名 → provider id → 名字首字母方块兜底。
import type { CSSProperties } from "react";
import { monogram } from "./monogram.ts";
import { modelBrandLogo, ProviderLogo } from "./ProviderLogo.tsx";
import "./model-brand.css";

export function ModelBrandLogo({
  providerId,
  modelId,
  name,
  size = 14,
  className,
  testId,
}: {
  providerId: string;
  modelId: string;
  /** 用于按显示名认品牌和首字母兜底；空时回落到 modelId。 */
  name: string;
  size?: number;
  className?: string;
  testId?: string;
}) {
  const brandLogo = modelBrandLogo(providerId, modelId, name);
  const label = name.trim() || modelId;
  const classes = ["model-brand"];
  if (className) classes.push(className);
  if (brandLogo === undefined) classes.push("model-brand-fallback");
  return (
    <span
      className={classes.join(" ")}
      style={{ "--model-brand-size": `${size}px` } as CSSProperties}
      data-testid={testId}
      data-brand={brandLogo ?? "fallback"}
      aria-hidden="true"
    >
      {brandLogo === undefined ? (
        monogram(label)
      ) : (
        <ProviderLogo id={providerId} name={label} logo={brandLogo} />
      )}
    </span>
  );
}
