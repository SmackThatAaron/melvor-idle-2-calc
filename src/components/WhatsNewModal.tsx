import { Sparkles, X } from "lucide-react";
import { useEffect, useRef } from "react";

import type { ReleaseNoteEntry } from "../lib/changelog";

export interface WhatsNewModalProps {
  open: boolean;
  fromVersion: string | null;
  toVersion: string;
  entries: ReleaseNoteEntry[];
  onClose: () => void;
}

export function WhatsNewModal({
  open,
  fromVersion,
  toVersion,
  entries,
  onClose,
}: WhatsNewModalProps) {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const pressedOutsideRef = useRef(false);
  const pressedInsideRef = useRef(false);
  const openRef = useRef(open);
  openRef.current = open;

  useEffect(() => {
    const dialog = dialogRef.current;
    if (open) {
      pressedOutsideRef.current = false;
      pressedInsideRef.current = false;
      if (dialog && !dialog.open) {
        dialog.showModal();
      }
    } else if (dialog && dialog.open) {
      dialog.close();
    }
  }, [open]);

  // Light-dismiss fallback for engines without HTMLDialogElement `closedBy` support (e.g. WebKitGTK).
  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;

    const isOutside = (e: PointerEvent) => {
      const rect = dialog.getBoundingClientRect();
      if (rect.width === 0 && rect.height === 0) {
        return e.target === dialog;
      }
      return (
        e.clientX < rect.left ||
        e.clientX > rect.right ||
        e.clientY < rect.top ||
        e.clientY > rect.bottom
      );
    };

    const onPointerDown = (e: PointerEvent) => {
      const outside = isOutside(e);
      pressedOutsideRef.current = outside;
      pressedInsideRef.current = !outside;
    };
    const onPointerUp = (e: PointerEvent) => {
      const supportsClosedBy =
        typeof HTMLDialogElement !== "undefined" && "closedBy" in HTMLDialogElement.prototype;
      if (!supportsClosedBy && pressedOutsideRef.current && isOutside(e)) {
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

  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [open, onClose]);

  const handleNativeClose = () => {
    const dialog = dialogRef.current;
    if (dialog) {
      dialog.returnValue = "";
    }
    pressedOutsideRef.current = false;
    pressedInsideRef.current = false;
    if (openRef.current) {
      onClose();
    }
  };

  const closedByProp = { closedby: "any" } as Record<string, string>;

  return (
    <dialog
      ref={dialogRef}
      aria-label="Release Patch Notes"
      onClose={handleNativeClose}
      onClick={(event) => {
        // Ignore drag-release clicks that started inside the modal content.
        if (pressedInsideRef.current) {
          pressedInsideRef.current = false;
          return;
        }
        if (event.target === event.currentTarget) {
          if (dialogRef.current?.open) {
            dialogRef.current.close();
          } else {
            onClose();
          }
        }
      }}
      className="w-full max-w-2xl overflow-hidden rounded-2xl border border-slate-700/80 bg-slate-900 p-0 text-slate-100 shadow-2xl"
      {...closedByProp}
    >
      {open && (
        <div className="flex max-h-[82vh] w-full flex-col overflow-hidden">
          <div className="flex items-center justify-between border-b border-slate-800 px-5 py-4">
            <div className="flex items-center gap-2.5">
              <div className="flex h-8 w-8 items-center justify-center rounded-lg border border-amber-400/40 bg-amber-500/15 text-amber-300">
                <Sparkles className="h-4 w-4" aria-hidden="true" />
              </div>
              <div>
                <h2 className="text-base font-semibold text-slate-100">
                  {fromVersion
                    ? `What's New Since v${fromVersion}`
                    : `Melvor Idle 2 Calculator v${toVersion}`}
                </h2>
                <p className="text-xs text-slate-400">
                  {fromVersion
                    ? `Updated to v${toVersion} · ${entries.length} release${entries.length === 1 ? "" : "s"} included`
                    : `Full changelog (${entries.length} release${entries.length === 1 ? "" : "s"})`}
                </p>
              </div>
            </div>
            <button
              type="button"
              onClick={onClose}
              aria-label="Close patch notes"
              className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-800 hover:text-slate-100"
            >
              <X className="h-4 w-4" aria-hidden="true" />
            </button>
          </div>

          <div className="flex-1 space-y-4 overflow-y-auto px-5 py-4">
            {entries.length === 0 ? (
              <p className="text-sm text-slate-400">
                You are up to date on v{toVersion}.
              </p>
            ) : (
              entries.map((entry, idx) => (
                <section
                  key={entry.version}
                  className={`rounded-xl border p-4 ${
                    idx === 0
                      ? "border-amber-500/35 bg-amber-500/5"
                      : "border-slate-800 bg-slate-950/50"
                  }`}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span className="rounded-md bg-amber-500/20 px-2 py-0.5 font-mono text-xs font-semibold text-amber-200">
                        v{entry.version}
                      </span>
                      <h3 className="text-sm font-semibold text-slate-100">
                        {entry.title}
                      </h3>
                    </div>
                    {entry.date && (
                      <span className="text-[11px] text-slate-400">{entry.date}</span>
                    )}
                  </div>
                  <ul className="mt-2.5 space-y-1.5 text-xs leading-relaxed text-slate-300">
                    {entry.highlights.map((item, i) => (
                      <li key={i} className="flex items-start gap-2">
                        <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-amber-400/80" />
                        <span>{item}</span>
                      </li>
                    ))}
                  </ul>
                </section>
              ))
            )}
          </div>

          <div className="flex items-center justify-end border-t border-slate-800 px-5 py-3">
            <button
              type="button"
              onClick={onClose}
              className="rounded-lg bg-amber-500 px-4 py-1.5 text-xs font-semibold text-slate-950 transition hover:bg-amber-400"
            >
              Got It
            </button>
          </div>
        </div>
      )}
    </dialog>
  );
}
