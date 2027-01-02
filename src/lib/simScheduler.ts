/**
 * Coordinates background prewarming with foreground simulations across the app.
 *
 * Foreground views can share matching prewarm work. Otherwise, the coordinator
 * requests background cancellation:
 *  - If a foreground view requests the exact `cacheKey` that background prewarm is ALREADY
 *    computing right now, the view can attach to that single in-flight computation instead of
 *    spawning a duplicate job (`isKeyComputingInBackground`).
 *  - Otherwise, acquiring a foreground simulation immediately pauses/preempts background
 *    prewarm (cancelling the lower-priority background step), lets the user's selected view
 *    run without starting more prewarm steps, and automatically resumes prewarm once
 *    all foreground simulations finish (skipping anything already cached in 0ms).
 */

export type ForegroundReleaseFn = () => void;

type BackgroundListener = (key: string | null) => void;

interface BackgroundController {
  onPause: () => void;
  onResume: () => void;
}

const activeForegroundTokens = new Set<symbol>();
let activeBackgroundKey: string | null = null;
let activeBackgroundOwner: symbol | null = null;
let backgroundController: BackgroundController | null = null;
let resumeTimer: ReturnType<typeof setTimeout> | null = null;
const backgroundListeners = new Set<BackgroundListener>();

const RESUME_GRACE_MS = 120;

function notifyBackgroundListeners() {
  for (const fn of [...backgroundListeners]) {
    try {
      fn(activeBackgroundKey);
    } catch {
      // Ignore listener errors
    }
  }
}

function clearResumeTimer() {
  if (resumeTimer !== null) {
    clearTimeout(resumeTimer);
    resumeTimer = null;
  }
}

/** Returns `true` when at least one foreground user-viewed simulation is currently active. */
export function hasActiveForegroundSim(): boolean {
  return activeForegroundTokens.size > 0;
}

/** Returns the exact cache key currently being simulated by background prewarm, if any. */
export function getActiveBackgroundSimKey(): string | null {
  return activeBackgroundKey;
}

/**
 * Returns `true` if background prewarm is ALREADY computing this exact `cacheKey` right now,
 * allowing a foreground view to share its result via `subscribeSimCache` without launching a
 * duplicate backend simulation.
 */
export function isKeyComputingInBackground(cacheKey: string | null | undefined): boolean {
  return Boolean(cacheKey && activeBackgroundKey === cacheKey);
}

/** Subscribe to changes in the active background prewarm key (useful to recover if prewarm cancels). */
export function subscribeBackgroundSimKey(listener: BackgroundListener): () => void {
  backgroundListeners.add(listener);
  return () => {
    backgroundListeners.delete(listener);
  };
}

/** Sets a background key outside a managed prewarm step. */
export function setActiveBackgroundSimKey(key: string | null): void {
  activeBackgroundOwner = null;
  publishBackgroundKey(key);
}

function publishBackgroundKey(key: string | null): void {
  if (activeBackgroundKey === key) return;
  activeBackgroundKey = key;
  notifyBackgroundListeners();
}

/**
 * Only the current owner may clear a background key when its asynchronous step ends.
 * No-ops safely when a foreground simulation already holds priority so background work
 * never publishes a key over an active foreground run.
 */
export function beginBackgroundSim(key: string): () => void {
  if (hasActiveForegroundSim()) {
    return () => {};
  }
  const owner = Symbol(key);
  activeBackgroundOwner = owner;
  publishBackgroundKey(key);
  return () => {
    if (activeBackgroundOwner === owner) {
      setActiveBackgroundSimKey(null);
    }
  };
}

/** Registers the app-level background prewarm pause/resume controller. */
export function registerBackgroundPrewarmController(
  controller: BackgroundController,
): () => void {
  backgroundController = controller;
  return () => {
    if (backgroundController === controller) {
      backgroundController = null;
    }
  };
}

/**
 * Acquires foreground simulation priority for a user-initiated / currently-viewed simulation.
 * Requests a pause of lower-priority prewarm and resumes it after all foreground
 * callers release priority.
 */
export function acquireForegroundSim(): ForegroundReleaseFn {
  clearResumeTimer();
  const token = Symbol("fg-sim");
  const wasEmpty = activeForegroundTokens.size === 0;
  activeForegroundTokens.add(token);

  if (wasEmpty) {
    setActiveBackgroundSimKey(null);
    backgroundController?.onPause();
  }

  let released = false;
  return () => {
    if (released) return;
    released = true;
    activeForegroundTokens.delete(token);
    if (activeForegroundTokens.size === 0) {
      clearResumeTimer();
      resumeTimer = setTimeout(() => {
        resumeTimer = null;
        if (activeForegroundTokens.size === 0) {
          backgroundController?.onResume();
        }
      }, RESUME_GRACE_MS);
    }
  };
}

/** Resets coordinator state cleanly (used in test setup/teardown). */
export function resetSimScheduler(): void {
  clearResumeTimer();
  activeForegroundTokens.clear();
  activeBackgroundKey = null;
  activeBackgroundOwner = null;
  backgroundController = null;
  backgroundListeners.clear();
}
