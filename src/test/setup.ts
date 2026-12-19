import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach, beforeEach } from "vitest";
import { clearSimCache } from "../lib/simCache";
import { resetSimScheduler } from "../lib/simScheduler";

// jsdom does not implement HTMLDialogElement.prototype.showModal / close natively.
if (typeof HTMLDialogElement !== "undefined") {
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function showModal() {
      this.setAttribute("open", "");
    };
  }
  if (!HTMLDialogElement.prototype.close) {
    HTMLDialogElement.prototype.close = function close(returnValue?: string) {
      if (returnValue !== undefined) {
        this.returnValue = returnValue;
      }
      if (this.hasAttribute("open")) {
        this.removeAttribute("open");
        this.dispatchEvent(new Event("close"));
      }
    };
  }
}

// jsdom does not implement ResizeObserver or DOMMatrixReadOnly (needed by @xyflow/react).
if (typeof globalThis.ResizeObserver === "undefined") {
  globalThis.ResizeObserver = class ResizeObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
}

if (typeof globalThis.DOMMatrixReadOnly === "undefined") {
  globalThis.DOMMatrixReadOnly = class DOMMatrixReadOnly {
    m22 = 1;
    constructor() {}
  } as unknown as typeof DOMMatrixReadOnly;
}

beforeEach(() => {
  clearSimCache();
  resetSimScheduler();
  try {
    window.localStorage?.removeItem("mi2.rankings.excludedMobs.v1");
  } catch {
    // ignore
  }
});

afterEach(() => {
  cleanup();
  clearSimCache();
  resetSimScheduler();
  try {
    window.localStorage?.removeItem("mi2.rankings.excludedMobs.v1");
  } catch {
    // ignore
  }
});
