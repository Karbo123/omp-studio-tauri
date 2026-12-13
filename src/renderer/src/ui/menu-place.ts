// 浮动菜单的位置计算（Menu.tsx 用）。纯函数，不碰 DOM，便于单测。
// 右键菜单（flipY 为空）以鼠标为准：左上角贴鼠标，下方放不下就限高自己滚；
// 只有鼠标贴近窗口底部（下方连 pointMinHeight 都放不下）才翻到鼠标上方，底边贴鼠标——和 Windows 右键菜单一致。
// 按钮菜单（⋯、胶囊，带 flipY）保持原行为：按钮下方放不下就翻到按钮上方。
export const menuEdge = 8;
export const menuGap = 4;

/** 右键菜单下方至少能放下这么高才就地展开；比这还矮就翻到鼠标上方。约 3 个菜单项。 */
const pointMinHeight = 120;

export interface MenuAnchor {
  x: number;
  y: number;
  /** "end"：x 是菜单的右缘（触发器在窗口右侧时向左展开）。默认 x 是左缘。 */
  align?: "start" | "end";
  /** 下方放不下时菜单底边贴到这里（触发器上沿）；没有就贴到 y（右键位置）。 */
  flipY?: number;
}

export interface MenuPlacement {
  left: number;
  top: number;
  maxHeight: number | undefined;
}

export function placeMenu(
  anchor: MenuAnchor,
  width: number,
  height: number,
  viewport: { width: number; height: number },
): MenuPlacement {
  const left = Math.max(
    menuEdge,
    Math.min(
      anchor.align === "end" ? anchor.x - width : anchor.x,
      viewport.width - width - menuEdge,
    ),
  );
  const below = viewport.height - menuEdge - anchor.y;
  if (anchor.flipY === undefined) {
    if (height <= below) return { left, top: anchor.y, maxHeight: undefined };
    if (below >= pointMinHeight) return { left, top: anchor.y, maxHeight: below };
    const above = anchor.y - menuEdge;
    if (above >= height) return { left, top: anchor.y - height, maxHeight: undefined };
    return { left, top: menuEdge, maxHeight: Math.max(viewport.height - 2 * menuEdge, 0) };
  }
  if (height <= below) {
    return { left, top: Math.max(menuEdge, Math.min(anchor.y, viewport.height - height - menuEdge)), maxHeight: undefined };
  }
  const above = anchor.flipY - menuEdge;
  if (height <= above) return { left, top: anchor.flipY - height, maxHeight: undefined };
  return above > below
    ? { left, top: menuEdge, maxHeight: above }
    : { left, top: anchor.y, maxHeight: below };
}
