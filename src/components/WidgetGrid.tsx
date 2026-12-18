import {
  ArrowDown,
  ArrowUp,
  Check,
  GripVertical,
  Minus,
  Plus,
  RotateCcw,
} from "lucide-react";
import { useState, type ReactNode } from "react";

import {
  ALL_CALC_WIDGETS,
  WIDGET_PRESETS,
  colSpanClass,
  type CalcWidgetId,
  type PersistedWidgetLayout,
  type WidgetPresetId,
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
      widgets: layout.widgets.map((w) => (w.id === id ? { ...w, span } : w)),
    });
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
            <strong>Customize Widgets:</strong> drag cards to reorder, pick{" "}
            <span className="mi2-mono">S / M / L / Full</span> width, or toggle widgets from the
            dock below. Your layout saves automatically.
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

      <div className="grid grid-cols-12 items-start gap-4">
        {layout.widgets.map((slot, index) => {
          const meta = ALL_CALC_WIDGETS.find((w) => w.id === slot.id);
          const isDropTarget = editMode && dropTargetId === slot.id && draggingId !== slot.id;
          return (
            <section
              key={slot.id}
              data-testid={`calc-widget-${slot.id}`}
              aria-label={meta?.label ?? slot.id}
              draggable={editMode}
              onDragStart={(e) => {
                if (!editMode) return;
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
              className={`${colSpanClass(slot.span)} relative ${
                editMode ? "mi2-widget-editing" : ""
              } ${isDropTarget ? "mi2-widget-drop-target" : ""} ${
                draggingId === slot.id ? "opacity-60" : ""
              }`}
            >
              <div className="mi2-widget-frame mi2-card overflow-hidden">
                {editMode && (
                  <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--mi2-gold-border)]/45 bg-[var(--mi2-bg)]/85 px-3 py-1.5 text-[11px]">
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

                {renderWidget(slot.id)}
              </div>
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
