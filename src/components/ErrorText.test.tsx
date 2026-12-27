import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import i18n from "../i18n";
import { ErrorText } from "./ErrorText";

describe("ErrorText", () => {
  beforeEach(async () => {
    await i18n.changeLanguage("en");
  });

  afterEach(() => {
    cleanup();
  });

  it("shows only the localized message when there is no detail", () => {
    render(<ErrorText error={{ code: "internal" }} showDetail />);
    expect(screen.getByText("An internal error occurred.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Details" })).not.toBeInTheDocument();
  });

  it("opens the raw details in a modal dialog and closes it", async () => {
    const user = userEvent.setup();
    const detail = "winget exited with 0x8A150006:\nInstaller failed with exit code: 1";
    render(
      <ErrorText
        error={{
          code: "winget_installer_failed",
          params: { code: "0x8A150006" },
          detail,
        }}
        showDetail
      />,
    );
    expect(screen.getByText(/The program's installer failed/)).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Details" }));
    expect(screen.getByRole("dialog", { name: "Error details" })).toBeInTheDocument();
    expect(screen.getByText(/Installer failed with exit code: 1/)).toBeInTheDocument();

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Details" }));
    await user.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("keeps the detail hidden when showDetail is false", () => {
    render(<ErrorText error={{ code: "internal", detail: "raw output" }} />);
    expect(screen.queryByRole("button", { name: "Details" })).not.toBeInTheDocument();
    expect(screen.queryByText("raw output")).not.toBeInTheDocument();
  });
});
