import {
  ArrowDown,
  ArrowUp,
  Check,
  GripVertical,
  Minus,
  Plus,
  RotateCcw,
} from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";

import {
  ALL_CALC_WIDGETS,
  WIDGET_HEIGHT_MAX,
  WIDGET_HEIGHT_MIN,
  WIDGET_PRESETS,
  WIDGET_SPAN_MAX,
  WIDGET_SPAN_MIN,
  clampWidgetHeight,
  clampWidgetSpan,
  colSpanClass,
  type CalcWidgetId,
  type PersistedWidgetLayout,
  type WidgetPresetId,
  type WidgetSlotConfig,
  type WidgetSpan,
} from "../lib/widgetLayout";

export interface WidgetGridProps {
  layout: PersistedWidgetLayout;
  editMode: boolean;
  onChangeLayout: (next: PersistedWidgetLayout) => void;
  onDoneEdit: () => void;
  renderWidget: (id: CalcWidgetId) => ReactNode;
}

const SPAN_CHOICES: Array<{ span: WidgetSpan; label: string }> = [
  { span: 5, label: "S" },
  { span: 6, label: "M" },
  { span: 7, label: "L" },
  { span: 12, label: "Full" },
];

const PRESET_CHOICES: Array<{ id: Exclude<WidgetPresetId, "custom">; label: string }> = [
  { id: "companion", label: "Companion" },
  { id: "osrsSplit", label: "Table + Chain" },
  { id: "tableOnly", label: "Full Table" },
  { id: "afkFocus", label: "AFK Focus" },
  { id: "studio", label: "Full Studio" },
];

export function WidgetGrid({
  layout,
  editMode,
  onChangeLayout,
  onDoneEdit,
  renderWidget,
}: WidgetGridProps) {
  const [draggingId, setDraggingId] = useState<CalcWidgetId | null>(null);
  const [dropTargetId, setDropTargetId] = useState<CalcWidgetId | null>(null);
  const [resizingState, setResizingState] = useState<{
    id: CalcWidgetId;
    mode: "width" | "height" | "both";
    span: WidgetSpan;
    heightPx?: number;
  } | null>(null);
  const gridRef = useRef<HTMLDivElement | null>(null);
  const layoutRef = useRef(layout);
  layoutRef.current = layout;

  const activeIds = new Set(layout.widgets.map((w) => w.id));

  const moveWidget = (fromId: CalcWidgetId, toId: CalcWidgetId) => {
    if (fromId === toId) return;
    const list = [...layout.widgets];
    const fromIdx = list.findIndex((w) => w.id === fromId);
    const toIdx = list.findIndex((w) => w.id === toId);
    if (fromIdx < 0 || toIdx < 0) return;
    const [moved] = list.splice(fromIdx, 1);
    list.splice(toIdx, 0, moved);
    onChangeLayout({ preset: "custom", widgets: list });
  };

  const nudgeWidget = (id: CalcWidgetId, delta: -1 | 1) => {
    const list = [...layout.widgets];
    const idx = list.findIndex((w) => w.id === id);
    const nextIdx = idx + delta;
    if (idx < 0 || nextIdx < 0 || nextIdx >= list.length) return;
    const [moved] = list.splice(idx, 1);
    list.splice(nextIdx, 0, moved);
    onChangeLayout({ preset: "custom", widgets: list });
  };

  const setWidgetSpan = (id: CalcWidgetId, span: WidgetSpan) => {
    onChangeLayout({
      preset: "custom",
      widgets: layoutRef.current.widgets.map((w) => (w.id === id ? { ...w, span } : w)),
    });
  };

  const updateWidgetSize = (
    id: CalcWidgetId,
    patch: Partial<Pick<WidgetSlotConfig, "span" | "heightPx">>,
  ) => {
    onChangeLayout({
      preset: "custom",
      widgets: layoutRef.current.widgets.map((w) => {
        if (w.id !== id) return w;
        const next: WidgetSlotConfig = { ...w, ...patch };
        if (next.heightPx === undefined) {
          delete next.heightPx;
        }
        return next;
      }),
    });
  };

  const activeDragCleanupRef = useRef<(() => void) | null>(null);
  useEffect(() => () => {
    activeDragCleanupRef.current?.();
  }, []);

  useEffect(() => {
    if (!editMode) {
      setDraggingId(null);
      setDropTargetId(null);
    }
  }, [editMode]);

  const startWidgetResize = (
    e: React.PointerEvent<HTMLElement>,
    slot: WidgetSlotConfig,
    mode: "width" | "height" | "both",
  ) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    activeDragCleanupRef.current?.();

    const handleEl = e.currentTarget;
    const pointerId = e.pointerId;
    try {
      handleEl.setPointerCapture?.(pointerId);
    } catch {
      // ignore unsupported synthetic pointer capture
    }

    const sectionEl = handleEl.closest("section");
    const gridWidth = gridRef.current?.getBoundingClientRect().width || 1200;
    const colWidth = Math.max(gridWidth / 12, 40);
    const startX = e.clientX;
    const startY = e.clientY;
    const startSpan = slot.span;
    const startHeight =
      slot.heightPx ?? Math.round(sectionEl?.getBoundingClientRect().height || 420);

    let lastSpan: WidgetSpan = startSpan;
    let lastHeight: number | undefined = slot.heightPx;
    let rafId: number | null = null;
    let finished = false;

    setResizingState({ id: slot.id, mode, span: startSpan, heightPx: lastHeight });
    document.body.style.cursor =
      mode === "width" ? "ew-resize" : mode === "height" ? "ns-resize" : "nwse-resize";
    document.body.style.userSelect = "none";

    const flushPreview = () => {
      rafId = null;
      if (finished) return;
      setResizingState({ id: slot.id, mode, span: lastSpan, heightPx: lastHeight });
    };

    const onMove = (ev: PointerEvent) => {
      let nextSpan = lastSpan;
      let nextHeight = lastHeight;
      if (mode === "width" || mode === "both") {
        const deltaCols = Math.round((ev.clientX - startX) / colWidth);
        nextSpan = clampWidgetSpan(startSpan + deltaCols);
      }
      if (mode === "height" || mode === "both") {
        nextHeight = clampWidgetHeight(startHeight + (ev.clientY - startY));
      }
      if (nextSpan !== lastSpan || nextHeight !== lastHeight) {
        lastSpan = nextSpan;
        lastHeight = nextHeight;
        if (rafId === null) {
          if (typeof window.requestAnimationFrame === "function") {
            rafId = window.requestAnimationFrame(flushPreview);
          } else {
            flushPreview();
          }
        }
      }
    };

    const finish = (commit: boolean) => {
      if (finished) return;
      finished = true;
      activeDragCleanupRef.current = null;
      if (rafId !== null) {
        window.cancelAnimationFrame?.(rafId);
        rafId = null;
      }
      try {
        if (handleEl.hasPointerCapture?.(pointerId)) {
          handleEl.releasePointerCapture?.(pointerId);
        }
      } catch {
        // ignore
      }
      setResizingState(null);
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      window.removeEventListener("blur", onUp);
      if (commit && (lastSpan !== startSpan || lastHeight !== slot.heightPx)) {
        updateWidgetSize(slot.id, {
          ...(mode === "width" || mode === "both" ? { span: lastSpan } : {}),
          ...(mode === "height" || mode === "both" ? { heightPx: lastHeight } : {}),
        });
      }
    };

    const onUp = () => finish(true);
    activeDragCleanupRef.current = () => finish(false);

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    window.addEventListener("blur", onUp);
  };

  const hideWidget = (id: CalcWidgetId) => {
    if (layout.widgets.length <= 1) return;
    onChangeLayout({
      preset: "custom",
      widgets: layout.widgets.filter((w) => w.id !== id),
    });
  };

  const toggleWidgetInDock = (id: CalcWidgetId) => {
    if (activeIds.has(id)) {
      hideWidget(id);
    } else {
      const meta = ALL_CALC_WIDGETS.find((w) => w.id === id);
      onChangeLayout({
        preset: "custom",
        widgets: [...layout.widgets, { id, span: meta?.defaultSpan ?? 6 }],
      });
    }
  };

  const applyPreset = (preset: Exclude<WidgetPresetId, "custom">) => {
    onChangeLayout({
      preset,
      widgets: WIDGET_PRESETS[preset].map((w) => ({ ...w })),
    });
  };

  return (
    <div className={editMode ? "pb-24" : ""}>
      {editMode && (
        <div
          role="status"
          className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-3.5 py-2 text-xs text-[#f5d388]"
        >
          <span>
            <strong>Customize Widgets:</strong> drag cards to reorder, drag any card&apos;s right,
            bottom, or corner edge to resize (<span className="mi2-mono">3–12 cols</span> &amp;
            custom height; double-click edge to reset), or toggle widgets from the dock below.
          </span>
          <button
            type="button"
            onClick={onDoneEdit}
            className="mi2-btn-gold inline-flex items-center gap-1 rounded-lg px-2.5 py-1 text-xs font-semibold"
          >
            <Check className="h-3.5 w-3.5" aria-hidden="true" />
            Done
          </button>
        </div>
      )}

      <div ref={gridRef} className="grid grid-cols-12 items-start gap-4">
        {layout.widgets.map((slot, index) => {
          const meta = ALL_CALC_WIDGETS.find((w) => w.id === slot.id);
          const isDropTarget = editMode && dropTargetId === slot.id && draggingId !== slot.id;
          const isResizing = resizingState?.id === slot.id;
          const displaySpan = isResizing && resizingState ? resizingState.span : slot.span;
          const displayHeightPx = isResizing && resizingState ? resizingState.heightPx : slot.heightPx;
          return (
            <section
              key={slot.id}
              data-testid={`calc-widget-${slot.id}`}
              aria-label={meta?.label ?? slot.id}
              draggable={editMode && !resizingState}
              onDragStart={(e) => {
                if (!editMode || resizingState) {
                  e.preventDefault();
                  return;
                }
                setDraggingId(slot.id);
                e.dataTransfer.effectAllowed = "move";
                e.dataTransfer.setData("text/plain", slot.id);
              }}
              onDragOver={(e) => {
                if (!editMode || !draggingId) return;
                e.preventDefault();
                e.dataTransfer.dropEffect = "move";
                if (dropTargetId !== slot.id) setDropTargetId(slot.id);
              }}
              onDragLeave={() => {
                if (dropTargetId === slot.id) setDropTargetId(null);
              }}
              onDrop={(e) => {
                if (!editMode) return;
                e.preventDefault();
                const source = (draggingId ?? e.dataTransfer.getData("text/plain")) as CalcWidgetId;
                if (source && source !== slot.id) {
                  moveWidget(source, slot.id);
                }
                setDraggingId(null);
                setDropTargetId(null);
              }}
              onDragEnd={() => {
                setDraggingId(null);
                setDropTargetId(null);
              }}
              className={`${colSpanClass(displaySpan)} group/widget relative ${
                editMode ? "mi2-widget-editing" : ""
              } ${isDropTarget ? "mi2-widget-drop-target" : ""} ${
                isResizing ? "mi2-widget-resizing" : ""
              } ${draggingId === slot.id ? "opacity-60" : ""}`}
            >
              <div
                className="mi2-widget-frame mi2-widget-container mi2-card flex flex-col"
                style={displayHeightPx ? { height: `${displayHeightPx}px` } : undefined}
              >
                {editMode && (
                  <div className="flex flex-wrap items-center justify-between gap-2 rounded-t-[5px] border-b border-[var(--mi2-gold-border)]/45 bg-[var(--mi2-bg)]/85 px-3 py-1.5 text-[11px]">
                    <div className="flex items-center gap-1.5 font-semibold text-[#f5d388]">
                      <GripVertical className="h-3.5 w-3.5 opacity-80" aria-hidden="true" />
                      <span>{meta?.label ?? slot.id}</span>
                    </div>

                    <div className="flex items-center gap-1.5">
                      <div className="inline-flex items-center rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] p-0.5">
                        <button
                          type="button"
                          disabled={index === 0}
                          onClick={() => nudgeWidget(slot.id, -1)}
                          aria-label={`Move ${meta?.label ?? slot.id} earlier`}
                          className="rounded p-0.5 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)] disabled:opacity-30"
                        >
                          <ArrowUp className="h-3 w-3" aria-hidden="true" />
                        </button>
                        <button
                          type="button"
                          disabled={index === layout.widgets.length - 1}
                          onClick={() => nudgeWidget(slot.id, 1)}
                          aria-label={`Move ${meta?.label ?? slot.id} later`}
                          className="rounded p-0.5 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)] disabled:opacity-30"
                        >
                          <ArrowDown className="h-3 w-3" aria-hidden="true" />
                        </button>
                      </div>

                      <div
                        role="group"
                        aria-label={`Width for ${meta?.label ?? slot.id}`}
                        className="inline-flex items-center rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] p-0.5"
                      >
                        {SPAN_CHOICES.map((choice) => (
                          <button
                            key={choice.span}
                            type="button"
                            aria-pressed={slot.span === choice.span}
                            onClick={() => setWidgetSpan(slot.id, choice.span)}
                            className={`rounded px-1.5 py-0.5 text-[10px] font-semibold ${
                              slot.span === choice.span
                                ? "bg-[var(--mi2-gold)] text-[#16120b]"
                                : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                            }`}
                          >
                            {choice.label}
                          </button>
                        ))}
                      </div>

                      {slot.heightPx !== undefined && (
                        <button
                          type="button"
                          onClick={() => updateWidgetSize(slot.id, { heightPx: undefined })}
                          title="Reset widget height to automatic"
                          className="mi2-mono rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-1.5 py-0.5 text-[10px] text-[var(--mi2-text-muted)] hover:border-[var(--mi2-gold-border)] hover:text-[var(--mi2-text)]"
                        >
                          {slot.heightPx}px ×
                        </button>
                      )}

                      <button
                        type="button"
                        disabled={layout.widgets.length <= 1}
                        onClick={() => hideWidget(slot.id)}
                        aria-label={`Hide ${meta?.label ?? slot.id}`}
                        title={
                          layout.widgets.length <= 1
                            ? "Keep at least one widget visible"
                            : `Hide ${meta?.label ?? slot.id}`
                        }
                        className="inline-flex h-5 w-5 items-center justify-center rounded-full border border-[var(--mi2-crimson)]/45 bg-[var(--mi2-crimson-soft)] text-[var(--mi2-crimson)] hover:brightness-110 disabled:opacity-30"
                      >
                        <Minus className="h-3 w-3" aria-hidden="true" />
                      </button>
                    </div>
                  </div>
                )}

                <div
                  className={
                    displayHeightPx
                      ? `min-h-0 flex-1 overflow-auto ${editMode ? "rounded-b-[5px]" : "rounded-[5px]"}`
                      : ""
                  }
                >
                  {renderWidget(slot.id)}
                </div>
              </div>

              {/* Right-edge horizontal drag handle (3..12 grid columns) */}
              <div
                role="separator"
                tabIndex={0}
                aria-orientation="vertical"
                aria-label={`Resize ${meta?.label ?? slot.id} width`}
                aria-valuemin={WIDGET_SPAN_MIN}
                aria-valuemax={WIDGET_SPAN_MAX}
                aria-valuenow={slot.span}
                title="Drag to resize width (double-click to reset)"
                onPointerDown={(e) => startWidgetResize(e, slot, "width")}
                onDoubleClick={(e) => {
                  e.stopPropagation();
                  updateWidgetSize(slot.id, { span: meta?.defaultSpan ?? 6 });
                }}
                onKeyDown={(e) => {
                  if (e.key === "ArrowLeft") {
                    e.preventDefault();
                    setWidgetSpan(slot.id, clampWidgetSpan(slot.span - 1));
                  } else if (e.key === "ArrowRight") {
                    e.preventDefault();
                    setWidgetSpan(slot.id, clampWidgetSpan(slot.span + 1));
                  } else if (e.key === "0") {
                    e.preventDefault();
                    setWidgetSpan(slot.id, meta?.defaultSpan ?? 6);
                  }
                }}
                className="group/handle absolute inset-y-3 -right-1.5 z-20 hidden w-3 cursor-ew-resize items-center justify-center select-none xl:flex"
              >
                <span
                  aria-hidden="true"
                  className={`h-10 w-1 rounded-full transition-all ${
                    isResizing
                      ? "h-16 bg-[var(--mi2-gold)] opacity-100"
                      : editMode
                        ? "bg-[var(--mi2-gold)]/55 opacity-90 hover:bg-[var(--mi2-gold)]"
                        : "bg-[var(--mi2-gold)]/55 opacity-0 group-hover/widget:opacity-75 hover:!opacity-100"
                  } group-focus-visible/handle:opacity-100 group-focus-visible/handle:bg-[var(--mi2-gold)]`}
                />
              </div>

              {/* Bottom-edge vertical drag handle (custom card height) */}
              <div
                role="separator"
                tabIndex={0}
                aria-orientation="horizontal"
                aria-label={`Resize ${meta?.label ?? slot.id} height`}
                aria-valuemin={WIDGET_HEIGHT_MIN}
                aria-valuemax={WIDGET_HEIGHT_MAX}
                aria-valuenow={slot.heightPx}
                aria-valuetext={slot.heightPx !== undefined ? `${slot.heightPx}px` : "Auto"}
                title="Drag to resize height (double-click to reset to auto)"
                onPointerDown={(e) => startWidgetResize(e, slot, "height")}
                onDoubleClick={(e) => {
                  e.stopPropagation();
                  updateWidgetSize(slot.id, { heightPx: undefined });
                }}
                onKeyDown={(e) => {
                  if (e.key === "ArrowUp") {
                    e.preventDefault();
                    updateWidgetSize(slot.id, {
                      heightPx: clampWidgetHeight((slot.heightPx ?? 480) - 40),
                    });
                  } else if (e.key === "ArrowDown") {
                    e.preventDefault();
                    updateWidgetSize(slot.id, {
                      heightPx: clampWidgetHeight((slot.heightPx ?? 480) + 40),
                    });
                  } else if (e.key === "0") {
                    e.preventDefault();
                    updateWidgetSize(slot.id, { heightPx: undefined });
                  }
                }}
                className="group/handle absolute inset-x-4 -bottom-1.5 z-20 flex h-3 cursor-ns-resize items-center justify-center select-none"
              >
                <span
                  aria-hidden="true"
                  className={`h-1 w-10 rounded-full transition-all ${
                    isResizing
                      ? "w-16 bg-[var(--mi2-gold)] opacity-100"
                      : editMode
                        ? "bg-[var(--mi2-gold)]/55 opacity-90 hover:bg-[var(--mi2-gold)]"
                        : "bg-[var(--mi2-gold)]/55 opacity-0 group-hover/widget:opacity-75 hover:!opacity-100"
                  } group-focus-visible/handle:opacity-100 group-focus-visible/handle:bg-[var(--mi2-gold)]`}
                />
              </div>

              {/* Bottom-right corner grip (diagonal width + height resize) */}
              <div
                aria-hidden="true"
                title="Drag corner to resize width & height (double-click to reset)"
                onPointerDown={(e) => startWidgetResize(e, slot, "both")}
                onDoubleClick={(e) => {
                  e.stopPropagation();
                  updateWidgetSize(slot.id, {
                    span: meta?.defaultSpan ?? 6,
                    heightPx: undefined,
                  });
                }}
                className={`absolute -right-1 -bottom-1 z-30 h-4 w-4 cursor-nwse-resize rounded-br-[14px] transition-opacity select-none ${
                  isResizing || editMode
                    ? "opacity-100"
                    : "opacity-0 group-hover/widget:opacity-85 hover:!opacity-100"
                }`}
              >
                <svg
                  viewBox="0 0 12 12"
                  className="h-3.5 w-3.5 text-[var(--mi2-gold)]"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.6"
                  strokeLinecap="round"
                >
                  <path d="M9.5 3.5L3.5 9.5M9.5 7L7 9.5" />
                </svg>
              </div>

              {/* Live resize dimension pill */}
              {isResizing && resizingState && (
                <div
                  role="status"
                  className="mi2-mono pointer-events-none absolute right-2.5 bottom-2.5 z-30 rounded-md border border-[var(--mi2-gold-border)] bg-[#14171f]/95 px-2 py-0.5 text-[10.5px] font-semibold text-[#f5d388] shadow-lg"
                >
                  {resizingState.span}/12 cols
                  {resizingState.heightPx ? ` · ${resizingState.heightPx}px` : ""}
                </div>
              )}
            </section>
          );
        })}
      </div>

      {/* Apple-style Floating Bottom Widget Dock */}
      {editMode && (
        <div
          role="region"
          aria-label="Widget dock"
          className="mi2-popover mi2-pop-in fixed bottom-4 left-1/2 z-40 flex max-w-[calc(100vw-2rem)] -translate-x-1/2 flex-wrap items-center justify-center gap-2 px-3.5 py-2.5 text-xs"
        >
          <span className="text-[10.5px] font-semibold tracking-wider text-[var(--mi2-text-dim)] uppercase">
            Widgets
          </span>

          <div className="flex flex-wrap items-center gap-1.5">
            {ALL_CALC_WIDGETS.map((w) => {
              const shown = activeIds.has(w.id);
              return (
                <button
                  key={w.id}
                  type="button"
                  aria-pressed={shown}
                  onClick={() => toggleWidgetInDock(w.id)}
                  title={w.description}
                  className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 text-[11px] font-medium transition ${
                    shown
                      ? "border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                      : "border-[var(--mi2-border)] bg-[var(--mi2-surface)] text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                  }`}
                >
                  {shown ? (
                    <Check className="h-3 w-3" aria-hidden="true" />
                  ) : (
                    <Plus className="h-3 w-3" aria-hidden="true" />
                  )}
                  <span>{w.label}</span>
                </button>
              );
            })}
          </div>

          <span className="hidden h-4 w-px bg-[var(--mi2-border-strong)] sm:inline-block" />

          <div className="flex flex-wrap items-center gap-1">
            {PRESET_CHOICES.map((p) => (
              <button
                key={p.id}
                type="button"
                onClick={() => applyPreset(p.id)}
                className={`rounded-md px-2 py-1 text-[10.5px] font-medium ${
                  layout.preset === p.id
                    ? "bg-[var(--mi2-surface-hover)] text-[var(--mi2-text)]"
                    : "text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
                }`}
              >
                {p.label}
              </button>
            ))}
            <button
              type="button"
              onClick={() => applyPreset("osrsSplit")}
              aria-label="Reset widget layout"
              title="Reset to default layout"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-1 text-[10.5px] text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
            >
              <RotateCcw className="h-3 w-3" aria-hidden="true" />
              Reset
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
