import { AlertTriangle, CheckCircle2, FileUp, FolderOpen, RefreshCw, X } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState } from "react";

import { formatCompact, formatTimestamp } from "../../lib/format";
import { discoverLocalSaves, importLocalSave, pickSaveFile, saveProfile } from "../../lib/ipc";
import type { DiscoveredSave, SaveImportDto } from "../../lib/types";

export interface SaveImportModalProps {
  open: boolean;
  catalogReady: boolean;
  onClose: () => void;
  onImported: (result: SaveImportDto, savedToProfiles: boolean) => void;
  onSavedAfterClose?: (result: SaveImportDto) => void;
}

export function SaveImportModal({
  open,
  catalogReady,
  onClose,
  onImported,
  onSavedAfterClose,
}: SaveImportModalProps) {
  const titleId = useId();
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const isMountedRef = useRef(true);
  const onImportedRef = useRef(onImported);
  onImportedRef.current = onImported;
  const onSavedAfterCloseRef = useRef(onSavedAfterClose);
  onSavedAfterCloseRef.current = onSavedAfterClose;
  const discoverSeqRef = useRef(0);
  const importSeqRef = useRef(0);
  const browseSeqRef = useRef(0);
  const pressedOutsideRef = useRef(false);

  const [saves, setSaves] = useState<DiscoveredSave[]>([]);
  const [loadingSaves, setLoadingSaves] = useState(false);
  const [manualPath, setManualPath] = useState("");
  const [saveToProfiles, setSaveToProfiles] = useState(true);
  const [importingPath, setImportingPath] = useState<string | null>(null);
  const [committingSave, setCommittingSave] = useState(false);
  const committingSaveRef = useRef(false);
  const [browsing, setBrowsing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [importResult, setImportResult] = useState<SaveImportDto | null>(null);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      discoverSeqRef.current += 1;
      importSeqRef.current += 1;
      browseSeqRef.current += 1;
    };
  }, []);

  const refreshDiscoveredSaves = useCallback(async () => {
    const seq = ++discoverSeqRef.current;
    setLoadingSaves(true);
    setError(null);
    try {
      const found = await discoverLocalSaves();
      if (!isMountedRef.current || seq !== discoverSeqRef.current) return;
      setSaves(found);
      setLoadingSaves(false);
    } catch (err) {
      if (!isMountedRef.current || seq !== discoverSeqRef.current) return;
      setLoadingSaves(false);
      setError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (open) {
      setError(null);
      setImportingPath(null);
      committingSaveRef.current = false;
      setCommittingSave(false);
      setBrowsing(false);
      setImportResult(null);
      if (dialog && !dialog.open) {
        dialog.showModal();
      }
      void refreshDiscoveredSaves();
    } else {
      // Strict <dialog> close cleanup: bump all seq refs and clear all busy/error states.
      discoverSeqRef.current += 1;
      importSeqRef.current += 1;
      browseSeqRef.current += 1;
      setLoadingSaves(false);
      setImportingPath(null);
      committingSaveRef.current = false;
      setCommittingSave(false);
      setBrowsing(false);
      setError(null);
      setImportResult(null);
      if (dialog && dialog.open) {
        dialog.close();
      }
    }
  }, [open, refreshDiscoveredSaves]);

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
      if (committingSaveRef.current) {
        pressedOutsideRef.current = false;
        return;
      }
      pressedOutsideRef.current = isOutside(e);
    };
    const onPointerUp = (e: PointerEvent) => {
      if (!committingSaveRef.current && pressedOutsideRef.current && isOutside(e)) {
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

  const handleNativeClose = () => {
    const dialog = dialogRef.current;
    if (dialog) {
      dialog.returnValue = "";
    }
    discoverSeqRef.current += 1;
    importSeqRef.current += 1;
    browseSeqRef.current += 1;
    setLoadingSaves(false);
    setImportingPath(null);
    committingSaveRef.current = false;
    setCommittingSave(false);
    setBrowsing(false);
    setError(null);
    setImportResult(null);
    if (open) {
      onClose();
    }
  };

  const runImport = async (path: string) => {
    if (!catalogReady || importingPath !== null) return;
    const trimmed = path.trim();
    if (!trimmed) {
      setError("Please select or enter a path to a Melvor Idle 2 .sav file.");
      return;
    }
    const seq = ++importSeqRef.current;
    const shouldPersist = saveToProfiles;
    setImportingPath(trimmed);
    setError(null);
    setImportResult(null);
    try {
      // Decode read-only first so closing mid-import never overwrites disk out of sync with UI.
      const dto = await importLocalSave(trimmed, false);
      if (!isMountedRef.current || seq !== importSeqRef.current) return;
      if (shouldPersist) {
        committingSaveRef.current = true;
        setCommittingSave(true);
        try {
          await saveProfile(dto.profile);
        } finally {
          if (seq === importSeqRef.current) {
            committingSaveRef.current = false;
            if (isMountedRef.current) {
              setCommittingSave(false);
            }
          }
        }
        if (!isMountedRef.current || seq !== importSeqRef.current) {
          // The backend disk write already succeeded after the dialog closed;
          // notify the parent so the profile list stays synchronized with disk.
          if (onSavedAfterCloseRef.current) {
            onSavedAfterCloseRef.current(dto);
          } else {
            onImportedRef.current(dto, true);
          }
          return;
        }
      }
      setImportingPath(null);
      setImportResult(dto);
      onImportedRef.current(dto, shouldPersist);
    } catch (err) {
      if (!isMountedRef.current || seq !== importSeqRef.current) return;
      setImportingPath(null);
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleBrowseSaveFile = async () => {
    if (browsing || importingPath !== null) return;
    const seq = ++browseSeqRef.current;
    setBrowsing(true);
    setError(null);
    try {
      const picked = await pickSaveFile();
      if (!isMountedRef.current || seq !== browseSeqRef.current) return;
      setBrowsing(false);
      if (picked) {
        setManualPath(picked);
      }
    } catch {
      if (!isMountedRef.current || seq !== browseSeqRef.current) return;
      setBrowsing(false);
      setError("Native file dialog unavailable — paste the full path to your .sav file below.");
    }
  };

  const closedByProp = { closedby: committingSave ? "none" : "any" } as Record<string, string>;

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      onCancel={(e) => {
        if (committingSaveRef.current) {
          e.preventDefault();
        }
      }}
      onClose={handleNativeClose}
      className="w-full max-w-2xl text-slate-100"
      {...closedByProp}
    >
      <div className="flex items-center justify-between border-b border-slate-700/80 px-5 py-4">
        <div className="flex items-center gap-2.5">
          <FileUp className="h-5 w-5 text-emerald-400" aria-hidden="true" />
          <h1 id={titleId} className="text-base font-semibold text-slate-100">
            Import Local Melvor Idle 2 Save (.sav)
          </h1>
        </div>
        <button
          type="button"
          disabled={committingSave}
          onClick={() => {
            if (!committingSaveRef.current) onClose();
          }}
          aria-label="Close save import dialog"
          className="rounded-md p-1.5 text-slate-400 transition hover:bg-slate-800 hover:text-slate-100 disabled:cursor-not-allowed disabled:opacity-50"
        >
          <X className="h-4 w-4" aria-hidden="true" />
        </button>
      </div>

      <div className="space-y-4 p-5">
        <p className="text-xs text-slate-400">
          Strictly read-only import: decodes your local Steam{" "}
          <code className="rounded bg-slate-800 px-1 py-0.5 text-slate-200">.sav</code> file
          without modifying or touching Melvor Idle 2&apos;s save folder.
        </p>

        {!catalogReady && (
          <div
            role="alert"
            className="flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3.5 py-2.5 text-xs text-amber-200"
          >
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
            <span>
              Sync Melvor Idle 2 Steam data first before importing a save so IDs can be validated
              against the live game catalog.
            </span>
          </div>
        )}

        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <input
              id="save-import-persist"
              type="checkbox"
              checked={saveToProfiles}
              onChange={(e) => setSaveToProfiles(e.target.checked)}
            />
            <label htmlFor="save-import-persist" className="text-xs text-slate-300">
              Save imported profile to local profiles folder immediately
            </label>
          </div>
          <button
            type="button"
            disabled={loadingSaves}
            onClick={() => void refreshDiscoveredSaves()}
            className="inline-flex items-center gap-1.5 rounded-md border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs font-medium text-slate-200 hover:bg-slate-700 disabled:opacity-60"
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${loadingSaves ? "animate-spin" : ""}`}
              aria-hidden="true"
            />
            Rescan Steam Saves
          </button>
        </div>

        <section className="space-y-2">
          <h2 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
            Auto-Discovered Local Saves ({saves.length})
          </h2>

          {loadingSaves ? (
            <div className="rounded-lg border border-slate-800 bg-slate-900/60 p-4 text-center text-xs text-slate-400">
              Scanning local Melvor Idle 2 Steam save directories…
            </div>
          ) : saves.length === 0 ? (
            <div className="rounded-lg border border-slate-800 bg-slate-900/60 p-4 text-xs text-slate-400">
              No local Steam{" "}
              <code className="rounded bg-slate-800 px-1 py-0.5 text-slate-300">.sav</code> files
              were auto-detected. Use the file picker or enter a save file path below.
            </div>
          ) : (
            <ul className="max-h-60 space-y-2 overflow-y-auto pr-1">
              {saves.map((entry) => {
                const isBusy = importingPath === entry.path;
                const charName = entry.header?.character_name || entry.file_name;
                return (
                  <li
                    key={entry.path}
                    className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-slate-800 bg-slate-900/75 px-3.5 py-2.5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="truncate text-sm font-semibold text-slate-100">
                          {charName}
                        </span>
                        <span className="rounded bg-slate-800 px-1.5 py-0.5 text-[11px] text-slate-300 tabular-nums">
                          {entry.file_name}
                        </span>
                        {entry.is_backup && (
                          <span className="rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-amber-300">
                            BACKUP
                          </span>
                        )}
                      </div>
                      <div className="mt-1 flex flex-wrap gap-x-3 gap-y-0.5 text-[11px] text-slate-400 tabular-nums">
                        {entry.header && (
                          <>
                            <span>Total Lv {entry.header.total_level}</span>
                            <span>{entry.header.gamemode || "Standard"}</span>
                            <span>{formatCompact(entry.header.gp)} GP</span>
                            <span>v{entry.header.version}</span>
                          </>
                        )}
                        <span>Modified {formatTimestamp(entry.modified_epoch_ms)}</span>
                      </div>
                    </div>

                    <button
                      type="button"
                      disabled={!catalogReady || importingPath !== null}
                      aria-label={`Import ${entry.file_name}`}
                      onClick={() => void runImport(entry.path)}
                      className="rounded-md bg-emerald-500 px-3 py-1.5 text-xs font-semibold text-slate-950 transition hover:bg-emerald-400 disabled:cursor-not-allowed disabled:opacity-50"
                    >
                      {isBusy ? "Importing…" : "Import"}
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        <form
          onSubmit={(e) => {
            e.preventDefault();
            void runImport(manualPath);
          }}
          className="space-y-2 border-t border-slate-800 pt-4"
        >
          <label htmlFor="manual-save-path" className="block text-xs font-medium text-slate-300">
            Manual .sav File Path
          </label>
          <div className="flex gap-2">
            <input
              id="manual-save-path"
              name="save_path"
              type="text"
              value={manualPath}
              onChange={(e) => setManualPath(e.target.value)}
              placeholder="/path/to/character.sav"
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              className="min-w-0 flex-1 rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 text-xs text-slate-100 placeholder:text-slate-500"
            />
            <button
              type="button"
              disabled={browsing || importingPath !== null}
              onClick={() => void handleBrowseSaveFile()}
              className="inline-flex items-center gap-1.5 rounded-md border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs font-medium text-slate-200 hover:bg-slate-700 disabled:cursor-not-allowed disabled:opacity-50"
            >
              <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
              Browse
            </button>
            <button
              type="submit"
              disabled={!catalogReady || importingPath !== null || !manualPath.trim()}
              className="rounded-md bg-amber-500 px-3.5 py-1.5 text-xs font-semibold text-slate-950 hover:bg-amber-400 disabled:cursor-not-allowed disabled:opacity-50"
            >
              {importingPath === manualPath.trim() && manualPath.trim() ? "Importing…" : "Import Path"}
            </button>
          </div>
        </form>

        {error && (
          <div
            role="alert"
            className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-300"
          >
            {error}
          </div>
        )}

        {importResult && (
          <div
            role="status"
            className="space-y-2 rounded-lg border border-emerald-500/40 bg-emerald-500/10 p-3.5 text-xs text-emerald-200"
          >
            <div className="flex items-center gap-2 font-semibold">
              <CheckCircle2 className="h-4 w-4 text-emerald-400" aria-hidden="true" />
              <span>
                Imported profile &ldquo;{importResult.profile.name}&rdquo; cleanly!
              </span>
            </div>
            {importResult.warnings.length > 0 && (
              <div className="space-y-1 rounded border border-amber-500/30 bg-amber-500/10 p-2.5 text-amber-200">
                <div className="font-semibold">
                  Import Warnings ({importResult.warnings.length})
                </div>
                <ul className="list-disc space-y-0.5 pl-4">
                  {importResult.warnings.map((w, idx) => (
                    <li key={idx}>{w}</li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        )}

        <div className="flex justify-end border-t border-slate-800 pt-3">
          <button
            type="button"
            disabled={committingSave}
            onClick={() => {
              if (!committingSaveRef.current) onClose();
            }}
            className="rounded-md border border-slate-700 bg-slate-800 px-4 py-1.5 text-xs font-semibold text-slate-200 hover:bg-slate-700 disabled:cursor-not-allowed disabled:opacity-50"
          >
            Done
          </button>
        </div>
      </div>
    </dialog>
  );
}
