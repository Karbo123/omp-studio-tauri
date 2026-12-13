// 浮动菜单的位置计算（Menu.tsx 用）。纯函数，不碰 DOM，便于单测。
//
// 右键菜单（flipY 为空）按“鼠标四角”依次尝试，优先级：
//   1. 右下（左上角贴鼠标）；2. 右上（左下角贴鼠标）；3. 左下；4. 左上。
// 有哪个方向能完整放下（含窗口边距）就用哪个；四个方向都放不下才限高滚动，
// 且选可用高度最大的那一侧——菜单本身的高度最大，允许出现滚动条。
// 按钮菜单（⋯、胶囊，带 flipY）保持原行为：按钮下方放不下就翻到按钮上方。
export const menuEdge = 8;
export const menuGap = 4;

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
  if (anchor.flipY === undefined) {
    const belowSpace = viewport.height - menuEdge - anchor.y;
    const aboveSpace = anchor.y - menuEdge;
    const fits = (left: number, top: number) =>
      left >= menuEdge &&
      top >= menuEdge &&
      left + width <= viewport.width - menuEdge &&
      top + height <= viewport.height - menuEdge;
    // 右下 → 右上 → 左下 → 左上。
    const corners: { left: number; top: number }[] = [
      { left: anchor.x, top: anchor.y },
      { left: anchor.x, top: anchor.y - height },
      { left: anchor.x - width, top: anchor.y },
      { left: anchor.x - width, top: anchor.y - height },
    ];
    for (const corner of corners) {
      if (fits(corner.left, corner.top)) return { left: corner.left, top: corner.top, maxHeight: undefined };
    }
    // 都放不下：选可用高度最大的方向，限高滚动（菜单高度优先）。
    const useLeft = anchor.x + width > viewport.width - menuEdge && anchor.x - width >= menuEdge;
    const left = Math.max(
      menuEdge,
      Math.min(useLeft ? anchor.x - width : anchor.x, Math.max(viewport.width - width - menuEdge, menuEdge)),
    );
    if (belowSpace >= aboveSpace) return { left, top: anchor.y, maxHeight: Math.max(belowSpace, 0) };
    return { left, top: anchor.y - Math.max(aboveSpace, 0), maxHeight: Math.max(aboveSpace, 0) };
  }

  const left = Math.max(
    menuEdge,
    Math.min(anchor.align === "end" ? anchor.x - width : anchor.x, viewport.width - width - menuEdge),
  );
  const below = viewport.height - menuEdge - anchor.y;
  if (height <= below) {
    return {
      left,
      top: Math.max(menuEdge, Math.min(anchor.y, viewport.height - height - menuEdge)),
      maxHeight: undefined,
    };
  }
  const above = anchor.flipY - menuEdge;
  if (height <= above) return { left, top: anchor.flipY - height, maxHeight: undefined };
  return above > below
    ? { left, top: menuEdge, maxHeight: above }
    : { left, top: anchor.y, maxHeight: below };
}
