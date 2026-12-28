import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import i18n from "../i18n";
import { TOAST_EXIT_MS, TOAST_TTL_MS, Toasts } from "./Toasts";

describe("Toasts", () => {
  beforeEach(async () => {
    await i18n.changeLanguage("en");
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("renders all lines, plays the exit animation and removes itself after the timeout", () => {
    vi.useFakeTimers();
    const onDismiss = vi.fn();
    render(
      <Toasts
        toasts={[{ id: 7, tone: "ok", lines: ["Drivers backed up", "Restore point created"] }]}
        onDismiss={onDismiss}
      />,
    );
    expect(screen.getByText("Drivers backed up")).toBeInTheDocument();
    expect(screen.getByText("Restore point created")).toBeInTheDocument();
    const toast = screen.getByText("Drivers backed up").closest(".toast");
    expect(toast).toHaveClass("toast", "toast-ok");
    expect(toast).not.toHaveClass("toast-leaving");
    expect(toast?.querySelector(".toast-progress")).toBeInTheDocument();
    expect(onDismiss).not.toHaveBeenCalled();
    act(() => {
      vi.advanceTimersByTime(TOAST_TTL_MS);
    });
    expect(toast).toHaveClass("toast-leaving");
    expect(onDismiss).not.toHaveBeenCalled();
    act(() => {
      vi.advanceTimersByTime(TOAST_EXIT_MS);
    });
    expect(onDismiss).toHaveBeenCalledWith(7);
  });

  it("animates out when dismissed with its close button", () => {
    vi.useFakeTimers();
    const onDismiss = vi.fn();
    render(
      <Toasts toasts={[{ id: 3, tone: "info", lines: ["Copied"] }]} onDismiss={onDismiss} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.getByText("Copied").closest(".toast")).toHaveClass("toast-leaving");
    expect(onDismiss).not.toHaveBeenCalled();
    act(() => {
      vi.advanceTimersByTime(TOAST_EXIT_MS);
    });
    expect(onDismiss).toHaveBeenCalledWith(3);
  });
});
