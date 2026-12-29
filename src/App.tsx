import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { getVersion } from "@tauri-apps/api/app";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { AboutDialog } from "./components/AboutDialog";
import { ActionBar } from "./components/ActionBar";
import { AppHeader } from "./components/AppHeader";
import { BackupsDialog } from "./components/BackupsDialog";
import { Banners } from "./components/Banners";
import { HistoryDialog } from "./components/HistoryDialog";
import { ItemsPanel } from "./components/ItemsPanel";
import { LogDrawer } from "./components/LogDrawer";
import { Modal } from "./components/Modal";
import { SettingsDialog } from "./components/SettingsDialog";
import { TabsBar, type Tab } from "./components/TabsBar";
import { Toasts, type ToastMessage, type ToastTone } from "./components/Toasts";
import { applyLanguageSetting } from "./i18n";
import { applyThemeSetting, type ThemeSetting } from "./theme";
import { buildDiagnostics } from "./lib/diagnostics";
import { asAppError } from "./lib/errors";
import { isFindShortcut } from "./lib/hotkeys";
import {
  EVENTS,
  cancelJob as cancelJobCommand,
  cancelScan as cancelScanCommand,
  checkUpdates,
  copyToClipboard,
  getAutostart,
  getLastScan,
  installItems,
  notifyUpdates,
  onEvent,
  openDataFolder,
  openExternalUrl,
  openSystemProtection,
  openUrl,
  rebootNow,
  setAutostart,
  setJobPaused as setJobPausedCommand,
  setUpdateCount,
  takePendingCheck,
  takePendingNotificationAction,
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
  eligibleAutoUpdateIds,
  filterIgnoredUpdates,
  type Settings,
} from "./lib/settings";
import { matchesQuery } from "./lib/search";
import { useAppUpdater } from "./lib/useAppUpdater";
import { useSettings } from "./lib/useSettings";

const REPO_URL = "https://github.com/korovagg/drivyn";
const MAX_LOG_LINES = 500;
const STARTUP_UPDATE_DELAY_MS = 5000;
const FINAL_PHASES: ReadonlySet<string> = new Set(["done", "failed", "skipped", "cancelled"]);

interface AppProps {
  initialSettings: Settings;
}

export default function App({ initialSettings }: AppProps) {
  const { t } = useTranslation();
  const updater = useAppUpdater();
  const { checkForUpdates } = updater;

  const [jobError, setJobError] = useState<AppError | null>(null);
  const { settings, updateSettings, replaceSettings } = useSettings(initialSettings, (error) =>
    setJobError(asAppError(error)),
  );
  const settingsRef = useRef(settings);
  useEffect(() => {
    settingsRef.current = settings;
  }, [settings]);

  const [tab, setTab] = useState<Tab>("drivers");
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [scan, setScan] = useState<ScanResult | null>(null);
  const [scanning, setScanning] = useState(false);
  const [scanningSources, setScanningSources] = useState<Source[]>([]);
  const [scanError, setScanError] = useState<AppError | null>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [rowStates, setRowStates] = useState<Record<string, RowState>>({});
  const [jobRunning, setJobRunning] = useState(false);
  const [jobPaused, setJobPausedState] = useState(false);
  const [jobCancelling, setJobCancelling] = useState(false);
  const [pendingAutoUpdate, setPendingAutoUpdate] = useState<string[]>([]);
  const [pendingWhatsNew, setPendingWhatsNew] = useState(false);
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
  const [autostart, setAutostartState] = useState(false);
  const [listenersReady, setListenersReady] = useState(false);
  const [toasts, setToasts] = useState<ToastMessage[]>([]);
  const autoScanStartedRef = useRef(false);
  const safetyToastKeyRef = useRef<string | null>(null);
  const toastSeqRef = useRef(0);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const runScanRef = useRef<() => Promise<void>>(async () => {});
  const backgroundScanRef = useRef(false);
  const notificationActionRef = useRef<() => Promise<void>>(async () => {});
  const appliedThemeRef = useRef<ThemeSetting | null>(null);

  const pushToast = useCallback((tone: ToastTone, lines: string[]) => {
    const id = ++toastSeqRef.current;
    setToasts((previous) => [...previous.slice(-2), { id, tone, lines }]);
  }, []);

  const dismissToast = useCallback((id: number) => {
    setToasts((previous) => previous.filter((toast) => toast.id !== id));
  }, []);

  // Apply theme changes (animate cross-fades after the first resolved theme).
  useEffect(() => {
    const previous = appliedThemeRef.current;
    applyThemeSetting(settings.theme, previous !== null && previous !== settings.theme);
    appliedThemeRef.current = settings.theme;
  }, [settings.theme]);

  // Apply language changes. Persistence is handled by the settings store.
  useEffect(() => {
    applyLanguageSetting(settings.language);
  }, [settings.language]);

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
        const active = filterIgnoredUpdates(cached.items, settingsRef.current.ignored);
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

  // A notification click is delivered as an action kind ("updates" or "updater"). The handler
  // consumes the pending action from Rust, so it works both while the window exists and on the
  // first launch triggered by clicking a toast.
  const updaterStatusRef = useRef(updater.state.status);
  useEffect(() => {
    updaterStatusRef.current = updater.state.status;
  }, [updater.state.status]);
  const consumeNotificationAction = useCallback(async () => {
    try {
      const kind = await takePendingNotificationAction();
      if (!kind) {
        return;
      }
      if (kind === "updater") {
        setPendingWhatsNew(true);
        // An already available update opens "What's new" right away via the effect below; in any
        // other state a fresh check runs first and the effect opens the dialog when it finishes.
        if (updaterStatusRef.current !== "available") {
          void checkForUpdates(false);
        }
      }
    } catch {
      // Ignore notification action failures.
    }
  }, [checkForUpdates]);
  useEffect(() => {
    notificationActionRef.current = consumeNotificationAction;
  }, [consumeNotificationAction]);

  useEffect(() => {
    if (!pendingWhatsNew) {
      return;
    }
    if (updater.state.status === "available") {
      if (updater.state.notes) {
        setNotesOpen(true);
      }
      setPendingWhatsNew(false);
    } else if (updater.state.status === "upToDate" || updater.state.status === "error") {
      setPendingWhatsNew(false);
    }
  }, [pendingWhatsNew, updater.state]);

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
          const keepPercent =
            progress.phase === current.phase ||
            progress.phase === "paused" ||
            current.phase === "paused";
          const percent =
            progress.percent != null
              ? progress.percent
              : keepPercent
                ? (current.percent ?? null)
                : null;
          return {
            ...previous,
            [progress.id]: {
              ...current,
              phase: progress.phase,
              percent,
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
        if (settingsRef.current.autoAppUpdates) {
          void checkForUpdates(false);
        }
      });
      const unlistenNotification = await onEvent(EVENTS.notificationAction, () => {
        void notificationActionRef.current();
      });
      const all = [
        unlistenScan,
        unlistenJob,
        unlistenFinished,
        unlistenSafety,
        unlistenLog,
        unlistenTrayCheck,
        unlistenBackground,
        unlistenNotification,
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
    if (!settings.autoAppUpdates) {
      return;
    }
    const timer = window.setTimeout(() => {
      void checkForUpdates(false);
    }, STARTUP_UPDATE_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [settings.autoAppUpdates, checkForUpdates]);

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
      setPendingAutoUpdate([]);
    }
    try {
      const result = await checkUpdates();
      setScan(result);
      const currentSettings = settingsRef.current;
      const activeItems = filterIgnoredUpdates(result.items, currentSettings.ignored);
      if (isBackground) {
        // Rust deduplicates notifications (new updates or a daily reminder) and includes names.
        void notifyUpdates(
          activeItems.map((item) => ({
            id: item.id,
            name: item.name,
            version: item.availableVersion,
          })),
        ).catch(() => {});
      } else {
        const driverCount = activeItems.filter((item) => item.kind === "driver").length;
        const softwareCount = activeItems.length - driverCount;
        if (driverCount === 0 && softwareCount > 0) {
          setTab("software");
        } else if (softwareCount === 0 && driverCount > 0) {
          setTab("drivers");
        }
      }
      if (!result.cancelled) {
        const autoIds = eligibleAutoUpdateIds(result.items, currentSettings);
        if (autoIds.length > 0) {
          setPendingAutoUpdate(autoIds);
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
  }, [scanning, jobRunning]);

  useEffect(() => {
    runScanRef.current = runScan;
  }, [runScan]);

  useEffect(() => {
    void getAutostart()
      .then((enabled) => setAutostartState(enabled))
      .catch(() => {});
  }, []);

  // Startup: pick up a pending tray check, a notification click, then optionally scan.
  useEffect(() => {
    if (!listenersReady || autoScanStartedRef.current) {
      return;
    }
    autoScanStartedRef.current = true;
    void (async () => {
      const forced = await takePendingCheck().catch(() => false);
      await notificationActionRef.current();
      if (forced || settingsRef.current.autoScan) {
        void runScanRef.current();
      }
    })();
  }, [listenersReady]);

  const items = useMemo(
    () => filterIgnoredUpdates(scan?.items ?? [], settings.ignored),
    [scan, settings.ignored],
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
  // category label, publisher and source label.
  const normalizedQuery = query.trim();
  const filteredVisible = useMemo(() => {
    if (!normalizedQuery) {
      return visible;
    }
    return visible.filter((item) =>
      matchesQuery(
        [
          item.name,
          item.publisher ?? "",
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
      setJobPausedState(false);
      setJobCancelling(false);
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
            if (
              result.status === "done" ||
              result.status === "skipped" ||
              result.status === "cancelled"
            ) {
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
        setJobPausedState(false);
        setJobCancelling(false);
      }
    },
    [selectedIds, jobRunning, scanning, pushToast, t],
  );

  // Opt-in automatic program updates: after a completed scan install the eligible winget items.
  useEffect(() => {
    if (pendingAutoUpdate.length === 0 || scanning || jobRunning) {
      return;
    }
    const ids = pendingAutoUpdate;
    setPendingAutoUpdate([]);
    void runInstall(ids);
  }, [pendingAutoUpdate, scanning, jobRunning, runInstall]);

  const onRetry = useCallback(
    (id: string) => {
      if (jobRunning || scanning) {
        return;
      }
      void runInstall([id]);
    },
    [jobRunning, scanning, runInstall],
  );

  const onCancelCheck = useCallback(() => {
    void cancelScanCommand().catch((error) => setScanError(asAppError(error)));
  }, []);

  const onPauseToggle = useCallback(() => {
    if (!jobRunning) {
      return;
    }
    const next = !jobPaused;
    setJobPausedState(next);
    void setJobPausedCommand(next).catch((error) => {
      setJobPausedState(false);
      setJobError(asAppError(error));
    });
  }, [jobRunning, jobPaused]);

  const onCancelJob = useCallback(() => {
    if (!jobRunning) {
      return;
    }
    setJobCancelling(true);
    void cancelJobCommand().catch((error) => {
      setJobCancelling(false);
      setJobError(asAppError(error));
    });
  }, [jobRunning]);

  const onIgnore = useCallback(
    (item: UpdateItem) => {
      updateSettings((current) => ({
        ignored: addIgnoredUpdate(current.ignored, {
          id: item.id,
          name: item.name,
          version: item.availableVersion,
        }),
      }));
      setSelected((previous) => {
        if (!previous.has(item.id)) {
          return previous;
        }
        const next = new Set(previous);
        next.delete(item.id);
        return next;
      });
    },
    [updateSettings],
  );

  const onSettingsChange = useCallback(
    (patch: Partial<Settings>) => {
      if (
        patch.startMinimized !== undefined &&
        autostart &&
        patch.startMinimized !== settingsRef.current.startMinimized
      ) {
        void setAutostart(true, patch.startMinimized).catch((error) =>
          setJobError(asAppError(error)),
        );
      }
      updateSettings(patch);
    },
    [autostart, updateSettings],
  );

  const onAutostartChange = useCallback((enabled: boolean) => {
    void setAutostart(enabled, settingsRef.current.startMinimized)
      .then(() => setAutostartState(enabled))
      .catch((error) => setJobError(asAppError(error)));
  }, []);

  const onOpenLogsFolder = useCallback(() => {
    void openDataFolder("logs").catch((error) => setJobError(asAppError(error)));
  }, []);

  const onCopyDiagnostics = useCallback(async () => {
    const text = buildDiagnostics({
      appVersion,
      language: settings.language,
      platform: typeof navigator !== "undefined" ? navigator.userAgent : "",
      logs,
    });
    try {
      await copyToClipboard(text);
      pushToast("ok", [t("log.copied")]);
    } catch (error) {
      setJobError(asAppError(error));
    }
  }, [appVersion, logs, pushToast, settings.language, t]);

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

  const onOpenDetails = useCallback((url: string) => {
    void openExternalUrl(url).catch((error) => setJobError(asAppError(error)));
  }, []);

  const onOpenSystemProtection = useCallback(() => {
    void openSystemProtection().catch((error) => setJobError(asAppError(error)));
  }, []);

  const onCloseSettings = useCallback(() => setSettingsOpen(false), []);

  const update = updater.state;
  const notifiedUpdateRef = useRef<string | null>(null);

  // Notify about a new Drivyn version when the window is hidden in the tray (startup and
  // background checks run without showing the window). The Rust notification handler brings the
  // window up and opens "What's new" when the toast is clicked.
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
      void notify(
        t("app.name"),
        t("notifications.updaterAvailable", { version }),
        "updater",
      );
    })();
  }, [update.status, update.version, t]);

  const dismissUpdate = updater.dismiss;
  useEffect(() => {
    if (update.status === "upToDate" && update.manual) {
      pushToast("ok", [t("updater.upToDate")]);
      dismissUpdate();
    }
  }, [update.status, update.manual, pushToast, t, dismissUpdate]);

  const updateBusy =
    update.status === "checking" ||
    update.status === "downloading" ||
    update.status === "installing";

  const softwareItems = useMemo(
    () => items.filter((item) => item.kind === "software"),
    [items],
  );

  return (
    <div className="app">
      <AppHeader
        scanning={scanning}
        busy={busy}
        onOpenBackups={() => setBackupsOpen(true)}
        onOpenHistory={() => setHistoryOpen(true)}
        onOpenSettings={() => setSettingsOpen(true)}
        onCheck={() => void runScan()}
        onCancelCheck={onCancelCheck}
      />

      <Banners
        update={update}
        onShowNotes={() => setNotesOpen(true)}
        onInstallUpdate={() => void updater.installUpdate()}
        onDismissUpdate={updater.dismiss}
        onOpenReleases={() => onOpen(`${REPO_URL}/releases`)}
        rebootNeeded={rebootNeeded}
        rebootError={rebootError}
        onReboot={() => void onReboot()}
        busy={busy}
        safety={safety}
        onDismissSafety={() => setSafety(null)}
        onOpenSystemProtection={onOpenSystemProtection}
        scanCancelled={Boolean(scan?.cancelled)}
        scanError={scanError}
        onDismissScanError={() => setScanError(null)}
        jobError={jobError}
        onDismissJobError={() => setJobError(null)}
        hardwareError={scan?.hardwareError ?? null}
        sourceErrors={scan?.sourceErrors ?? []}
      />

      <TabsBar
        tab={tab}
        driversCount={drivers.length}
        softwareCount={software.length}
        query={query}
        searchDisabled={!scan || scanning}
        searchInputRef={searchInputRef}
        onTabChange={setTab}
        onQueryChange={setQuery}
      />

      <ItemsPanel
        tab={tab}
        scanning={scanning}
        scan={scan}
        scanningSources={scanningSources}
        normalizedQuery={normalizedQuery}
        visible={filteredVisible}
        upToDate={filteredUpToDate}
        selected={selected}
        rowStates={rowStates}
        busy={busy}
        upToDateReveal={upToDateReveal}
        onToggle={toggle}
        onToggleAll={toggleAll}
        onOpenDetails={onOpenDetails}
        onIgnore={onIgnore}
        onRetry={onRetry}
        onClearSearch={() => setQuery("")}
        onCancelCheck={onCancelCheck}
      />

      {logOpen ? <LogDrawer logs={logs} onOpenLogsFolder={onOpenLogsFolder} /> : null}

      <ActionBar
        scanExists={Boolean(scan)}
        itemsCount={items.length}
        upToDateCount={upToDateAll.length}
        selectedCount={selectedIds.length}
        logOpen={logOpen}
        onToggleLog={() => setLogOpen((open) => !open)}
        onCopyDiagnostics={() => void onCopyDiagnostics()}
        jobRunning={jobRunning}
        jobPaused={jobPaused}
        jobCancelling={jobCancelling}
        busy={busy}
        onPauseToggle={onPauseToggle}
        onCancelJob={onCancelJob}
        onInstall={() => void runInstall()}
        appVersion={appVersion}
        onOpenAbout={() => setAboutOpen(true)}
        updateStatus={update.status}
        updateBusy={updateBusy}
        onCheckAppUpdates={() => void updater.checkForUpdates(true)}
      />

      <SettingsDialog
        open={settingsOpen}
        settings={settings}
        autostart={autostart}
        softwareItems={softwareItems}
        onSettingsChange={onSettingsChange}
        onReplaceSettings={replaceSettings}
        onAutostartChange={onAutostartChange}
        onClose={onCloseSettings}
      />
      <BackupsDialog
        open={backupsOpen}
        busy={busy}
        retention={settings.backupRetention}
        onClose={() => setBackupsOpen(false)}
      />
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
