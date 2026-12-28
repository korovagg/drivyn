import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { MODAL_EXIT_MS, usePresence } from "./usePresence";

describe("usePresence", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("stays mounted while closing, then unmounts after the exit animation", () => {
    vi.useFakeTimers();
    const { result, rerender } = renderHook(({ open }) => usePresence(open), {
      initialProps: { open: true },
    });
    expect(result.current).toEqual({ mounted: true, closing: false });

    rerender({ open: false });
    expect(result.current).toEqual({ mounted: true, closing: true });

    act(() => {
      vi.advanceTimersByTime(MODAL_EXIT_MS);
    });
    expect(result.current).toEqual({ mounted: false, closing: false });
  });

  it("cancels the exit when reopened and starts unmounted when initially closed", () => {
    vi.useFakeTimers();
    const closed = renderHook(({ open }) => usePresence(open), {
      initialProps: { open: false },
    });
    expect(closed.result.current).toEqual({ mounted: false, closing: false });

    const { result, rerender } = renderHook(({ open }) => usePresence(open), {
      initialProps: { open: true },
    });
    rerender({ open: false });
    expect(result.current).toEqual({ mounted: true, closing: true });

    rerender({ open: true });
    expect(result.current).toEqual({ mounted: true, closing: false });

    act(() => {
      vi.advanceTimersByTime(MODAL_EXIT_MS * 2);
    });
    expect(result.current).toEqual({ mounted: true, closing: false });
  });

  it("mounts when opened after starting closed", () => {
    vi.useFakeTimers();
    const { result, rerender } = renderHook(({ open }) => usePresence(open), {
      initialProps: { open: false },
    });
    rerender({ open: true });
    expect(result.current).toEqual({ mounted: true, closing: false });
  });
});
