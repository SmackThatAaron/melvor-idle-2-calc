import { useSyncExternalStore } from "react";

import type { PrewarmStatus } from "./prewarmCache";
import type { SimProgressState } from "./types";

let currentPrewarmStatus: PrewarmStatus | null = null;
let currentSimProgress: SimProgressState | null = null;

const prewarmListeners = new Set<() => void>();
const simProgressListeners = new Set<() => void>();

function notify(listeners: Set<() => void>) {
  for (const fn of [...listeners]) {
    try {
      fn();
    } catch {
      // Ignore listener errors.
    }
  }
}

export function getGlobalPrewarmStatus(): PrewarmStatus | null {
  return currentPrewarmStatus;
}

export function setGlobalPrewarmStatus(next: PrewarmStatus | null): void {
  if (currentPrewarmStatus === next) return;
  currentPrewarmStatus = next;
  notify(prewarmListeners);
}

function subscribePrewarmStatus(listener: () => void): () => void {
  prewarmListeners.add(listener);
  return () => {
    prewarmListeners.delete(listener);
  };
}

export function useGlobalPrewarmStatus(): PrewarmStatus | null {
  return useSyncExternalStore(
    subscribePrewarmStatus,
    getGlobalPrewarmStatus,
    getGlobalPrewarmStatus,
  );
}

export function getGlobalSimProgress(): SimProgressState | null {
  return currentSimProgress;
}

export function setGlobalSimProgress(
  next:
    | SimProgressState
    | null
    | ((prev: SimProgressState | null) => SimProgressState | null),
): void {
  const resolved = typeof next === "function" ? next(currentSimProgress) : next;
  if (currentSimProgress === resolved) return;
  currentSimProgress = resolved;
  notify(simProgressListeners);
}

function subscribeSimProgress(listener: () => void): () => void {
  simProgressListeners.add(listener);
  return () => {
    simProgressListeners.delete(listener);
  };
}

export function useGlobalSimProgress(): SimProgressState | null {
  return useSyncExternalStore(
    subscribeSimProgress,
    getGlobalSimProgress,
    getGlobalSimProgress,
  );
}

export function resetSimProgressStore(): void {
  setGlobalPrewarmStatus(null);
  setGlobalSimProgress(null);
}
