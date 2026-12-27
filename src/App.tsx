import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { getVersion } from "@tauri-apps/api/app";

import { ErrorText } from "./components/ErrorText";
import { ItemTable } from "./components/ItemTable";
import { SettingsDialog } from "./components/SettingsDialog";
import {
  applyLanguageSetting,
  normalizeLanguageSetting,
  readLanguageSetting,
  type LanguageSetting,
} from "./i18n";
import { applyThemeSetting, readThemeSetting, type ThemeSetting } from "./theme";
import {
  EVENTS,
  checkUpdates,
  installItems,
  onEvent,
  openUrl,
  rebootNow,
  type AppError,
  type ItemResult,
  type JobProgress,
  type RowState,
  type SafetyReport,
  type ScanProgress,
  type ScanResult,
  type Source,
  type UpToDateItem,
} from "./lib/ipc";
import { matchesQuery } from "./lib/search";
import { useAppUpdater } from "./lib/useAppUpdater";

const REPO_URL = "https://github.com/korovagg/drivyn";
const MAX_LOG_LINES = 500;
const STARTUP_UPDATE_DELAY_MS = 5000;

function asAppError(error: unknown): AppError {
  if (error && typeof error === "object" && "code" in error) {
    return error as AppError;
  }
  return { code: "internal", detail: typeof error === "string" ? error : undefined };
}

const FINAL_PHASES: ReadonlySet<string> = new Set(["done", "failed", "skipped"]);

type Tab = "drivers" | "software";

export default function App() {
  const { t } = useTranslation();
  const updater = useAppUpdater();
  const { checkForUpdates } = updater;

  const [tab, setTab] = useState<Tab>("drivers");
  const [languageSetting, setLanguageSetting] = useState<LanguageSetting>(() =>
    readLanguageSetting(),
  );
  const [themeSetting, setThemeSetting] = useState<ThemeSetting>(() => readThemeSetting());
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [scan, setScan] = useState<ScanResult | null>(null);
  const [scanning, setScanning] = useState(false);
  const [scanningSources, setScanningSources] = useState<Source[]>([]);
  const [scanError, setScanError] = useState<AppError | null>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [rowStates, setRowStates] = useState<Record<string, RowState>>({});
  const [jobRunning, setJobRunning] = useState(false);
  const [jobError, setJobError] = useState<AppError | null>(null);
  const [safety, setSafety] = useState<SafetyReport | null>(null);
  const [rebootNeeded, setRebootNeeded] = useState(false);
  const [rebootError, setRebootError] = useState<AppError | null>(null);
  const [logs, setLogs] = useState<string[]>([]);
  const [logOpen, setLogOpen] = useState(false);
  const [appVersion, setAppVersion] = useState("");
  const logEndRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    void getVersion()
      .then((version) => setAppVersion(version))
      .catch(() => setAppVersion(""));
  }, []);

  // Backend events: scan progress, per-item job progress, results, safety report and log lines.
  useEffect(() => {
    const unlisteners: Array<() => void> = [];
    let disposed = false;

    const register = async () => {
      const unlistenScan = await onEvent<ScanProgress>(EVENTS.scanProgress, (progress) => {
        setScanningSources((current) => {
          if (progress.state === "started") {
            return current.includes(progress.source) ? current : [...current, progress.source];
          }
          return current.filter((source) => source !== progress.source);
        });
      });
      const unlistenJob = await onEvent<JobProgress>(EVENTS.jobProgress, (progress) => {
        setRowStates((previous) => {
          const current = previous[progress.id] ?? {};
          if (FINAL_PHASES.has(progress.phase)) {
            return {
              ...previous,
              [progress.id]: {
                ...current,
                phase: progress.phase,
                percent: null,
                messageCode: null,
                messageParam: null,
                error: progress.error ?? current.error ?? null,
              },
            };
          }
          return {
            ...previous,
            [progress.id]: {
              ...current,
              phase: progress.phase,
              percent: progress.percent ?? current.percent ?? null,
              messageCode: progress.messageCode,
              messageParam: progress.messageParam,
              error: null,
            },
          };
        });
      });
      const unlistenFinished = await onEvent<ItemResult>(EVENTS.itemFinished, (result) => {
        setRowStates((previous) => {
          const current = previous[result.id] ?? {};
          return {
            ...previous,
            [result.id]: {
              ...current,
              phase: undefined,
              percent: null,
              messageCode: null,
              messageParam: null,
              result: result.status,
              error: result.error ?? current.error ?? null,
            },
          };
        });
      });
      const unlistenSafety = await onEvent<SafetyReport>(EVENTS.safetyReport, (report) => {
        setSafety(report);
      });
      const unlistenLog = await onEvent<string>(EVENTS.logLine, (line) => {
        setLogs((previous) => {
          const next = [...previous, line];
          return next.length > MAX_LOG_LINES ? next.slice(next.length - MAX_LOG_LINES) : next;
        });
      });
      const all = [unlistenScan, unlistenJob, unlistenFinished, unlistenSafety, unlistenLog];
      if (disposed) {
        all.forEach((unlisten) => unlisten());
        return;
      }
      unlisteners.push(...all);
    };

    void register();
    return () => {
      disposed = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, []);

  // Non-blocking self-update check a few seconds after startup (failures stay silent).
  useEffect(() => {
    const timer = window.setTimeout(() => {
      void checkForUpdates(false);
    }, STARTUP_UPDATE_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [checkForUpdates]);

  useEffect(() => {
    if (logOpen) {
      logEndRef.current?.scrollIntoView({ block: "end" });
    }
  }, [logs, logOpen]);

  const runScan = useCallback(async () => {
    if (scanning || jobRunning) {
      return;
    }
    setScanning(true);
    setScanError(null);
    setScanningSources([]);
    setQuery("");
    setLogs([]);
    setRowStates({});
    setSelected(new Set());
    setSafety(null);
    setRebootNeeded(false);
    setRebootError(null);
    setJobError(null);
    try {
      const result = await checkUpdates();
      setScan(result);
      const driverCount = result.items.filter((item) => item.kind === "driver").length;
      const softwareCount = result.items.length - driverCount;
      if (driverCount === 0 && softwareCount > 0) {
        setTab("software");
      } else if (softwareCount === 0 && driverCount > 0) {
        setTab("drivers");
      }
    } catch (error) {
      setScanError(asAppError(error));
    } finally {
      setScanning(false);
      setScanningSources([]);
    }
  }, [scanning, jobRunning]);

  const items = scan?.items ?? [];
  const upToDateAll = useMemo(() => scan?.upToDate ?? [], [scan]);
  const drivers = useMemo(() => items.filter((item) => item.kind === "driver"), [items]);
  const software = useMemo(() => items.filter((item) => item.kind === "software"), [items]);
  const driversUpToDate = useMemo(
    () => upToDateAll.filter((item) => item.kind === "driver"),
    [upToDateAll],
  );
  const softwareUpToDate = useMemo(
    () => upToDateAll.filter((item) => item.kind === "software"),
    [upToDateAll],
  );
  const visible = tab === "drivers" ? drivers : software;
  const visibleUpToDate = tab === "drivers" ? driversUpToDate : softwareUpToDate;

  // Search filters the current tab: available updates and "up to date" rows by name, version,
  // category label and source label.
  const normalizedQuery = query.trim();
  const filteredVisible = useMemo(() => {
    if (!normalizedQuery) {
      return visible;
    }
    return visible.filter((item) =>
      matchesQuery(
        [
          item.name,
          item.installedVersion,
          item.availableVersion,
          item.source,
          t(`sources.${item.source}`),
          item.category,
          t(`categories.${item.category}`, { defaultValue: item.category }),
        ],
        normalizedQuery,
      ),
    );
  }, [visible, normalizedQuery, t]);
  const filteredUpToDate = useMemo(() => {
    if (!normalizedQuery) {
      return visibleUpToDate;
    }
    return visibleUpToDate.filter((item) =>
      matchesQuery(
        [
          item.name,
          item.installedVersion,
          item.latestVersion,
          item.source,
          t(`sources.${item.source}`),
          item.category,
          t(`categories.${item.category}`, { defaultValue: item.category }),
        ],
        normalizedQuery,
      ),
    );
  }, [visibleUpToDate, normalizedQuery, t]);
  const selectedIds = useMemo(
    () => items.filter((item) => selected.has(item.id)).map((item) => item.id),
    [items, selected],
  );

  const busy = scanning || jobRunning;

  const toggle = useCallback(
    (id: string) => {
      if (jobRunning) {
        return;
      }
      setSelected((previous) => {
        const next = new Set(previous);
        if (next.has(id)) {
          next.delete(id);
        } else {
          next.add(id);
        }
        return next;
      });
    },
    [jobRunning],
  );

  const toggleAll = useCallback(
    (ids: string[], checked: boolean) => {
      if (jobRunning) {
        return;
      }
      setSelected((previous) => {
        const next = new Set(previous);
        for (const id of ids) {
          if (checked) {
            next.add(id);
          } else {
            next.delete(id);
          }
        }
        return next;
      });
    },
    [jobRunning],
  );

  const runInstall = useCallback(async () => {
    if (selectedIds.length === 0 || jobRunning || scanning) {
      return;
    }
    setJobRunning(true);
    setJobError(null);
    setSafety(null);
    setRebootNeeded(false);
    setRebootError(null);
    setRowStates((previous) => {
      const next = { ...previous };
      for (const id of selectedIds) {
        next[id] = {};
      }
      return next;
    });
    try {
      const summary = await installItems(selectedIds);
      setSafety(summary.safety);
      setRebootNeeded(summary.rebootRequired);
      // Move successfully installed items into the "up to date" section right away, so the
      // update list never keeps a package that was just updated.
      const doneIds = new Set(
        summary.results.filter((result) => result.status === "done").map((result) => result.id),
      );
      if (doneIds.size > 0) {
        setScan((previous) => {
          if (!previous) {
            return previous;
          }
          const moved: UpToDateItem[] = previous.items
            .filter((item) => doneIds.has(item.id))
            .map((item) => ({
              kind: item.kind,
              source: item.source,
              category: item.category,
              name: item.name,
              installedVersion: item.availableVersion,
              latestVersion: item.availableVersion,
            }));
          return {
            ...previous,
            items: previous.items.filter((item) => !doneIds.has(item.id)),
            upToDate: [...moved, ...previous.upToDate],
          };
        });
      }
      setSelected((previous) => {
        const next = new Set(previous);
        for (const result of summary.results) {
          if (result.status === "done" || result.status === "skipped") {
            next.delete(result.id);
          }
        }
        return next;
      });
      setRowStates((previous) => {
        const next = { ...previous };
        for (const result of summary.results) {
          const current = next[result.id] ?? {};
          next[result.id] = {
            ...current,
            phase: undefined,
            percent: null,
            messageCode: null,
            messageParam: null,
            result: result.status,
            error: result.error ?? current.error ?? null,
          };
        }
        return next;
      });
    } catch (error) {
      setJobError(asAppError(error));
    } finally {
      setJobRunning(false);
    }
  }, [selectedIds, jobRunning, scanning]);

  const onReboot = useCallback(async () => {
    setRebootError(null);
    try {
      await rebootNow();
    } catch (error) {
      setRebootError(asAppError(error));
    }
  }, []);

  const onOpen = useCallback((url: string) => {
    void openUrl(url).catch((error) => setJobError(asAppError(error)));
  }, []);

  const onLanguage = useCallback((value: string) => {
    const setting = normalizeLanguageSetting(value);
    setLanguageSetting(setting);
    applyLanguageSetting(setting);
  }, []);

  const onTheme = useCallback((value: ThemeSetting) => {
    setThemeSetting(value);
    applyThemeSetting(value);
  }, []);

  const onCloseSettings = useCallback(() => setSettingsOpen(false), []);

  const update = updater.state;
  const showUpdateBanner =
    update.status === "available" ||
    update.status === "downloading" ||
    update.status === "installing" ||
    (update.status === "error" && update.manual === true);
  const showUpdateInfo = update.status === "upToDate" && update.manual === true;
  const updateBusy =
    update.status === "checking" || update.status === "downloading" || update.status === "installing";

  return (
    <div className="app">
      <header className="header">
        <div className="brand">
          <div className="brand-icon" aria-hidden="true">
            <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round">
              <path d="M12 3v11" />
              <path d="M7 10l5 5 5-5" />
              <path d="M5 20h14" />
            </svg>
          </div>
          <div>
            <h1>{t("app.name")}</h1>
            <p>{t("app.tagline")}</p>
          </div>
        </div>
        <div className="header-actions">
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => setSettingsOpen(true)}
            aria-haspopup="dialog"
          >
            <svg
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
              <circle cx="12" cy="12" r="3" />
              <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
            </svg>
            {t("settings.open")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void runScan()}
            disabled={busy}
          >
            {scanning ? t("actions.checking") : t("actions.check")}
          </button>
        </div>
      </header>

      <div className="banners">
        {showUpdateBanner ? (
          <div
            className={`banner ${update.status === "error" ? "banner-warn" : "banner-info"}`}
            role="status"
          >
            <div className="banner-text">
              {update.status === "available" ? (
                <strong>{t("updater.available", { version: update.version ?? "" })}</strong>
              ) : null}
              {update.status === "downloading" ? (
                <span>
                  {typeof update.percent === "number"
                    ? t("updater.downloading", {
                        version: update.version ?? "",
                        percent: update.percent,
                      })
                    : t("updater.downloadingIndeterminate", { version: update.version ?? "" })}
                </span>
              ) : null}
              {update.status === "installing" ? <span>{t("updater.installing")}</span> : null}
              {update.status === "error" ? <span>{t("updater.checkFailed")}</span> : null}
            </div>
            <div className="banner-actions">
              {update.status === "available" ? (
                <>
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    onClick={() => void updater.installUpdate()}
                  >
                    {t("actions.installAndRestart")}
                  </button>
                  <button type="button" className="btn btn-ghost btn-sm" onClick={updater.dismiss}>
                    {t("actions.later")}
                  </button>
                </>
              ) : null}
              {update.status === "error" ? (
                <>
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    onClick={() => onOpen(`${REPO_URL}/releases`)}
                  >
                    {t("actions.openReleases")}
                  </button>
                  <button type="button" className="btn btn-ghost btn-sm" onClick={updater.dismiss}>
                    {t("actions.later")}
                  </button>
                </>
              ) : null}
              {update.status === "downloading" && typeof update.percent === "number" ? (
                <div className="bar banner-bar">
                  <div className="bar-fill" style={{ width: `${update.percent}%` }} />
                </div>
              ) : null}
            </div>
          </div>
        ) : null}

        {showUpdateInfo ? (
          <div className="banner banner-ok" role="status">
            <div className="banner-text">{t("updater.upToDate")}</div>
            <div className="banner-actions">
              <button type="button" className="btn btn-ghost btn-sm" onClick={updater.dismiss}>
                {t("actions.dismiss")}
              </button>
            </div>
          </div>
        ) : null}

        {rebootNeeded ? (
          <div className="banner banner-warn" role="alert">
            <div className="banner-text">
              <strong>{t("reboot.required")}</strong>
              {rebootError ? (
                <span className="status-error">
                  <ErrorText error={rebootError} showDetail />
                </span>
              ) : null}
            </div>
            <div className="banner-actions">
              <button type="button" className="btn btn-warn btn-sm" onClick={() => void onReboot()}>
                {t("actions.restartNow")}
              </button>
            </div>
          </div>
        ) : null}

        {safety ? (
          <div
            className={`banner ${safety.backupError ? "banner-bad" : "banner-ok"}`}
            role="status"
          >
            <div className="banner-text">
              {safety.backupError ? (
                <span>
                  {t("safety.backupFailed")} <ErrorText error={safety.backupError} showDetail />
                </span>
              ) : (
                <span>{t("safety.backupDone", { path: safety.backupDir ?? "" })}</span>
              )}
              <span
                className={safety.restorePointError ? "safety-warn" : undefined}
                title={safety.restorePointError?.detail}
              >
                {safety.restorePointError
                  ? t("safety.restorePointFailed")
                  : t("safety.restorePointDone")}
              </span>
            </div>
            <div className="banner-actions">
              <button type="button" className="btn btn-ghost btn-sm" onClick={() => setSafety(null)}>
                {t("actions.dismiss")}
              </button>
            </div>
          </div>
        ) : null}

        {scanError ? (
          <div className="banner banner-bad" role="alert">
            <div className="banner-text">
              <ErrorText error={scanError} showDetail />
            </div>
            <div className="banner-actions">
              <button type="button" className="btn btn-ghost btn-sm" onClick={() => setScanError(null)}>
                {t("actions.dismiss")}
              </button>
            </div>
          </div>
        ) : null}

        {jobError ? (
          <div className="banner banner-bad" role="alert">
            <div className="banner-text">
              <ErrorText error={jobError} showDetail />
            </div>
            <div className="banner-actions">
              <button type="button" className="btn btn-ghost btn-sm" onClick={() => setJobError(null)}>
                {t("actions.dismiss")}
              </button>
            </div>
          </div>
        ) : null}

        {scan?.hardwareError ? (
          <div className="banner banner-warn" role="status">
            <div className="banner-text">
              <span>
                {t("scan.hardwareFailed")}{" "}
                {scan.hardwareError.detail
                  ? t("errors.details", { detail: scan.hardwareError.detail })
                  : null}
              </span>
            </div>
          </div>
        ) : null}

        {scan && scan.sourceErrors.length > 0 ? (
          <div className="banner banner-warn" role="status">
            <div className="banner-text">
              <strong>{t("scan.sourceErrorsTitle")}</strong>
              <ul className="source-errors">
                {scan.sourceErrors.map((entry) => (
                  <li key={entry.source}>
                    <ErrorText
                      error={entry.error}
                      extraParams={{ source: t(`sources.${entry.source}`) }}
                      showDetail
                    />
                  </li>
                ))}
              </ul>
            </div>
          </div>
        ) : null}
      </div>

      <div className="tabsbar">
        <nav className="tabs" role="tablist" aria-label={t("app.name")}>
          <button
            type="button"
            role="tab"
            id="tab-drivers"
            aria-selected={tab === "drivers"}
            aria-controls="items-panel"
            className={tab === "drivers" ? "tab tab-active" : "tab"}
            onClick={() => setTab("drivers")}
          >
            {t("tabs.drivers")}
            <span className="tab-count">{drivers.length}</span>
          </button>
          <button
            type="button"
            role="tab"
            id="tab-software"
            aria-selected={tab === "software"}
            aria-controls="items-panel"
            className={tab === "software" ? "tab tab-active" : "tab"}
            onClick={() => setTab("software")}
          >
            {t("tabs.software")}
            <span className="tab-count">{software.length}</span>
          </button>
        </nav>
        <div className="search" role="search">
          <input
            type="search"
            className="search-input"
            placeholder={t("search.placeholder")}
            aria-label={t("search.placeholder")}
            value={query}
            disabled={!scan || scanning}
            onChange={(event) => setQuery(event.target.value)}
          />
          {query ? (
            <button
              type="button"
              className="search-clear"
              aria-label={t("search.clear")}
              title={t("search.clear")}
              onClick={() => setQuery("")}
            >
              ✕
            </button>
          ) : null}
        </div>
      </div>

      <main
        className="content"
        id="items-panel"
        role="tabpanel"
        aria-labelledby={tab === "drivers" ? "tab-drivers" : "tab-software"}
      >
        {scanning ? (
          <div className="state-card">
            <div className="spinner" aria-hidden="true" />
            <div className="state-title">{t("status.scanning")}</div>
            <ul className="scanning-list">
              {scanningSources.map((source) => (
                <li key={source}>{t("scan.checkingSource", { source: t(`sources.${source}`) })}</li>
              ))}
            </ul>
          </div>
        ) : !scan ? (
          <div className="state-card">
            <div className="state-icon" aria-hidden="true">
              ⇩
            </div>
            <div className="state-title">{t("empty.beforeTitle")}</div>
            <p className="state-hint">{t("empty.beforeHint")}</p>
          </div>
        ) : filteredVisible.length > 0 || filteredUpToDate.length > 0 ? (
          <ItemTable
            items={filteredVisible}
            upToDate={filteredUpToDate}
            selected={selected}
            rowStates={rowStates}
            busy={busy}
            onToggle={toggle}
            onToggleAll={toggleAll}
            onOpenDetails={onOpen}
          />
        ) : normalizedQuery ? (
          <div className="state-card">
            <div className="state-icon" aria-hidden="true">
              ⌕
            </div>
            <div className="state-title">{t("search.noResults")}</div>
            <p className="state-hint">{t("search.noResultsHint")}</p>
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => setQuery("")}>
              {t("search.clear")}
            </button>
          </div>
        ) : (
          <div className="state-card">
            <div className="state-icon state-icon-good" aria-hidden="true">
              ✓
            </div>
            <div className="state-title">
              {tab === "drivers" ? t("empty.driversTitle") : t("empty.softwareTitle")}
            </div>
            <p className="state-hint">
              {tab === "drivers" ? t("empty.driversHint") : t("empty.softwareHint")}
            </p>
          </div>
        )}
      </main>

      <div className="actionbar">
        <div className="actionbar-info">
          {scan ? <span>{t("status.found", { count: items.length })}</span> : null}
          {upToDateAll.length > 0 ? (
            <span>{t("status.upToDate", { count: upToDateAll.length })}</span>
          ) : null}
          {selectedIds.length > 0 ? (
            <span className="selected-count">
              {t("status.selected", { count: selectedIds.length })}
            </span>
          ) : null}
        </div>
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => void runInstall()}
          disabled={selectedIds.length === 0 || busy}
        >
          {jobRunning ? t("actions.installing") : t("actions.install")}
        </button>
      </div>

      <section className="logdrawer">
        <div className="logdrawer-head">
          <button
            type="button"
            className="link-btn"
            onClick={() => setLogOpen((open) => !open)}
            aria-expanded={logOpen}
            aria-controls="log-panel"
          >
            {logOpen ? t("log.hide") : t("log.show")}
            {logs.length > 0 ? ` (${logs.length})` : ""}
          </button>
        </div>
        {logOpen ? (
          <div className="logpanel" id="log-panel" role="log" aria-live="polite">
            {logs.length === 0 ? (
              <div className="muted">{t("log.empty")}</div>
            ) : (
              logs.map((line, index) => (
                <div className="logline" key={`${index}-${line.slice(0, 16)}`}>
                  {line}
                </div>
              ))
            )}
            <div ref={logEndRef} />
          </div>
        ) : null}
      </section>

      <footer className="footer">
        <div className="footer-left">
          <span className="footer-version">
            {appVersion ? t("footer.version", { version: appVersion }) : ""}
          </span>
          <button
            type="button"
            className="link-btn"
            onClick={() => onOpen(`${REPO_URL}/blob/main/LICENSE`)}
          >
            {t("footer.license")}
          </button>
          <button
            type="button"
            className="link-btn"
            onClick={() => onOpen(`${REPO_URL}#privacy-and-network-endpoints`)}
          >
            {t("footer.privacy")}
          </button>
        </div>
        <div className="footer-right">
          <button
            type="button"
            className="link-btn"
            onClick={() => void updater.checkForUpdates(true)}
            disabled={updateBusy}
          >
            {update.status === "checking" ? t("updater.checking") : t("footer.checkAppUpdates")}
          </button>
        </div>
      </footer>

      <SettingsDialog
        open={settingsOpen}
        theme={themeSetting}
        language={languageSetting}
        onThemeChange={onTheme}
        onLanguageChange={onLanguage}
        onClose={onCloseSettings}
      />
    </div>
  );
}
