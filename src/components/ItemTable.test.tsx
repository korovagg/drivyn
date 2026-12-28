import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import i18n from "../i18n";
import type { RowState, UpToDateItem, UpdateItem } from "../lib/ipc";
import { ItemTable } from "./ItemTable";

const updateItems: UpdateItem[] = [
  {
    id: "winget:Zeta",
    kind: "software",
    source: "winget",
    category: "software",
    name: "Zeta App",
    installedVersion: "1.0",
    availableVersion: "2.0",
    releaseDate: null,
    sizeBytes: null,
    detailsUrl: null,
    installKind: { type: "winget" },
  },
  {
    id: "winget:Alpha",
    kind: "software",
    source: "winget",
    category: "software",
    name: "Alpha App",
    installedVersion: "1.0",
    availableVersion: "1.1",
    releaseDate: null,
    sizeBytes: null,
    detailsUrl: null,
    installKind: { type: "winget" },
  },
];

const upToDateItems: UpToDateItem[] = [
  {
    kind: "driver",
    source: "nvidia",
    category: "gpu",
    name: "Bravo Driver",
    installedVersion: "582.78",
    latestVersion: "582.78",
    updatedAt: "2026-12-01",
  },
  {
    kind: "software",
    source: "winget",
    category: "software",
    name: "Alpha Program",
    installedVersion: "4.0",
    latestVersion: "4.0",
    updatedAt: "2026-12-27T10:00:00Z",
  },
];

function renderTable(rowStates: Record<string, RowState> = {}, revealUpToDate = 0) {
  return render(
    <ItemTable
      items={updateItems}
      upToDate={upToDateItems}
      selected={new Set()}
      rowStates={rowStates}
      busy={false}
      revealUpToDate={revealUpToDate}
      onToggle={vi.fn()}
      onToggleAll={vi.fn()}
      onOpenDetails={vi.fn()}
      onIgnore={vi.fn()}
      onRetry={vi.fn()}
    />,
  );
}

function upToDateNames(container: HTMLElement): string[] {
  return [...container.querySelectorAll(".tbody-current .row-current .item-name")].map(
    (node) => node.textContent ?? "",
  );
}

describe("ItemTable", () => {
  beforeEach(async () => {
    await i18n.changeLanguage("en");
  });

  afterEach(() => {
    cleanup();
  });

  it("shows the update date for up-to-date items", () => {
    renderTable();
    expect(screen.getByText("Updated Dec 1, 2026")).toBeInTheDocument();
    expect(screen.getByText("Updated Dec 27, 2026")).toBeInTheDocument();
  });

  it("sorts the up-to-date section with the table column headers", async () => {
    const user = userEvent.setup();
    const { container } = renderTable();
    expect(upToDateNames(container)).toEqual(["Bravo Driver", "Alpha Program"]);

    await user.click(screen.getByRole("button", { name: "Sort by Name" }));
    expect(upToDateNames(container)).toEqual(["Alpha Program", "Bravo Driver"]);
    expect(screen.getByRole("button", { name: "Sort by Name" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Sort by Name" }));
    expect(upToDateNames(container)).toEqual(["Bravo Driver", "Alpha Program"]);
  });

  it("collapses and expands both sections", async () => {
    const user = userEvent.setup();
    renderTable();

    const updatesToggle = screen.getByRole("button", { name: /Updates/ });
    const upToDateToggle = screen.getByRole("button", { name: /Up to date/ });
    expect(updatesToggle).toHaveAttribute("aria-expanded", "true");
    expect(upToDateToggle).toHaveAttribute("aria-expanded", "true");

    await user.click(updatesToggle);
    expect(updatesToggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Alpha App")).not.toBeInTheDocument();
    expect(screen.getByText("Alpha Program")).toBeInTheDocument();

    await user.click(upToDateToggle);
    expect(upToDateToggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Alpha Program")).not.toBeInTheDocument();

    await user.click(upToDateToggle);
    expect(upToDateToggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("Alpha Program")).toBeInTheDocument();
  });

  it("reveals the up-to-date section when updated items move into it", async () => {
    const user = userEvent.setup();
    const { rerender } = renderTable();
    const upToDateToggle = screen.getByRole("button", { name: /Up to date/ });
    await user.click(upToDateToggle);
    expect(upToDateToggle).toHaveAttribute("aria-expanded", "false");

    rerender(
      <ItemTable
        items={updateItems}
        upToDate={upToDateItems}
        selected={new Set()}
        rowStates={{}}
        busy={false}
        revealUpToDate={1}
        onToggle={vi.fn()}
        onToggleAll={vi.fn()}
        onOpenDetails={vi.fn()}
        onIgnore={vi.fn()}
        onRetry={vi.fn()}
      />,
    );
    expect(screen.getByRole("button", { name: /Up to date/ })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    expect(screen.getByText("Alpha Program")).toBeInTheDocument();
  });

  it("renders a proper Retry button for failed items", async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    render(
      <ItemTable
        items={updateItems}
        upToDate={[]}
        selected={new Set()}
        rowStates={{
          "winget:Zeta": {
            result: "failed",
            error: { code: "winget_installer_failed", params: { code: "6" } },
          },
        }}
        busy={false}
        onToggle={vi.fn()}
        onToggleAll={vi.fn()}
        onOpenDetails={vi.fn()}
        onIgnore={vi.fn()}
        onRetry={onRetry}
      />,
    );
    const retry = screen.getByRole("button", { name: "Retry" });
    expect(retry).toHaveClass("btn", "btn-secondary", "btn-sm");
    expect(screen.getByText(/installer failed \(code 6\)/)).toBeInTheDocument();
    await user.click(retry);
    expect(onRetry).toHaveBeenCalledWith("winget:Zeta");
  });

  it("shows queued status for items waiting in the install queue", () => {
    renderTable({
      "winget:Zeta": { phase: "preparing" },
      "winget:Alpha": { phase: "queued" },
    });
    expect(screen.getByText("Preparing")).toBeInTheDocument();
    expect(screen.getByText("Queued")).toBeInTheDocument();
  });

  it("shows an update-available badge and a chip ignore button before installation", () => {
    renderTable();
    const badges = screen.getAllByText("Update available");
    expect(badges).toHaveLength(2);
    for (const badge of badges) {
      expect(badge).toHaveClass("pill", "pill-update");
    }
    for (const button of screen.getAllByRole("button", { name: "Ignore" })) {
      expect(button).toHaveClass("chip-btn");
    }
  });

  it("renders catalog-sourced updates and up-to-date devices", () => {
    const catalogUpdate: UpdateItem = {
      id: "catalog:ven_10ec&dev_8168",
      kind: "driver",
      source: "catalog",
      category: "network",
      name: "Realtek PCIe GbE Family Controller",
      installedVersion: "10.50.0.1",
      availableVersion: "10.79.50.1003",
      releaseDate: "2025-10-02",
      sizeBytes: 598000,
      detailsUrl:
        "https://www.catalog.update.microsoft.com/ScopedViewInline.aspx?updateid=guid",
      installKind: { type: "catalog_driver" },
    };
    const catalogCurrent: UpToDateItem = {
      kind: "driver",
      source: "catalog",
      category: "audio",
      name: "Realtek High Definition Audio",
      installedVersion: "6.0.9618.1",
      latestVersion: "6.0.9618.1",
    };
    render(
      <ItemTable
        items={[catalogUpdate]}
        upToDate={[catalogCurrent]}
        selected={new Set()}
        rowStates={{}}
        busy={false}
        onToggle={vi.fn()}
        onToggleAll={vi.fn()}
        onOpenDetails={vi.fn()}
        onIgnore={vi.fn()}
        onRetry={vi.fn()}
      />,
    );
    expect(screen.getByText("Realtek PCIe GbE Family Controller")).toBeInTheDocument();
    expect(screen.getByText("10.79.50.1003")).toBeInTheDocument();
    expect(screen.getByText("Realtek High Definition Audio")).toBeInTheDocument();
    const badges = screen.getAllByText("Microsoft Update Catalog");
    expect(badges).toHaveLength(2);
    for (const badge of badges) {
      expect(badge).toHaveClass("badge", "badge-catalog");
    }
  });
});
