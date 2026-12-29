import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";

export type Tab = "drivers" | "software";

interface TabsBarProps {
  tab: Tab;
  driversCount: number;
  softwareCount: number;
  query: string;
  searchDisabled: boolean;
  searchInputRef: RefObject<HTMLInputElement | null>;
  onTabChange: (tab: Tab) => void;
  onQueryChange: (query: string) => void;
}

/** Tab pills with the sliding indicator plus the search field (Ctrl+F focuses it in App). */
export function TabsBar({
  tab,
  driversCount,
  softwareCount,
  query,
  searchDisabled,
  searchInputRef,
  onTabChange,
  onQueryChange,
}: TabsBarProps) {
  const { t, i18n } = useTranslation();
  const tabsRef = useRef<HTMLElement>(null);
  const [tabIndicator, setTabIndicator] = useState<{ left: number; width: number } | null>(null);

  // Slide the active pill behind the selected tab; the indicator width follows the label and
  // count so it stays aligned when the language or counters change.
  useLayoutEffect(() => {
    const nav = tabsRef.current;
    if (!nav) {
      return;
    }
    const measure = () => {
      const active = nav.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
      if (!active) {
        setTabIndicator(null);
        return;
      }
      const navRect = nav.getBoundingClientRect();
      const activeRect = active.getBoundingClientRect();
      const next = {
        left: activeRect.left - navRect.left - nav.clientLeft,
        width: activeRect.width,
      };
      setTabIndicator((previous) =>
        previous && previous.left === next.left && previous.width === next.width
          ? previous
          : next,
      );
    };
    measure();
    const observer =
      typeof ResizeObserver !== "undefined" ? new ResizeObserver(measure) : null;
    observer?.observe(nav);
    window.addEventListener("resize", measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [tab, i18n.language, driversCount, softwareCount]);

  return (
    <div className="tabsbar">
      <nav className="tabs" role="tablist" aria-label={t("app.name")} ref={tabsRef}>
        {tabIndicator && tabIndicator.width > 0 ? (
          <span
            className="tab-indicator"
            aria-hidden="true"
            style={{
              width: tabIndicator.width,
              transform: `translateX(${tabIndicator.left}px)`,
            }}
          />
        ) : null}
        <button
          type="button"
          role="tab"
          id="tab-drivers"
          aria-selected={tab === "drivers"}
          aria-controls="items-panel"
          className={tab === "drivers" ? "tab tab-active" : "tab"}
          onClick={() => onTabChange("drivers")}
        >
          {t("tabs.drivers")}
          <span className="tab-count" key={driversCount}>
            {driversCount}
          </span>
        </button>
        <button
          type="button"
          role="tab"
          id="tab-software"
          aria-selected={tab === "software"}
          aria-controls="items-panel"
          className={tab === "software" ? "tab tab-active" : "tab"}
          onClick={() => onTabChange("software")}
        >
          {t("tabs.software")}
          <span className="tab-count" key={softwareCount}>
            {softwareCount}
          </span>
        </button>
      </nav>
      <div className="search" role="search">
        <svg
          className="search-icon"
          viewBox="0 0 24 24"
          width="15"
          height="15"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <circle cx="11" cy="11" r="7" />
          <path d="m20 20-3.5-3.5" />
        </svg>
        <input
          ref={searchInputRef}
          type="search"
          className="search-input"
          placeholder={t("search.placeholder")}
          aria-label={t("search.placeholder")}
          value={query}
          disabled={searchDisabled}
          onChange={(event) => onQueryChange(event.target.value)}
        />
        {!query ? (
          <kbd className="search-kbd" aria-hidden="true">
            Ctrl+F
          </kbd>
        ) : null}
        {query ? (
          <button
            type="button"
            className="search-clear"
            aria-label={t("search.clear")}
            title={t("search.clear")}
            onClick={() => onQueryChange("")}
          >
            ✕
          </button>
        ) : null}
      </div>
    </div>
  );
}
