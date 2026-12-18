import { Clock, Plus, Trash2, X } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";

import type { AfkSchedule } from "../lib/types";

export interface AfkScheduleModalProps {
  open: boolean;
  schedule: AfkSchedule;
  offlineCapHours: number | null | undefined;
  onClose: () => void;
  onApply: (schedule: AfkSchedule, offlineCapHours: number | null) => Promise<void> | void;
}

type ScheduleMode = "continuous" | "single" | "repeating";

const SINGLE_PRESETS = [
  { label: "8h", hours: 8 },
  { label: "12h", hours: 12 },
  { label: "24h (1×/day)", hours: 24 },
];

const REPEATING_PRESETS = [
  { label: "6h · 6h · 12h", blocks: [6, 6, 12] },
  { label: "8h · 8h · 8h", blocks: [8, 8, 8] },
  { label: "4h · 4h · 4h · 12h", blocks: [4, 4, 4, 12] },
  { label: "10h · 14h", blocks: [10, 14] },
];

function deriveDraftState(schedule: AfkSchedule, offlineCapHours: number | null | undefined) {
  let mode: ScheduleMode = "continuous";
  let singleHours = "24";
  let blocks = ["6", "6", "12"];
  let capValue = offlineCapHours ?? null;

  if (schedule !== "Continuous") {
    if ("SingleWindow" in schedule) {
      mode = "single";
      singleHours = String(schedule.SingleWindow.hours);
      if (schedule.SingleWindow.offline_cap_hours != null) {
        capValue = schedule.SingleWindow.offline_cap_hours;
      }
    } else if ("Repeating" in schedule) {
      mode = "repeating";
      blocks =
        schedule.Repeating.length > 0
          ? schedule.Repeating.map((h) => String(h))
          : ["6", "6", "12"];
    }
  }

  return {
    mode,
    singleHours,
    blocks,
    capEnabled: capValue != null && Number.isFinite(capValue) && capValue > 0,
    capHours: capValue != null && Number.isFinite(capValue) && capValue > 0 ? String(capValue) : "24",
  };
}

export function AfkScheduleModal({
  open,
  schedule,
  offlineCapHours,
  onClose,
  onApply,
}: AfkScheduleModalProps) {
  const titleId = useId();
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const isMountedRef = useRef(true);
  const requestSeqRef = useRef(0);
  const pressedOutsideRef = useRef(false);
  const prevOpenRef = useRef(false);
  const scheduleRef = useRef(schedule);
  const offlineCapHoursRef = useRef(offlineCapHours);
  scheduleRef.current = schedule;
  offlineCapHoursRef.current = offlineCapHours;

  const initial = deriveDraftState(schedule, offlineCapHours);
  const [mode, setMode] = useState<ScheduleMode>(initial.mode);
  const [singleHours, setSingleHours] = useState(initial.singleHours);
  const [blocks, setBlocks] = useState<string[]>(initial.blocks);
  const [capEnabled, setCapEnabled] = useState(initial.capEnabled);
  const [capHours, setCapHours] = useState(initial.capHours);
  const [validationError, setValidationError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  // StrictMode hygiene: explicitly set isMountedRef.current = true on mount/remount.
  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      requestSeqRef.current += 1;
    };
  }, []);

  // Synchronize native <dialog> top-layer state & enforce <dialog> close cleanup hygiene.
  useEffect(() => {
    const dialog = dialogRef.current;
    const wasOpen = prevOpenRef.current;
    prevOpenRef.current = open;
    if (open) {
      if (!wasOpen) {
        const next = deriveDraftState(scheduleRef.current, offlineCapHoursRef.current);
        setMode(next.mode);
        setSingleHours(next.singleHours);
        setBlocks(next.blocks);
        setCapEnabled(next.capEnabled);
        setCapHours(next.capHours);
        setValidationError(null);
        setSubmitting(false);
      }

      if (dialog && !dialog.open) {
        dialog.showModal();
      }
    } else {
      // Increment sequence ref & clear submitting/error state whenever `open` transitions to false.
      requestSeqRef.current += 1;
      setSubmitting(false);
      setValidationError(null);
      if (dialog && dialog.open) {
        dialog.close();
      }
    }
  }, [open]);

  // Light-dismiss fallback for engines without HTMLDialogElement `closedBy` support.
  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if ("closedBy" in HTMLDialogElement.prototype) return;

    const isOutside = (e: PointerEvent) => {
      const rect = dialog.getBoundingClientRect();
      return (
        e.clientX < rect.left ||
        e.clientX > rect.right ||
        e.clientY < rect.top ||
        e.clientY > rect.bottom
      );
    };

    const onPointerDown = (e: PointerEvent) => {
      pressedOutsideRef.current = isOutside(e);
    };
    const onPointerUp = (e: PointerEvent) => {
      if (pressedOutsideRef.current && isOutside(e)) {
        dialog.close();
      }
      pressedOutsideRef.current = false;
    };

    dialog.addEventListener("pointerdown", onPointerDown);
    dialog.addEventListener("pointerup", onPointerUp);
    return () => {
      dialog.removeEventListener("pointerdown", onPointerDown);
      dialog.removeEventListener("pointerup", onPointerUp);
    };
  }, []);

  const handleRequestClose = () => {
    requestSeqRef.current += 1;
    setSubmitting(false);
    setValidationError(null);
    onClose();
  };

  const handleNativeClose = () => {
    const dialog = dialogRef.current;
    if (dialog) {
      dialog.returnValue = "";
    }
    requestSeqRef.current += 1;
    setSubmitting(false);
    setValidationError(null);
    if (open) {
      onClose();
    }
  };

  const rawCycleTotalHours = blocks.reduce((acc, raw) => {
    const parsed = Number(raw);
    return Number.isFinite(parsed) && parsed > 0 ? acc + parsed : acc;
  }, 0);
  const cycleTotalHours = Number(rawCycleTotalHours.toFixed(2));

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (submitting) return;
    setValidationError(null);

    let parsedCap: number | null = null;
    if (capEnabled) {
      const cap = Number(capHours);
      if (!Number.isFinite(cap) || cap <= 0) {
        setValidationError("Offline progress cap must be a positive number of hours.");
        return;
      }
      parsedCap = cap;
    }

    let nextSchedule: AfkSchedule;
    if (mode === "continuous") {
      nextSchedule = "Continuous";
    } else if (mode === "single") {
      const hrs = Number(singleHours);
      if (!Number.isFinite(hrs) || hrs <= 0) {
        setValidationError("Single AFK window hours must be a positive, finite number.");
        return;
      }
      nextSchedule = {
        SingleWindow: {
          hours: hrs,
          offline_cap_hours: parsedCap,
        },
      };
    } else {
      if (blocks.length === 0) {
        setValidationError("Repeating AFK schedule must contain at least one block.");
        return;
      }
      const parsedBlocks: number[] = [];
      for (let i = 0; i < blocks.length; i += 1) {
        const hrs = Number(blocks[i]);
        if (!Number.isFinite(hrs) || hrs <= 0) {
          setValidationError(`Block ${i + 1} duration must be a positive number of hours.`);
          return;
        }
        parsedBlocks.push(hrs);
      }
      const total = parsedBlocks.reduce((acc, hrs) => acc + hrs, 0);
      if (!Number.isFinite(total) || total <= 0 || total > 8760) {
        setValidationError(
          "Repeating AFK cycle total must be a finite duration between 0 and 8,760 hours.",
        );
        return;
      }
      nextSchedule = { Repeating: parsedBlocks };
    }

    const seq = ++requestSeqRef.current;
    setSubmitting(true);
    try {
      await onApply(nextSchedule, parsedCap);
      if (!isMountedRef.current || seq !== requestSeqRef.current) return;
      setSubmitting(false);
      onClose();
    } catch (err) {
      if (!isMountedRef.current || seq !== requestSeqRef.current) return;
      setSubmitting(false);
      setValidationError(err instanceof Error ? err.message : String(err));
    }
  };

  const closedByProp = { closedby: "any" } as Record<string, string>;

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      onClose={handleNativeClose}
      className="w-full max-w-lg text-slate-100"
      {...closedByProp}
    >
      <div className="flex items-center justify-between border-b border-slate-700/80 px-5 py-4">
        <div className="flex items-center gap-2.5">
          <Clock className="h-5 w-5 text-amber-400" aria-hidden="true" />
          <h1 id={titleId} className="text-base font-semibold text-slate-100">
            AFK Check-In Schedule
          </h1>
        </div>
        <button
          type="button"
          onClick={handleRequestClose}
          aria-label="Close AFK schedule dialog"
          className="rounded-md p-1.5 text-slate-400 transition hover:bg-slate-800 hover:text-slate-100"
        >
          <X className="h-4 w-4" aria-hidden="true" />
        </button>
      </div>

      <form onSubmit={handleSubmit} className="space-y-5 p-5" noValidate>
        <fieldset className="space-y-2.5">
          <legend className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
            Schedule Mode
          </legend>

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
            <label
              className={`flex cursor-pointer items-center gap-2 rounded-lg border px-3 py-2.5 text-sm transition ${
                mode === "continuous"
                  ? "border-amber-500/70 bg-amber-500/10 text-amber-200"
                  : "border-slate-700 bg-slate-900/60 text-slate-300 hover:border-slate-600"
              }`}
            >
              <input
                type="radio"
                name="afk_schedule_mode"
                value="continuous"
                checked={mode === "continuous"}
                onChange={() => {
                  setMode("continuous");
                  setValidationError(null);
                }}
              />
              <span>Continuous</span>
            </label>

            <label
              className={`flex cursor-pointer items-center gap-2 rounded-lg border px-3 py-2.5 text-sm transition ${
                mode === "single"
                  ? "border-amber-500/70 bg-amber-500/10 text-amber-200"
                  : "border-slate-700 bg-slate-900/60 text-slate-300 hover:border-slate-600"
              }`}
            >
              <input
                type="radio"
                name="afk_schedule_mode"
                value="single"
                checked={mode === "single"}
                onChange={() => {
                  setMode("single");
                  setValidationError(null);
                }}
              />
              <span>Single Window</span>
            </label>

            <label
              className={`flex cursor-pointer items-center gap-2 rounded-lg border px-3 py-2.5 text-sm transition ${
                mode === "repeating"
                  ? "border-amber-500/70 bg-amber-500/10 text-amber-200"
                  : "border-slate-700 bg-slate-900/60 text-slate-300 hover:border-slate-600"
              }`}
            >
              <input
                type="radio"
                name="afk_schedule_mode"
                value="repeating"
                checked={mode === "repeating"}
                onChange={() => {
                  setMode("repeating");
                  setValidationError(null);
                }}
              />
              <span>Multi-Block Repeating</span>
            </label>
          </div>
        </fieldset>

        {mode === "continuous" && (
          <p className="rounded-lg border border-slate-800 bg-slate-900/70 px-3.5 py-3 text-sm text-slate-300">
            Assumes instant task switching the moment each upstream or crafting step finishes,
            with zero idle check-in gap.
          </p>
        )}

        {mode === "single" && (
          <div className="space-y-3 rounded-lg border border-slate-800 bg-slate-900/60 p-4">
            <div className="flex flex-wrap gap-2">
              {SINGLE_PRESETS.map((preset) => (
                <button
                  key={preset.hours}
                  type="button"
                  onClick={() => {
                    setSingleHours(String(preset.hours));
                    setValidationError(null);
                  }}
                  className="rounded-md border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs font-medium text-slate-200 hover:border-amber-500/60 hover:text-amber-200"
                >
                  {preset.label}
                </button>
              ))}
            </div>
            <div className="flex flex-col gap-1.5">
              <label htmlFor="afk-single-hours" className="text-xs font-medium text-slate-300">
                Session length (hours)
              </label>
              <input
                id="afk-single-hours"
                name="single_hours"
                type="number"
                step="0.5"
                min="0.1"
                value={singleHours}
                aria-invalid={validationError != null && mode === "single" ? "true" : undefined}
                onChange={(e) => {
                  setSingleHours(e.target.value);
                  setValidationError(null);
                }}
                className="w-36 rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 text-sm text-slate-100 tabular-nums"
              />
            </div>
          </div>
        )}

        {mode === "repeating" && (
          <div className="space-y-3 rounded-lg border border-slate-800 bg-slate-900/60 p-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-xs font-medium text-slate-300">Quick Patterns</span>
              <span className="text-xs text-slate-400 tabular-nums">
                Cycle Total: <strong className="text-amber-300">{cycleTotalHours}h</strong>
              </span>
            </div>
            <div className="flex flex-wrap gap-2">
              {REPEATING_PRESETS.map((preset) => (
                <button
                  key={preset.label}
                  type="button"
                  onClick={() => {
                    setBlocks(preset.blocks.map(String));
                    setValidationError(null);
                  }}
                  className="rounded-md border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs font-medium text-slate-200 tabular-nums hover:border-amber-500/60 hover:text-amber-200"
                >
                  {preset.label}
                </button>
              ))}
            </div>

            <div className="space-y-2">
              {blocks.map((val, idx) => (
                <div key={idx} className="flex items-center gap-2">
                  <label
                    htmlFor={`afk-block-${idx}`}
                    className="w-20 text-xs font-medium text-slate-400"
                  >
                    Block {idx + 1} (h)
                  </label>
                  <input
                    id={`afk-block-${idx}`}
                    name={`block_${idx}`}
                    type="number"
                    step="0.5"
                    min="0.1"
                    value={val}
                    onChange={(e) => {
                      const next = [...blocks];
                      next[idx] = e.target.value;
                      setBlocks(next);
                      setValidationError(null);
                    }}
                    className="w-28 rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1 text-sm text-slate-100 tabular-nums"
                  />
                  <button
                    type="button"
                    disabled={blocks.length <= 1}
                    onClick={() => {
                      setBlocks(blocks.filter((_, i) => i !== idx));
                      setValidationError(null);
                    }}
                    aria-label={`Remove block ${idx + 1}`}
                    className="rounded p-1.5 text-slate-400 hover:bg-slate-800 hover:text-rose-400 disabled:cursor-not-allowed disabled:opacity-40"
                  >
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </div>
              ))}
            </div>

            <button
              type="button"
              onClick={() => {
                setBlocks([...blocks, "8"]);
                setValidationError(null);
              }}
              className="inline-flex items-center gap-1.5 rounded-md border border-slate-700 bg-slate-800/90 px-3 py-1.5 text-xs font-medium text-slate-200 hover:border-amber-500/60"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              Add Check-In Block
            </button>
          </div>
        )}

        <div className="space-y-2 rounded-lg border border-slate-800 bg-slate-900/40 p-3.5">
          <div className="flex items-center gap-2">
            <input
              id="afk-offline-cap-enabled"
              type="checkbox"
              checked={capEnabled}
              onChange={(e) => {
                setCapEnabled(e.target.checked);
                setValidationError(null);
              }}
            />
            <label
              htmlFor="afk-offline-cap-enabled"
              className="text-xs font-medium text-slate-200"
            >
              Enforce offline progress cap per AFK block
            </label>
          </div>

          {capEnabled && (
            <div className="flex items-center gap-2 pl-6">
              <label htmlFor="afk-offline-cap-hours" className="text-xs text-slate-400">
                Max offline hours
              </label>
              <input
                id="afk-offline-cap-hours"
                name="offline_cap_hours"
                type="number"
                step="1"
                min="1"
                value={capHours}
                onChange={(e) => {
                  setCapHours(e.target.value);
                  setValidationError(null);
                }}
                className="w-24 rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1 text-sm text-slate-100 tabular-nums"
              />
            </div>
          )}
        </div>

        {validationError && (
          <div
            role="alert"
            className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-3.5 py-2.5 text-xs font-medium text-rose-300"
          >
            {validationError}
          </div>
        )}

        <div className="flex items-center justify-end gap-2.5 border-t border-slate-800 pt-4">
          <button
            type="button"
            onClick={handleRequestClose}
            className="rounded-md border border-slate-700 bg-slate-800 px-3.5 py-2 text-xs font-semibold text-slate-200 hover:bg-slate-700"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={submitting}
            className="rounded-md bg-amber-500 px-4 py-2 text-xs font-semibold text-slate-950 transition hover:bg-amber-400 disabled:cursor-not-allowed disabled:opacity-60"
          >
            {submitting ? "Applying…" : "Apply Schedule"}
          </button>
        </div>
      </form>
    </dialog>
  );
}
