import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach } from "vitest";

// jsdom has no layout, so it has no ResizeObserver; a Radix switch inside a form needs one.
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

afterEach(cleanup);

// jsdom has no layout, so it does not implement scrolling to an element.
if ("Element" in globalThis) Element.prototype.scrollIntoView = () => {};
