import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { getVersion } from "@tauri-apps/api/app";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { AboutDialog } from "./components/AboutDialog";
import { BackupsDialog } from "./components/BackupsDialog";
import { DismissButton } from "./components/DismissButton";
import { ErrorText } from "./components/ErrorText";
import { HistoryDialog } from "./components/HistoryDialog";
import { ItemTable } from "./components/ItemTable";
import { LogoMark } from "./components/LogoMark";
import { Modal } from "./components/Modal";
import { SettingsDialog } from "./components/SettingsDialog";
import { Toasts, type ToastMessage, type ToastTone } from "./components/Toasts";
import {
  applyLanguageSetting,
  normalizeLanguageSetting,
  readLanguageSetting,
  type LanguageSetting,
} from "./i18n";
import { applyThemeSetting, readThemeSetting, type ThemeSetting } from "./theme";
import { buildDiagnostics } from "./lib/diagnostics";
import { asAppError } from "./lib/errors";
import { isFindShortcut } from "./lib/hotkeys";
import {
  EVENTS,
  checkUpdates,
  copyToClipboard,
  getAutostart,
  getLastScan,
  installItems,
  onEvent,
  openDataFolder,
  openUrl,
  rebootNow,
  setAutostart,
  setUpdateCount,
  syncBackgroundPrefs,
  takePendingCheck,
  type AppError,
  type ItemResult,
  type JobProgress,
  type RowState,
  type SafetyReport,
  type ScanProgress,
  type ScanResult,
  type Source,
  type UpToDateItem,
  type UpdateItem,
} from "./lib/ipc";
import { notify } from "./lib/notifications";
import {
  addIgnoredUpdate,
  filterIgnoredUpdates,
  loadIgnoredUpdates,
  readAutoAppUpdatesSetting,
  readAutoScanSetting,
  readBackgroundChecksSetting,
  readBackgroundIntervalHours,
  readStartMinimizedSetting,
  removeIgnoredUpdate,
  saveIgnoredUpdates,
  writeAutoAppUpdatesSetting,
  writeAutoScanSetting,
  writeBackgroundChecksSetting,
  writeBackgroundIntervalHours,
  writeStartMinimizedSetting,
  type IgnoredUpdate,
} from "./lib/preferences";
import { matchesQuery } from "./lib/search";
import { useAppUpdater } from "./lib/useAppUpdater";

const REPO_URL = "https://github.com/korovagg/drivyn";
const MAX_LOG_LINES = 500;
const STARTUP_UPDATE_DELAY_MS = 5000;

const FINAL_PHASES: ReadonlySet<string> = new Set(["done", "failed", "skipped"]);

type Tab = "drivers" | "software";

export default function App() {
  const { t, i18n } = useTranslation();
  const updater = useAppUpdater();
  const { checkForUpdates } = updater;
  const resolvedLanguage = i18n.resolvedLanguage ?? i18n.language ?? "en";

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
  const [upToDateReveal, setUpToDateReveal] = useState(0);
  const [safety, setSafety] = useState<SafetyReport | null>(null);
  const [rebootNeeded, setRebootNeeded] = useState(false);
  const [rebootError, setRebootError] = useState<AppError | null>(null);
  const [logs, setLogs] = useState<string[]>([]);
  const [logOpen, setLogOpen] = useState(false);
  const [appVersion, setAppVersion] = useState("");
  const [backupsOpen, setBackupsOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  const [notesOpen, setNotesOpen] = useState(false);
  const [ignoredUpdates, setIgnoredUpdates] = useState<IgnoredUpdate[]>(() =>
    loadIgnoredUpdates(),
  );
  const [autoScan, setAutoScan] = useState<boolean>(() => readAutoScanSetting());
  const [autoAppUpdates, setAutoAppUpdates] = useState<boolean>(() =>
    readAutoAppUpdatesSetting(),
  );
  const [backgroundChecks, setBackgroundChecksState] = useState<boolean>(() =>
    readBackgroundChecksSetting(),
  );
  const [backgroundIntervalHours, setBackgroundIntervalHours] = useState<number>(() =>
    readBackgroundIntervalHours(),
  );
  const [autostart, setAutostartState] = useState(false);
  const [startMinimized, setStartMinimized] = useState<boolean>(() =>
    readStartMinimizedSetting(),
  );
  const [listenersReady, setListenersReady] = useState(false);
  const [toasts, setToasts] = useState<ToastMessage[]>([]);
  const autoScanStartedRef = useRef(false);
  const autoAppUpdatesRef = useRef(autoAppUpdates);
  const ignoredUpdatesRef = useRef(ignoredUpdates);
  const safetyToastKeyRef = useRef<string | null>(null);
  const toastSeqRef = useRef(0);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const tabsRef = useRef<HTMLElement>(null);
  const [tabIndicator, setTabIndicator] = useState<{ left: number; width: number } | null>(null);
  const runScanRef = useRef<() => Promise<void>>(async () => {});
  const backgroundScanRef = useRef(false);
  const logEndRef = useRef<HTMLDivElement | null>(null);

  const pushToast = useCallback((tone: ToastTone, lines: string[]) => {
    const id = ++toastSeqRef.current;
    setToasts((previous) => [...previous.slice(-2), { id, tone, lines }]);
  }, []);

  const dismissToast = useCallback((id: number) => {
    setToasts((previous) => previous.filter((toast) => toast.id !== id));
  }, []);

  useEffect(() => {
    autoAppUpdatesRef.current = autoAppUpdates;
  }, [autoAppUpdates]);

  useEffect(() => {
    ignoredUpdatesRef.current = ignoredUpdates;
  }, [ignoredUpdates]);

  // Ctrl+F focuses the search field (unless a modal dialog is open). The physical key code is
  // used, so the shortcut works in non-Latin layouts such as Russian.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isFindShortcut(event)) {
        return;
      }
      if (document.querySelector('[role="dialog"][aria-modal="true"]')) {
        return;
      }
      event.preventDefault();
      const input = searchInputRef.current;
      if (input && !input.disabled) {
        input.focus();
        input.select();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  // Keep a persistent safety banner only for failures; a successful backup + restore point is a
  // floating toast that hides itself.
  useEffect(() => {
    if (!safety) {
      return;
    }
    if (safety.backupError || safety.restorePointError) {
      return;
    }
    const key = safety.backupDir ?? "";
    if (safetyToastKeyRef.current !== key) {
      safetyToastKeyRef.current = key;
      pushToast("ok", [
        t("safety.backupDone", { path: safety.backupDir ?? "" }),
        t("safety.restorePointDone"),
      ]);
    }
    setSafety(null);
  }, [safety, pushToast, t]);

  useEffect(() => {
    void getVersion()
      .then((version) => setAppVersion(version))
      .catch(() => setAppVersion(""));
  }, []);

  // The window is destroyed while Drivyn sits in the tray; show the last cached scan right away
  // and let the regular startup scan refresh it in place.
  useEffect(() => {
    let cancelled = false;
    void getLastScan()
      .then((cached) => {
        if (cancelled || !cached) {
          return;
        }
        setScan((previous) => previous ?? cached);
        const active = filterIgnoredUpdates(cached.items, ignoredUpdatesRef.current);
        const driverCount = active.filter((item) => item.kind === "driver").length;
        const softwareCount = active.length - driverCount;
        if (driverCount === 0 && softwareCount > 0) {
          setTab("software");
        } else if (softwareCount === 0 && driverCount > 0) {
          setTab("drivers");
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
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
      const unlistenTrayCheck = await onEvent(EVENTS.trayCheck, () => {
        void runScanRef.current();
      });
      const unlistenBackground = await onEvent(EVENTS.backgroundCheck, () => {
        backgroundScanRef.current = true;
        void runScanRef.current();
        if (autoAppUpdatesRef.current) {
          void checkForUpdates(false);
        }
      });
      const all = [
        unlistenScan,
        unlistenJob,
        unlistenFinished,
        unlistenSafety,
        unlistenLog,
        unlistenTrayCheck,
        unlistenBackground,
      ];
      if (disposed) {
        all.forEach((unlisten) => unlisten());
        return;
      }
      unlisteners.push(...all);
      setListenersReady(true);
    };

    void register();
    return () => {
      disposed = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, []);

  // Non-blocking self-update check a few seconds after startup (failures stay silent).
  useEffect(() => {
    if (!autoAppUpdates) {
      return;
    }
    const timer = window.setTimeout(() => {
      void checkForUpdates(false);
    }, STARTUP_UPDATE_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [autoAppUpdates, checkForUpdates]);

  useEffect(() => {
    if (logOpen) {
      logEndRef.current?.scrollIntoView({ block: "end" });
    }
  }, [logs, logOpen]);

  const runScan = useCallback(async () => {
    if (scanning || jobRunning) {
      backgroundScanRef.current = false;
      return;
    }
    const isBackground = backgroundScanRef.current;
    backgroundScanRef.current = false;
    setScanning(true);
    if (!isBackground) {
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
    }
    try {
      const result = await checkUpdates();
      setScan(result);
      const activeItems = filterIgnoredUpdates(result.items, ignoredUpdatesRef.current);
      const found = activeItems.length;
      if (isBackground && found > 0) {
        void notify(t("app.name"), t("notifications.updatesFound", { count: found }));
      }
      if (!isBackground) {
        const driverCount = activeItems.filter((item) => item.kind === "driver").length;
        const softwareCount = activeItems.length - driverCount;
        if (driverCount === 0 && softwareCount > 0) {
          setTab("software");
        } else if (softwareCount === 0 && driverCount > 0) {
          setTab("drivers");
        }
      }
    } catch (error) {
      if (!isBackground) {
        setScanError(asAppError(error));
      }
    } finally {
      setScanning(false);
      setScanningSources([]);
    }
  }, [scanning, jobRunning, t]);

  useEffect(() => {
    runScanRef.current = runScan;
  }, [runScan]);

  // Keep the window-less Rust background worker, tray labels and notifications in sync with
  // settings, ignored updates and the UI language.
  useEffect(() => {
    void syncBackgroundPrefs({
      language: resolvedLanguage,
      autoScan,
      autoAppUpdates,
      backgroundChecks,
      backgroundIntervalHours,
      ignored: ignoredUpdates.map(({ id, version }) => ({ id, version })),
    }).catch(() => {});
  }, [
    resolvedLanguage,
    autoScan,
    autoAppUpdates,
    backgroundChecks,
    backgroundIntervalHours,
    ignoredUpdates,
  ]);

  useEffect(() => {
    void getAutostart()
      .then((enabled) => setAutostartState(enabled))
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (!listenersReady || autoScanStartedRef.current) {
      return;
    }
    autoScanStartedRef.current = true;
    void (async () => {
      const forced = await takePendingCheck().catch(() => false);
      if (forced || autoScan) {
        void runScan();
      }
    })();
  }, [autoScan, listenersReady, runScan]);

  const items = useMemo(
    () => filterIgnoredUpdates(scan?.items ?? [], ignoredUpdates),
    [scan, ignoredUpdates],
  );

  // Keep the tray tooltip in sync with the visible (not ignored) updates, including when the
  // user ignores or restores an update without running a new scan. Rust localizes the tooltip.
  useEffect(() => {
    if (!scan) {
      return;
    }
    void setUpdateCount(items.length).catch(() => {});
  }, [scan, items]);

  const upToDateAll = useMemo(() => scan?.upToDate ?? [], [scan]);
  const drivers = useMemo(() => items.filter((item) => item.kind === "driver"), [items]);
  const software = useMemo(() => items.filter((item) => item.kind === "software"), [items]);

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
  }, [tab, i18n.language, drivers.length, software.length]);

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

  const runInstall = useCallback(
    async (idsOverride?: string[]) => {
    const targetIds = idsOverride ?? selectedIds;
    if (targetIds.length === 0 || jobRunning || scanning) {
      return;
    }
    setJobRunning(true);
    setJobError(null);
    safetyToastKeyRef.current = null;
    setSafety(null);
    setRebootNeeded(false);
    setRebootError(null);
    setRowStates((previous) => {
      const next = { ...previous };
      for (const id of targetIds) {
        next[id] = {
          phase: "queued",
          percent: null,
          messageCode: null,
          messageParam: null,
          error: null,
        };
      }
      return next;
    });
    try {
      const summary = await installItems(targetIds);
      setSafety(summary.safety);
      setRebootNeeded(summary.rebootRequired);
      // Move successfully updated items into "Up to date" with the current update time and
      // explain the move in a banner, so rows never disappear without a trace.
      const doneIds = new Set(
        summary.results.filter((result) => result.status === "done").map((result) => result.id),
      );
      if (doneIds.size > 0) {
        const updatedAt = new Date().toISOString();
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
              updatedAt,
            }));
          return {
            ...previous,
            items: previous.items.filter((item) => !doneIds.has(item.id)),
            upToDate: [...moved, ...previous.upToDate],
          };
        });
        pushToast("ok", [t("status.updatedDone", { count: doneIds.size })]);
        setUpToDateReveal((value) => value + 1);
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
    },
    [selectedIds, jobRunning, scanning, pushToast, t],
  );

  const onRetry = useCallback(
    (id: string) => {
      if (jobRunning || scanning) {
        return;
      }
      void runInstall([id]);
    },
    [jobRunning, scanning, runInstall],
  );

  const onIgnore = useCallback((item: UpdateItem) => {
    setIgnoredUpdates((previous) => {
      const next = addIgnoredUpdate(previous, {
        id: item.id,
        name: item.name,
        version: item.availableVersion,
      });
      if (next !== previous) {
        saveIgnoredUpdates(next);
      }
      return next;
    });
    setSelected((previous) => {
      if (!previous.has(item.id)) {
        return previous;
      }
      const next = new Set(previous);
      next.delete(item.id);
      return next;
    });
  }, []);

  const onRestoreIgnored = useCallback((entry: IgnoredUpdate) => {
    setIgnoredUpdates((previous) => {
      const next = removeIgnoredUpdate(previous, entry);
      saveIgnoredUpdates(next);
      return next;
    });
  }, []);

  const onClearIgnored = useCallback(() => {
    setIgnoredUpdates(() => {
      saveIgnoredUpdates([]);
      return [];
    });
  }, []);

  const onAutoScanChange = useCallback((enabled: boolean) => {
    setAutoScan(enabled);
    writeAutoScanSetting(enabled);
  }, []);

  const onAutoAppUpdatesChange = useCallback((enabled: boolean) => {
    setAutoAppUpdates(enabled);
    writeAutoAppUpdatesSetting(enabled);
  }, []);

  const onBackgroundChecksChange = useCallback((enabled: boolean) => {
    setBackgroundChecksState(enabled);
    writeBackgroundChecksSetting(enabled);
  }, []);

  const onBackgroundIntervalChange = useCallback((hours: number) => {
    setBackgroundIntervalHours(hours);
    writeBackgroundIntervalHours(hours);
  }, []);

  const onAutostartChange = useCallback(
    (enabled: boolean) => {
      void setAutostart(enabled, startMinimized)
        .then(() => setAutostartState(enabled))
        .catch((error) => setJobError(asAppError(error)));
    },
    [startMinimized],
  );

  const onStartMinimizedChange = useCallback(
    (enabled: boolean) => {
      setStartMinimized(enabled);
      writeStartMinimizedSetting(enabled);
      if (autostart) {
        void setAutostart(true, enabled).catch((error) => setJobError(asAppError(error)));
      }
    },
    [autostart],
  );

  const onOpenLogsFolder = useCallback(() => {
    void openDataFolder("logs").catch((error) => setJobError(asAppError(error)));
  }, []);

  const onCopyDiagnostics = useCallback(async () => {
    const text = buildDiagnostics({
      appVersion,
      language: languageSetting,
      platform: typeof navigator !== "undefined" ? navigator.userAgent : "",
      logs,
    });
    try {
      await copyToClipboard(text);
      pushToast("ok", [t("log.copied")]);
    } catch (error) {
      setJobError(asAppError(error));
    }
  }, [appVersion, languageSetting, logs, pushToast, t]);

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
    applyThemeSetting(value, true);
  }, []);

  const onCloseSettings = useCallback(() => setSettingsOpen(false), []);

  const update = updater.state;
  const notifiedUpdateRef = useRef<string | null>(null);

  // Notify about a new Drivyn version when the window is hidden in the tray (startup and
  // background checks run without showing the window).
  useEffect(() => {
    const version = update.version;
    if (update.status !== "available" || !version || notifiedUpdateRef.current === version) {
      return;
    }
    notifiedUpdateRef.current = version;
    void (async () => {
      try {
        if (await getCurrentWindow().isVisible()) {
          return;
        }
      } catch {
        // If visibility cannot be checked, notify anyway.
      }
      void notify(t("app.name"), t("notifications.updaterAvailable", { version }));
    })();
  }, [update.status, update.version, t]);

  const dismissUpdate = updater.dismiss;
  useEffect(() => {
    if (update.status === "upToDate" && update.manual) {
      pushToast("ok", [t("updater.upToDate")]);
      dismissUpdate();
    }
  }, [update.status, update.manual, pushToast, t, dismissUpdate]);

  const showUpdateBanner =
    update.status === "available" ||
    update.status === "downloading" ||
    update.status === "installing" ||
    (update.status === "error" && update.manual === true);
  const updateBusy =
    update.status === "checking" || update.status === "downloading" || update.status === "installing";

  return (
    <div className="app">
      <header className="header">
        <div className="brand">
          <div className="brand-icon" aria-hidden="true">
            <LogoMark width={28} height={23} />
          </div>
          <div>
            <h1>{t("app.name")}</h1>
            <p>{t("app.tagline")}</p>
          </div>
        </div>
        <div className="header-actions">
          <button
            type="button"
            className="btn btn-secondary btn-icon"
            onClick={() => setBackupsOpen(true)}
            disabled={busy}
            aria-label={t("backups.open")}
            title={t("backups.open")}
            aria-haspopup="dialog"
          >
            <svg
              viewBox="0 0 24 24"
              width="16"
              height="16"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <rect x="3" y="4" width="18" height="5" rx="1" />
              <path d="M5 9v10a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9" />
              <path d="M10 13h4" />
            </svg>
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-icon"
            onClick={() => setHistoryOpen(true)}
            aria-label={t("history.open")}
            title={t("history.open")}
            aria-haspopup="dialog"
          >
            <svg
              viewBox="0 0 24 24"
              width="16"
              height="16"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <circle cx="12" cy="12" r="9" />
              <path d="M12 7v5l3 2" />
            </svg>
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-icon"
            onClick={() => setSettingsOpen(true)}
            aria-label={t("settings.open")}
            title={t("settings.open")}
            aria-haspopup="dialog"
          >
            <svg
              viewBox="0 0 24 24"
              width="16"
              height="16"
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
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void runScan()}
            disabled={busy}
          >
            <svg
              className={scanning ? "btn-icon-spin" : undefined}
              viewBox="0 0 24 24"
              width="16"
              height="16"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M21 12a9 9 0 1 1-2.64-6.36" />
              <path d="M21 3v6h-6" />
            </svg>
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
                  {update.notes ? (
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => setNotesOpen(true)}
                    >
                      {t("updater.whatsNew")}
                    </button>
                  ) : null}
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
              <button
                type="button"
                className="btn btn-warn btn-sm"
                onClick={() => void onReboot()}
                disabled={busy}
              >
                {t("actions.restartNow")}
              </button>
            </div>
          </div>
        ) : null}

        {safety && (safety.backupError || safety.restorePointError) ? (
          <div
            className={`banner ${safety.backupError ? "banner-bad" : "banner-warn"}`}
            role="alert"
          >
            <div className="banner-text">
              {safety.backupError ? (
                <span>
                  {t("safety.backupFailed")} <ErrorText error={safety.backupError} showDetail />
                </span>
              ) : (
                <span>{t("safety.backupDone", { path: safety.backupDir ?? "" })}</span>
              )}
              {!safety.backupError ? (
                <span
                  className={safety.restorePointError ? "safety-warn" : undefined}
                  title={safety.restorePointError?.detail}
                >
                  {safety.restorePointError
                    ? t("safety.restorePointFailed")
                    : t("safety.restorePointDone")}
                </span>
              ) : null}
            </div>
            <DismissButton onClick={() => setSafety(null)} />
          </div>
        ) : null}

        {scanError ? (
          <div className="banner banner-bad" role="alert">
            <div className="banner-text">
              <ErrorText error={scanError} showDetail />
            </div>
            <DismissButton onClick={() => setScanError(null)} />
          </div>
        ) : null}

        {jobError ? (
          <div className="banner banner-bad" role="alert">
            <div className="banner-text">
              <ErrorText error={jobError} showDetail />
            </div>
            <DismissButton onClick={() => setJobError(null)} />
          </div>
        ) : null}

        {scan?.hardwareError ? (
          <div className="banner banner-warn" role="status">
            <div className="banner-text">
              <ErrorText error={scan.hardwareError} showDetail />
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
            onClick={() => setTab("drivers")}
          >
            {t("tabs.drivers")}
            <span className="tab-count" key={drivers.length}>
              {drivers.length}
            </span>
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
            <span className="tab-count" key={software.length}>
              {software.length}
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
            disabled={!scan || scanning}
            onChange={(event) => setQuery(event.target.value)}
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
        {scanning && !scan ? (
          <div className="state-card state-card-scanning">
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
        ) : (
          <>
            {scanning ? (
              <div className="scan-strip" role="status" aria-live="polite">
                <span className="spinner spinner-sm" aria-hidden="true" />
                <span className="scan-strip-text">
                  {scanningSources.length > 0
                    ? scanningSources
                        .map((source) =>
                          t("scan.checkingSource", { source: t(`sources.${source}`) }),
                        )
                        .join(" · ")
                    : t("status.scanning")}
                </span>
              </div>
            ) : null}
            {filteredVisible.length > 0 || filteredUpToDate.length > 0 ? (
              <ItemTable
                items={filteredVisible}
                upToDate={filteredUpToDate}
                selected={selected}
                rowStates={rowStates}
                busy={busy}
                revealUpToDate={upToDateReveal}
                onToggle={toggle}
                onToggleAll={toggleAll}
                onOpenDetails={onOpen}
                onIgnore={onIgnore}
                onRetry={onRetry}
              />
            ) : normalizedQuery ? (
              <div className="state-card">
                <div className="state-icon" aria-hidden="true">
                  ⌕
                </div>
                <div className="state-title">{t("search.noResults")}</div>
                <p className="state-hint">{t("search.noResultsHint")}</p>
                <button
                  type="button"
                  className="btn btn-secondary btn-sm"
                  onClick={() => setQuery("")}
                >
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
          </>
        )}
      </main>

      {logOpen ? (
        <section className="logdrawer" aria-label={t("log.title")}>
          <div className="logdrawer-head">
            <span className="logdrawer-title">
              {t("log.title")}
              {logs.length > 0 ? ` (${logs.length})` : ""}
            </span>
            <div className="logdrawer-actions">
              <button type="button" className="link-btn" onClick={onOpenLogsFolder}>
                {t("log.openFolder")}
              </button>
            </div>
          </div>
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
        </section>
      ) : null}

      <div className="bottombar">
        <div className="actionbar">
          <div className="actionbar-left">
            <div className="actionbar-info">
              {scan ? <span>{t("status.found", { count: items.length })}</span> : null}
              {upToDateAll.length > 0 ? (
                <span>{t("status.upToDate", { count: upToDateAll.length })}</span>
              ) : null}
              {selectedIds.length > 0 ? (
                <span className="selected-count" key={selectedIds.length}>
                  {t("status.selected", { count: selectedIds.length })}
                </span>
              ) : null}
            </div>
            <div className="actionbar-links">
              <button
                type="button"
                className="bar-link"
                onClick={() => setLogOpen((open) => !open)}
                aria-expanded={logOpen}
                aria-controls={logOpen ? "log-panel" : undefined}
              >
                <svg
                  viewBox="0 0 24 24"
                  width="14"
                  height="14"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
                  <path d="M14 2v6h6" />
                  <path d="M8 13h8" />
                  <path d="M8 17h5" />
                </svg>
                {t("log.title")}
              </button>
              <button
                type="button"
                className="bar-link"
                onClick={() => void onCopyDiagnostics()}
                title={t("log.copyDiagnostics")}
                aria-label={t("log.copyDiagnostics")}
              >
                <svg
                  viewBox="0 0 24 24"
                  width="14"
                  height="14"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  <path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z" />
                </svg>
                {t("actions.diagnostics")}
              </button>
            </div>
          </div>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void runInstall()}
            disabled={selectedIds.length === 0 || busy}
          >
            <svg
              viewBox="0 0 24 24"
              width="16"
              height="16"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M12 3v12" />
              <path d="m7 10 5 5 5-5" />
              <path d="M4 21h16" />
            </svg>
            {jobRunning
              ? t("actions.installing")
              : selectedIds.length > 0
                ? t("actions.installCount", { count: selectedIds.length })
                : t("actions.install")}
          </button>
        </div>

        <footer className="footer">
          <div className="footer-left">
            <span className="footer-version">
              {appVersion ? t("footer.version", { version: appVersion }) : ""}
            </span>
            <button type="button" className="link-btn" onClick={() => setAboutOpen(true)}>
              {t("footer.about")}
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
      </div>

      <SettingsDialog
        open={settingsOpen}
        theme={themeSetting}
        language={languageSetting}
        autoScan={autoScan}
        autoAppUpdates={autoAppUpdates}
        backgroundChecks={backgroundChecks}
        backgroundIntervalHours={backgroundIntervalHours}
        autostart={autostart}
        startMinimized={startMinimized}
        ignoredUpdates={ignoredUpdates}
        onThemeChange={onTheme}
        onLanguageChange={onLanguage}
        onAutoScanChange={onAutoScanChange}
        onAutoAppUpdatesChange={onAutoAppUpdatesChange}
        onBackgroundChecksChange={onBackgroundChecksChange}
        onBackgroundIntervalChange={onBackgroundIntervalChange}
        onAutostartChange={onAutostartChange}
        onStartMinimizedChange={onStartMinimizedChange}
        onRestoreIgnored={onRestoreIgnored}
        onClearIgnored={onClearIgnored}
        onClose={onCloseSettings}
      />
      <BackupsDialog open={backupsOpen} busy={busy} onClose={() => setBackupsOpen(false)} />
      <HistoryDialog open={historyOpen} onClose={() => setHistoryOpen(false)} />
      <AboutDialog
        open={aboutOpen}
        appVersion={appVersion}
        onClose={() => setAboutOpen(false)}
        onOpen={onOpen}
      />
      {notesOpen && update.notes ? (
        <Modal
          titleId="update-notes-title"
          title={t("updater.whatsNewTitle", { version: update.version ?? "" })}
          onClose={() => setNotesOpen(false)}
          className="update-notes-modal"
        >
          <pre className="error-details-text update-notes-text">{update.notes}</pre>
        </Modal>
      ) : null}
      <Toasts toasts={toasts} onDismiss={dismissToast} />
    </div>
  );
}
