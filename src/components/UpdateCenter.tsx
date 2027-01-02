import { ArrowRight, ArrowUpCircle, Download, X } from "lucide-react";
import { useEffect, useRef } from "react";
import { getGameUiIcon } from "../lib/gameIcons";
import type { CatalogIndexDto } from "../lib/types";
import type { AppUpdateState } from "../lib/updater";
import { GameIcon } from "./GameIcon";

function bytes(count: number) {
  if (count < 1024) return `${count} B`;
  if (count < 1048576) return `${Math.round(count / 1024)} KB`;
  return `${(count / 1048576).toFixed(1)} MB`;
}

function updateLabel(state: AppUpdateState) {
  switch (state.status) {
    case "idle":
      return "App updates";
    case "checking":
      return "Checking for updates…";
    case "available":
      return "Update available";
    case "up-to-date":
      return "Up to date";
    case "downloading":
      return "Downloading update";
    case "installing":
      return "Installing update";
    case "restarting":
      return "Restarting calculator";
    case "error":
      return {
        check: "Update check failed",
        download: "Download failed",
        install: "Installation failed",
        restart: "Restart required",
        save: "Profile save failed",
      }[state.phase];
  }
}

interface UpdateCenterProps {
  state: AppUpdateState;
  catalog: CatalogIndexDto | null;
  open: boolean;
  dirty: boolean;
  busy: boolean;
  onOpen: () => void;
  onClose: () => void;
  onCheck: () => void;
  onInstall: () => void;
}

export function UpdateCenter({
  state,
  catalog,
  open,
  dirty,
  busy,
  onOpen,
  onClose,
  onCheck,
  onInstall,
}: UpdateCenterProps) {
  const ref = useRef<HTMLDialogElement>(null);
  const pressedOutsideRef = useRef(false);
  const openRef = useRef(open);
  openRef.current = open;

  useEffect(() => {
    const dialog = ref.current;
    if (open && !dialog?.open) dialog?.showModal();
    if (!open && dialog?.open) dialog.close();
  }, [open]);

  // Light-dismiss fallback for engines without HTMLDialogElement `closedBy` support (e.g. WebKitGTK).
  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (typeof HTMLDialogElement !== "undefined" && "closedBy" in HTMLDialogElement.prototype) {
      return;
    }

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

  const label = updateLabel(state);
  const version = "version" in state ? state.version : undefined;
  const download = state.status === "downloading" ? state : null;
  const progress =
    download && (download.totalBytes ? `${download.percent}%` : bytes(download.downloadedBytes));
  const error = state.status === "error" ? state : null;
  const retryInstall = Boolean(
    error && version && ["save", "download", "install"].includes(error.phase),
  );
  const canInstall = state.status === "available" || retryInstall;
  const ongoing = Boolean(
    download || state.status === "installing" || state.status === "restarting",
  );
  const closedByProp = { closedby: "any" } as Record<string, string>;

  return (
    <>
      <button
        type="button"
        className="update-trigger"
        data-phase={state.status}
        onClick={onOpen}
        aria-haspopup="dialog"
      >
        <ArrowUpCircle size={16} /> {label} · {progress || "v" + (version || state.currentVersion)}
      </button>
      <dialog
        ref={ref}
        aria-labelledby="update-heading"
        className="update-review"
        onClose={() => {
          if (ref.current) ref.current.returnValue = "";
          if (openRef.current) onClose();
        }}
        {...closedByProp}
      >
        <header>
          <GameIcon iconUrl={getGameUiIcon(catalog, "guide")} label="Updates" size={34} decorative />
          <h2 id="update-heading">{label}</h2>
          <button type="button" aria-label="Close update details" onClick={onClose}>
            <X size={18} />
          </button>
        </header>
        <div className="release-versions">
          <span>v{state.currentVersion}</span>
          {version && (
            <>
              <ArrowRight size={18} />
              <strong>v{version}</strong>
            </>
          )}
          {state.status === "available" && state.pubDate && <time>{state.pubDate.split("T")[0]}</time>}
        </div>
        <div className="release-body">
          {state.status === "available" &&
            (state.releaseNotes.length ? (
              state.releaseNotes.map((entry) => (
                <section key={entry.version}>
                  <h3>
                    {entry.title} <small>v{entry.version}</small>
                  </h3>
                  <ul>
                    {entry.highlights.map((line, index) => (
                      <li key={index}>{line}</li>
                    ))}
                  </ul>
                </section>
              ))
            ) : (
              <p>
                {state.notes || "Release notes are unavailable. You can still install this version."}
              </p>
            ))}
          {state.status === "idle" && (
            <p>
              Check for a new version of the calculator. Your Steam installation and saves are separate.
            </p>
          )}
          {state.status === "checking" && <progress aria-label="Checking for updates" />}
          {state.status === "up-to-date" && (
            <p>Last checked {new Date(state.checkedAtMs).toLocaleString()}.</p>
          )}
          {download && (
            <>
              <progress
                aria-label="Download progress"
                value={download.totalBytes ? download.percent : undefined}
                max={100}
              />
              <p>
                {bytes(download.downloadedBytes)} downloaded
                {download.totalBytes ? ` of ${bytes(download.totalBytes)} · ${download.percent}%` : ""}
              </p>
            </>
          )}
          {ongoing && <p>Keep the calculator open. Editing is paused until the calculator restarts.</p>}
          {error && (
            <p role="alert">
              {error.phase === "restart"
                ? "The update was installed. Quit and reopen the calculator to finish."
                : error.message}
            </p>
          )}
        </div>
        {canInstall && (
          <div className="restart-callout">
            {dirty && <strong>Save your profile changes before updating. </strong>}
            The calculator will restart after installation. Running simulations will stop.
          </div>
        )}
        <div className="release-actions">
          <button type="button" onClick={onClose}>
            {canInstall ? (dirty ? "Cancel" : "Later") : ongoing ? "Hide details" : "Close"}
          </button>
          {retryInstall && (
            <button type="button" className="forge-btn" disabled={busy} onClick={onCheck}>
              Check for updates
            </button>
          )}
          {canInstall ? (
            <button type="button" className="forge-primary" disabled={busy} onClick={onInstall}>
              <Download size={16} />
              {dirty ? "Save & restart" : retryInstall ? "Retry & restart" : "Install & restart"}
            </button>
          ) : (
            !ongoing &&
            error?.phase !== "restart" && (
              <button
                type="button"
                className="forge-primary"
                disabled={busy || state.status === "checking"}
                onClick={onCheck}
              >
                {error ? "Retry check" : "Check for updates"}
              </button>
            )
          )}
        </div>
      </dialog>
    </>
  );
}
