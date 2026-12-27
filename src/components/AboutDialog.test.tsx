import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import i18n from "../i18n";
import { AboutDialog } from "./AboutDialog";

describe("AboutDialog", () => {
  beforeEach(async () => {
    await i18n.changeLanguage("en");
  });

  afterEach(() => {
    cleanup();
  });

  it("renders nothing when closed", () => {
    render(
      <AboutDialog open={false} appVersion="1.2.3" onClose={() => {}} onOpen={() => {}} />,
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("shows version, developer and links, then closes on Escape", async () => {
    const user = userEvent.setup();
    const onOpen = vi.fn();
    const onClose = vi.fn();
    render(<AboutDialog open appVersion="1.2.3" onClose={onClose} onOpen={onOpen} />);

    expect(screen.getByRole("dialog", { name: "About Drivyn" })).toBeInTheDocument();
    expect(screen.getByText("v1.2.3")).toBeInTheDocument();
    expect(screen.getByText(/Korowin \//)).toBeInTheDocument();
    expect(screen.getByText("Developer website")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "@korovagg" }));
    expect(onOpen).toHaveBeenLastCalledWith("https://github.com/korovagg");

    await user.click(screen.getByRole("button", { name: "korowin.win" }));
    expect(onOpen).toHaveBeenLastCalledWith("https://korowin.win");

    await user.click(screen.getByRole("button", { name: "github.com/korovagg/drivyn" }));
    expect(onOpen).toHaveBeenLastCalledWith("https://github.com/korovagg/drivyn");

    await user.click(screen.getByRole("button", { name: "MIT" }));
    expect(onOpen).toHaveBeenLastCalledWith("https://github.com/korovagg/drivyn/blob/main/LICENSE");

    await user.click(screen.getByRole("button", { name: "Privacy and network endpoints" }));
    expect(onOpen).toHaveBeenLastCalledWith(
      "https://github.com/korovagg/drivyn#privacy-and-network-endpoints",
    );

    await user.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
