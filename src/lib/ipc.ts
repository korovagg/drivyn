// Typed wrappers around Tauri commands and events. Rust never sends user-facing prose:
// errors are `{ code, params?, detail? }` and are translated by the frontend.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type ItemKind = "driver" | "software";
export type Source = "windows_update" | "nvidia" | "amd" | "intel" | "catalog" | "winget";
export type ItemStatus = "done" | "failed" | "skipped" | "cancelled";
export type JobPhase =
  | "queued"
  | "preparing"
  | "downloading"
  | "verifying"
  | "installing"
  | "paused"
  | "done"
  | "failed"
  | "skipped"
  | "cancelled";
export type ScanState = "started" | "finished" | "failed";

export interface AppError {
  code: string;
  params?: Record<string, string>;
  detail?: string;
}

export type InstallKind =
  | { type: "wua_update" }
  | { type: "winget" }
  | { type: "vendor_installer"; interactive: boolean }
  | { type: "catalog_driver" };

export interface UpdateItem {
  id: string;
  kind: ItemKind;
  source: Source;
  category: string;
  name: string;
  publisher?: string | null;
  installedVersion: string | null;
  availableVersion: string;
  releaseDate: string | null;
  sizeBytes: number | null;
  detailsUrl: string | null;
  installKind: InstallKind;
}

/** A driver or program that was checked and is already current. Never selectable. */
export interface UpToDateItem {
  kind: ItemKind;
  source: Source;
  category: string;
  name: string;
  installedVersion: string | null;
  latestVersion: string | null;
  /** Date of the installed version or of the last update installed through Drivyn. */
  updatedAt?: string | null;
}

export interface SourceError {
  source: Source;
  error: AppError;
}

export interface ScanResult {
  items: UpdateItem[];
  upToDate: UpToDateItem[];
  sourceErrors: SourceError[];
  hardwareError: AppError | null;
  /** True when the user cancelled the scan and the lists are partial. */
  cancelled?: boolean;
}

export interface ItemResult {
  id: string;
  status: ItemStatus;
  error: AppError | null;
}

export interface SafetyReport {
  backupDir: string | null;
  backupError: AppError | null;
  restorePointError: AppError | null;
}

export interface InstallSummary {
  results: ItemResult[];
  rebootRequired: boolean;
  safety: SafetyReport | null;
}

export interface ScanProgress {
  source: Source;
  state: ScanState;
  error: AppError | null;
}

export interface JobProgress {
  id: string;
  phase: JobPhase;
  percent: number | null;
  error: AppError | null;
  messageCode: string | null;
  messageParam: string | null;
}

/** Per-row UI state assembled from job-progress / item-finished events. */
export interface RowState {
  phase?: JobPhase;
  percent?: number | null;
  messageCode?: string | null;
  messageParam?: string | null;
  error?: AppError | null;
  result?: ItemStatus;
}

export type DataFolder = "logs" | "downloads" | "driver-backups";

export interface BackupInfo {
  name: string;
  driverCount: number;
  sizeBytes: number;
}

export interface BackupDriver {
  /** Relative path of the `.inf` inside the snapshot. */
  inf: string;
  name: string;
  provider: string | null;
  version: string | null;
  date: string | null;
  class: string | null;
  hardwareIds: string[];
}

export interface HistoryEntry {
  timestamp: string;
  itemId: string;
  name: string;
  kind: ItemKind;
  source: Source;
  fromVersion: string | null;
  toVersion: string;
  status: ItemStatus;
  errorCode?: string | null;
}

export interface UpdateNotificationItem {
  id: string;
  name: string;
  version: string;
}

export const EVENTS = {
  scanProgress: "scan-progress",
  jobProgress: "job-progress",
  itemFinished: "item-finished",
  safetyReport: "safety-report",
  logLine: "log-line",
  trayCheck: "tray-check",
  backgroundCheck: "background-check",
  notificationAction: "notification-action",
} as const;

export function checkUpdates(kind?: ItemKind): Promise<ScanResult> {
  return invoke<ScanResult>("check_updates", { kind: kind ?? null });
}

export function cancelScan(): Promise<void> {
  return invoke<void>("cancel_scan");
}

export function installItems(ids: string[]): Promise<InstallSummary> {
  return invoke<InstallSummary>("install_items", { ids });
}

export function cancelJob(): Promise<void> {
  return invoke<void>("cancel_job");
}

export function setJobPaused(paused: boolean): Promise<void> {
  return invoke<void>("set_job_paused", { paused });
}

export function rebootNow(): Promise<void> {
  return invoke<void>("reboot_now");
}

export function openUrl(url: string): Promise<void> {
  return invoke<void>("open_url", { url });
}

export function openExternalUrl(url: string): Promise<void> {
  return invoke<void>("open_external_url", { url });
}

export function openSystemProtection(): Promise<void> {
  return invoke<void>("open_system_protection");
}

export function listDriverBackups(): Promise<BackupInfo[]> {
  return invoke<BackupInfo[]>("list_driver_backups");
}

export function listBackupDrivers(name: string): Promise<BackupDriver[]> {
  return invoke<BackupDriver[]>("list_driver_backup_drivers", { name });
}

export function restoreDriverBackup(name: string, inf?: string | null): Promise<void> {
  return invoke<void>("restore_driver_backup", { name, inf: inf ?? null });
}

export function openDataFolder(folder: DataFolder): Promise<void> {
  return invoke<void>("open_data_folder", { folder });
}

export function getHistory(): Promise<HistoryEntry[]> {
  return invoke<HistoryEntry[]>("get_history");
}

export function copyToClipboard(text: string): Promise<void> {
  return invoke<void>("copy_to_clipboard", { text });
}

/** Lets the Rust background worker decide whether a notification is due (new set or 24h). */
export function notifyUpdates(items: UpdateNotificationItem[]): Promise<boolean> {
  return invoke<boolean>("notify_updates", { items });
}

export function takePendingNotificationAction(): Promise<string | null> {
  return invoke<string | null>("take_pending_notification_action");
}

export function setUpdateCount(count: number): Promise<void> {
  return invoke<void>("set_update_count", { count });
}

export function takePendingCheck(): Promise<boolean> {
  return invoke<boolean>("take_pending_check");
}

export function getLastScan(): Promise<ScanResult | null> {
  return invoke<ScanResult | null>("get_last_scan");
}

export function getAutostart(): Promise<boolean> {
  return invoke<boolean>("get_autostart");
}

export function setAutostart(enabled: boolean, minimized: boolean): Promise<void> {
  return invoke<void>("set_autostart", { enabled, minimized });
}

export function onEvent<T>(event: string, handler: (payload: T) => void): Promise<UnlistenFn> {
  return listen<T>(event, (message) => handler(message.payload));
}
