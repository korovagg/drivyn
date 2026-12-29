// Browser mock of the Tauri IPC bridge used by the Playwright UI tests. It replaces
// `window.__TAURI_INTERNALS__` so the real React app runs against a controllable fake backend.

export interface MockTauriOptions {
  settings?: Record<string, unknown>;
  backups?: Array<{ name: string; driverCount: number; sizeBytes: number }>;
  backupDrivers?: Array<Record<string, unknown>>;
  lastScan?: Record<string, unknown> | null;
  pendingNotificationAction?: string | null;
  windowVisible?: boolean;
  /** Entries written to localStorage before the app boots (tests the legacy settings migration). */
  legacyLocalStorage?: Record<string, string>;
}

export interface MockTauriApi {
  calls: Array<{ cmd: string; args: Record<string, unknown> }>;
  emit: (event: string, payload: unknown) => void;
  completeScan: (result: unknown) => void;
  failScan: (error: unknown) => void;
  completeInstall: (summary: unknown) => void;
  failInstall: (error: unknown) => void;
  setSettings: (settings: Record<string, unknown>) => void;
  pendingNotification?: string | null;
  settings: Record<string, unknown>;
}

export function mockTauri(options: MockTauriOptions = {}): void {
  if (options.legacyLocalStorage) {
    for (const [key, value] of Object.entries(options.legacyLocalStorage)) {
      window.localStorage.setItem(key, value);
    }
  }
  const defaultSettings: Record<string, unknown> = {
    language: "en",
    theme: "light",
    autoScan: false,
    autoAppUpdates: false,
    backgroundChecks: true,
    backgroundIntervalHours: 3,
    startMinimized: true,
    autoUpdateSoftware: false,
    autoUpdateSelected: [],
    sources: {
      windows_update: true,
      nvidia: true,
      amd: true,
      intel: true,
      catalog: true,
      winget: true,
    },
    backupRetention: 3,
    ignored: [],
  };
  const settings = { ...defaultSettings, ...(options.settings ?? {}) };
  const calls: Array<{ cmd: string; args: Record<string, unknown> }> = [];
  const callbacks = new Map<number, (payload: unknown) => void>();
  let nextCallback = 1;
  let nextEventId = 1;
  const listeners = new Map<string, Array<{ eventId: number; handlerId: number }>>();
  const pending: {
    scan?: (value: unknown) => void;
    scanReject?: (error: unknown) => void;
    install?: (value: unknown) => void;
    installReject?: (error: unknown) => void;
  } = {};

  const api: MockTauriApi = {
    calls,
    settings,
    pendingNotification: options.pendingNotificationAction ?? null,
    emit(event, payload) {
      for (const listener of listeners.get(event) ?? []) {
        const callback = callbacks.get(listener.handlerId);
        callback?.({ event, id: listener.eventId, payload });
      }
    },
    completeScan(result) {
      pending.scan?.(result);
      pending.scan = undefined;
    },
    failScan(error) {
      pending.scanReject?.(error);
      pending.scan = undefined;
    },
    completeInstall(summary) {
      pending.install?.(summary);
      pending.install = undefined;
    },
    failInstall(error) {
      pending.installReject?.(error);
      pending.install = undefined;
    },
    setSettings(next) {
      Object.assign(settings, next);
    },
  };
  (window as unknown as { __mockTauri: MockTauriApi }).__mockTauri = api;

  const invoke = async (cmd: string, args: Record<string, unknown> = {}): Promise<unknown> => {
    calls.push({ cmd, args });
    switch (cmd) {
      case "get_settings":
        return { ...settings };
      case "save_settings":
        Object.assign(settings, args.settings as Record<string, unknown>);
        return { ...settings };
      case "get_last_scan":
        return options.lastScan ?? null;
      case "take_pending_check":
        return false;
      case "take_pending_notification_action": {
        const action = api.pendingNotification ?? null;
        api.pendingNotification = null;
        return action;
      }
      case "get_autostart":
        return false;
      case "set_autostart":
      case "set_update_count":
      case "notify_updates":
      case "cancel_scan":
      case "cancel_job":
      case "set_job_paused":
      case "copy_to_clipboard":
      case "open_url":
      case "open_external_url":
      case "open_system_protection":
      case "open_data_folder":
      case "reboot_now":
        return null;
      case "list_driver_backups":
        return options.backups ?? [];
      case "list_driver_backup_drivers":
        return options.backupDrivers ?? [];
      case "get_history":
        return [];
      case "check_updates":
        return new Promise((resolve, reject) => {
          pending.scan = resolve;
          pending.scanReject = reject;
        });
      case "install_items":
        return new Promise((resolve, reject) => {
          pending.install = resolve;
          pending.installReject = reject;
        });
      case "plugin:app|version":
        return "0.6.0";
      case "plugin:updater|check":
        return null;
      case "plugin:notification|is_permission_granted":
        return true;
      case "plugin:notification|notify":
        return null;
      case "plugin:event|listen": {
        const event = args.event as string;
        const handlerId = args.handler as number;
        const eventId = nextEventId++;
        const list = listeners.get(event) ?? [];
        list.push({ eventId, handlerId });
        listeners.set(event, list);
        return eventId;
      }
      case "plugin:event|unlisten": {
        const event = args.event as string;
        const eventId = args.eventId as number;
        const list = (listeners.get(event) ?? []).filter((item) => item.eventId !== eventId);
        listeners.set(event, list);
        return null;
      }
      case "plugin:window|is_visible":
        return options.windowVisible ?? true;
      case "plugin:window|is_minimized":
        return false;
      case "plugin:window|is_focused":
        return true;
      default:
        return null;
    }
  };

  (window as unknown as { __TAURI_EVENT_PLUGIN_INTERNALS__: unknown }).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener(event: string, eventId: number) {
      const list = (listeners.get(event) ?? []).filter((item) => item.eventId !== eventId);
      listeners.set(event, list);
    },
  };

  (window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = {
    invoke,
    transformCallback(callback: (payload: unknown) => void, _once = false) {
      const id = nextCallback++;
      callbacks.set(id, callback);
      return id;
    },
    unregisterCallback(id: number) {
      callbacks.delete(id);
    },
    metadata: {
      currentWindow: { label: "main" },
      currentWebview: { label: "main", windowLabel: "main" },
    },
  };
}
