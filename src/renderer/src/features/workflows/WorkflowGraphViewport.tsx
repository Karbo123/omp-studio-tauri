import "@xyflow/react/dist/style.css";
import {
  Background,
  BackgroundVariant,
  getViewportForBounds,
  ReactFlow,
  ReactFlowProvider,
  useReactFlow,
  useStore,
  type Edge,
  type Node,
  type ReactFlowProps,
  type Rect,
} from "@xyflow/react";
import { useCallback, useEffect, useLayoutEffect, type ReactNode } from "react";
import { useT } from "../../i18n/use-t.ts";
import { Button } from "../../ui/controls.tsx";
import {
  WORKFLOW_GRAPH_VIEWPORT_PADDING,
  type WorkflowGraphDirection,
  type WorkflowGraphViewportSize,
} from "../../../../shared/workflow-graph-layout.ts";

const padding = WORKFLOW_GRAPH_VIEWPORT_PADDING;
const readableZoom = 0.78;
const minZoom = 0.01;

type ViewportProps = {
  bounds: Rect;
  direction: WorkflowGraphDirection;
  legend?: ReactNode;
  onViewportSize?: ((size: WorkflowGraphViewportSize) => void) | undefined;
};

function GraphControls({ bounds, direction, legend, onViewportSize }: ViewportProps) {
  const t = useT();
  const width = useStore((state) => state.width);
  const height = useStore((state) => state.height);
  const ready = useStore((state) => state.panZoom !== null);
  const { setViewport } = useReactFlow();
  const { x, y, width: graphWidth, height: graphHeight } = bounds;

  useEffect(() => {
    if (width > 0 && height > 0) onViewportSize?.({ width, height });
  }, [height, onViewportSize, width]);

  const fit = useCallback(
    (overview: boolean) => {
      if (!ready || width <= 2 * padding || height <= 2 * padding) return;
      const viewport = getViewportForBounds(
        { x, y, width: graphWidth, height: graphHeight },
        width,
        height,
        minZoom,
        1,
        `${padding}px`,
      );
      if (!overview && viewport.zoom < readableZoom) {
        // Vertical graphs may be taller than the panel: start readable and at
        // the top, but never wider than the panel (horizontal clipping is
        // disorienting). Horizontal graphs must show their full width; the fit
        // button still uses the same full-graph viewport.
        if (direction === "vertical" && graphWidth > 0) {
          const zoom = Math.min(readableZoom, Math.max(minZoom, (width - 2 * padding) / graphWidth));
          viewport.zoom = zoom;
          viewport.x = (width - graphWidth * zoom) / 2 - x * zoom;
          viewport.y = padding - y * zoom;
        }
      }
      void setViewport(viewport);
    },
    [direction, graphHeight, graphWidth, height, ready, setViewport, width, x, y],
  );

  useLayoutEffect(() => {
    const frame = requestAnimationFrame(() => fit(false));
    return () => cancelAnimationFrame(frame);
  }, [fit]);

  return (
    <div className="workflows-graph-tools">
      {legend}
      <Button size="sm" testId="workflows-graph-fit" onClick={() => fit(true)}>
        {t("workflows.graphFit")}
      </Button>
    </div>
  );
}

export function WorkflowGraphViewport<N extends Node, E extends Edge>({
  bounds,
  direction,
  legend,
  note,
  onViewportSize,
  ...flow
}: ViewportProps &
  Pick<ReactFlowProps<N, E>, "nodes" | "edges" | "nodeTypes" | "edgeTypes" | "onNodeClick" | "onPaneClick"> & {
    note?: ReactNode;
  }) {
  return (
    <ReactFlowProvider>
      <div className="workflows-graph-content">
        <div className="workflows-graph" data-testid="workflows-graph" data-direction={direction}>
          <ReactFlow<N, E>
            {...flow}
            minZoom={minZoom}
            maxZoom={1.6}
            panOnScroll
            nodesDraggable={false}
            nodesConnectable={false}
            autoPanOnNodeFocus={false}
            proOptions={{ hideAttribution: true }}
            data-clip="pannable-workflow-graph"
          >
            <Background variant={BackgroundVariant.Dots} gap={18} size={1} color="var(--border)" />
          </ReactFlow>
        </div>
        <GraphControls bounds={bounds} direction={direction} legend={legend} onViewportSize={onViewportSize} />
        {note}
      </div>
    </ReactFlowProvider>
  );
}
