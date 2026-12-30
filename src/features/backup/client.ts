import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { z } from "zod";
import {
  appSnapshotSchema,
  backupRuleDraftSchema,
  folderChangeAnswerSchema,
  freeSpaceReserveGibSchema,
  rescanIntervalSecondsSchema,
  ruleTestResultSchema,
  trashProposalSummarySchema,
  type AppSnapshot,
  type BackupRuleDraft,
  type FolderChangeAnswer,
  type RuleTestResult,
  type TrashProposalSummary,
} from "./contracts";

const opaqueIdSchema = z.string().uuid();
const snapshotEvent = "app-snapshot-changed";

async function invokeSnapshot(command: string, args?: Record<string, unknown>) {
  return appSnapshotSchema.parse(await invoke(command, args));
}

export function getAppSnapshot(): Promise<AppSnapshot> {
  return invokeSnapshot("get_app_snapshot");
}

export async function backupNow(): Promise<void> {
  await invoke("backup_now");
}

export async function cancelBackup(): Promise<void> {
  await invoke("cancel_backup");
}

export function chooseDestination(): Promise<AppSnapshot> {
  return invokeSnapshot("choose_destination");
}

/** Answers the question the snapshot's `folder_change` asks. */
export function confirmFolderChange(answer: FolderChangeAnswer): Promise<AppSnapshot> {
  return invokeSnapshot("confirm_folder_change", {
    answer: folderChangeAnswerSchema.parse(answer),
  });
}

export function cancelFolderChange(): Promise<AppSnapshot> {
  return invokeSnapshot("cancel_folder_change");
}

export async function openPrivacySettings(): Promise<void> {
  await invoke("open_privacy_settings");
}

export function completeInitialSetup(): Promise<AppSnapshot> {
  return invokeSnapshot("complete_initial_setup");
}

export function saveBackupRule(draft: BackupRuleDraft): Promise<AppSnapshot> {
  return invokeSnapshot("save_backup_rule", { draft: backupRuleDraftSchema.parse(draft) });
}

export function archiveBackupRule(ruleId: string): Promise<AppSnapshot> {
  return invokeSnapshot("archive_backup_rule", { ruleId: opaqueIdSchema.parse(ruleId) });
}

export function restoreDjiRule(): Promise<AppSnapshot> {
  return invokeSnapshot("restore_dji_rule");
}

export async function testBackupRule(draft: BackupRuleDraft): Promise<RuleTestResult> {
  const result = await invoke("test_backup_rule", { draft: backupRuleDraftSchema.parse(draft) });
  return ruleTestResultSchema.parse(result);
}

export async function prepareTrash(sourceId: string): Promise<TrashProposalSummary> {
  const safeSourceId = opaqueIdSchema.parse(sourceId);
  return trashProposalSummarySchema.parse(await invoke("prepare_trash", { sourceId: safeSourceId }));
}

export function confirmTrash(proposalId: string): Promise<AppSnapshot> {
  return invokeSnapshot("confirm_trash", {
    proposalId: opaqueIdSchema.parse(proposalId),
  });
}

export function setAutostart(enabled: boolean): Promise<AppSnapshot> {
  return invokeSnapshot("set_autostart", { enabled: z.boolean().parse(enabled) });
}

export async function showSettings(): Promise<void> {
  await invoke("show_settings");
}

export function setAutomaticBackup(enabled: boolean): Promise<AppSnapshot> {
  return invokeSnapshot("set_automatic_backup", { enabled: z.boolean().parse(enabled) });
}

export function setM4aConversion(enabled: boolean): Promise<AppSnapshot> {
  return invokeSnapshot("set_m4a_conversion", { enabled: z.boolean().parse(enabled) });
}

export function setAutomaticTrash(
  enabled: boolean,
  acknowledged: boolean,
): Promise<AppSnapshot> {
  return invokeSnapshot("set_automatic_trash", {
    enabled: z.boolean().parse(enabled),
    acknowledged: z.boolean().parse(acknowledged),
  });
}

export function setFreeSpaceReserve(gibibytes: number): Promise<AppSnapshot> {
  return invokeSnapshot("set_free_space_reserve", {
    gibibytes: freeSpaceReserveGibSchema.parse(gibibytes),
  });
}

export function setRescanInterval(seconds: number): Promise<AppSnapshot> {
  return invokeSnapshot("set_rescan_interval", {
    seconds: rescanIntervalSecondsSchema.parse(seconds),
  });
}

export async function openDestination(): Promise<void> {
  await invoke("open_destination");
}

export async function openLogs(): Promise<void> {
  await invoke("open_logs");
}

export async function quitApp(): Promise<void> {
  await invoke("quit_app");
}

export function listenForSnapshots(
  onSnapshot: (snapshot: AppSnapshot) => void,
): Promise<UnlistenFn> {
  return listen(snapshotEvent, (event) => {
    onSnapshot(appSnapshotSchema.parse(event.payload));
  });
}

export const backupClient = {
  backupNow,
  cancelBackup,
  chooseDestination,
  confirmFolderChange,
  cancelFolderChange,
  openPrivacySettings,
  completeInitialSetup,
  saveBackupRule,
  archiveBackupRule,
  restoreDjiRule,
  testBackupRule,
  prepareTrash,
  confirmTrash,
  setAutostart,
  showSettings,
  setAutomaticBackup,
  setM4aConversion,
  setAutomaticTrash,
  setFreeSpaceReserve,
  setRescanInterval,
  openDestination,
  openLogs,
  quitApp,
};

export type BackupActions = typeof backupClient;
