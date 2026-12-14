// Split action：主按钮执行默认“包含当前节点”，右侧下三角展开“不包含当前节点”的菜单。
// 会话树和 Chat Graph 共用，文本 / 紧凑图标两种形态都只组合现有 Button / IconButton / Menu。
import { useRef, useState, type ReactNode } from "react";
import { ChevronDown } from "../icons.tsx";
import { Button, IconButton } from "./controls.tsx";
import { Menu, anchorBelowEnd, type MenuAnchor, type MenuEntry } from "./Menu.tsx";

export interface SplitActionProps {
  /** 主按钮（包含当前节点）。 */
  label: string;
  tip: string;
  /** 下三角菜单 / “不包含”项的文案与提示。 */
  excludeLabel: string;
  excludeTip: string;
  menuLabel: string;
  onSelect(include: boolean): void;
  testId: string;
  disabled?: boolean;
  /**
   * 只禁用主按钮（"包含当前节点"）：菜单里的"不包含当前节点"仍然可用。
   * 例如这一轮还没有 AI 回复时，"包含本轮回复"的分叉没有意义，但"不包含"随时可以。
   */
  includeDisabled?: boolean;
  /** 紧凑形态用于会话树行：主按钮只显示图标。 */
  compact?: boolean;
  icon?: ReactNode;
  /** 菜单里"不包含当前节点"一项的图标；不给时用下拉箭头。 */
  excludeIcon?: ReactNode;
  size?: "sm" | "md";
  variant?: "primary" | "secondary" | "quiet";
}

export function SplitAction({
  label,
  tip,
  excludeLabel,
  excludeTip,
  menuLabel,
  onSelect,
  testId,
  disabled = false,
  includeDisabled = disabled,
  compact = false,
  icon,
  excludeIcon,
  size = "sm",
  variant = "secondary",
}: SplitActionProps) {
  const [anchor, setAnchor] = useState<MenuAnchor | null>(null);
  const caretRef = useRef<HTMLButtonElement>(null);
  const openMenu = () => {
    const button = caretRef.current;
    if (button === null) return;
    setAnchor(anchorBelowEnd(button));
  };
  const items: MenuEntry[] = [
    {
      id: "exclude",
      label: excludeLabel,
      note: excludeTip,
      icon: excludeIcon ?? <ChevronDown size={14} />,
      title: excludeTip,
      testId: `${testId}-exclude`,
      onSelect: () => onSelect(false),
    },
  ];
  return (
    <span
      className="ui-split-action"
      data-variant={compact ? "compact" : variant}
      data-disabled={disabled || undefined}
    >
      {compact ? (
        <IconButton
          size={size}
          label={label}
          tip={tip}
          testId={testId}
          disabled={includeDisabled}
          onClick={() => onSelect(true)}
        >
          {icon}
        </IconButton>
      ) : (
        <Button
          size={size}
          variant={variant}
          icon={icon}
          testId={testId}
          disabled={includeDisabled}
          title={tip}
          onClick={() => onSelect(true)}
        >
          {label}
        </Button>
      )}
      <IconButton
        ref={caretRef}
        size={size}
        label={excludeLabel}
        tip={excludeTip}
        testId={`${testId}-more`}
        disabled={disabled}
        expanded={anchor !== null}
        onClick={openMenu}
      >
        <ChevronDown size={12} />
      </IconButton>
      {anchor !== null && (
        <Menu
          anchor={anchor}
          label={menuLabel}
          testId={`${testId}-menu`}
          items={items}
          onClose={() => setAnchor(null)}
        />
      )}
    </span>
  );
}
