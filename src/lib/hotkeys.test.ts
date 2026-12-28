import { describe, expect, it } from "vitest";

import { isFindShortcut } from "./hotkeys";

describe("isFindShortcut", () => {
  it("matches Ctrl+F in the Latin layout", () => {
    const event = new KeyboardEvent("keydown", {
      key: "f",
      code: "KeyF",
      ctrlKey: true,
    });
    expect(isFindShortcut(event)).toBe(true);
  });

  it("matches Ctrl+F in the Russian layout by physical key code", () => {
    const event = new KeyboardEvent("keydown", {
      key: "а",
      code: "KeyF",
      ctrlKey: true,
    });
    expect(isFindShortcut(event)).toBe(true);
  });

  it("supports Cmd+F and a key fallback when the code is missing", () => {
    expect(
      isFindShortcut({
        key: "f",
        code: "",
        ctrlKey: false,
        metaKey: true,
        altKey: false,
        shiftKey: false,
      }),
    ).toBe(true);
  });

  it("ignores other combinations", () => {
    expect(
      isFindShortcut(new KeyboardEvent("keydown", { key: "а", code: "KeyF" })),
    ).toBe(false);
    expect(
      isFindShortcut(
        new KeyboardEvent("keydown", { key: "f", code: "KeyF", ctrlKey: true, shiftKey: true }),
      ),
    ).toBe(false);
    expect(
      isFindShortcut(
        new KeyboardEvent("keydown", { key: "f", code: "KeyF", ctrlKey: true, altKey: true }),
      ),
    ).toBe(false);
    expect(
      isFindShortcut(new KeyboardEvent("keydown", { key: "g", code: "KeyG", ctrlKey: true })),
    ).toBe(false);
  });
});
