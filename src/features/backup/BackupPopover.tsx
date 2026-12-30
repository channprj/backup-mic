import type { BackupActions } from "./client";
import type { AppSnapshot } from "./contracts";
import { FailureAlert } from "./FailureAlert";
import { FolderChangeDialog } from "./FolderChangeDialog";
import { isWaitingForDevice, storageProblem } from "./format";
import { ActivityFeed, PopoverFooter, PopoverHeader } from "./PopoverChrome";
import {
  ActiveStatus,
  FailureStatus,
  RecorderList,
  SettledStatus,
  StorageStatus,
} from "./PopoverStatus";
import { SetupFlow } from "./SetupFlow";
import { TrashDialog } from "./TrashDialog";
import { usePopoverActions } from "./usePopoverActions";

/** Phases where a run is under way, so the popover shows progress rather than a summary. */
const activePhases = new Set([
  "detecting",
  "scanning",
  "checking_capacity",
  "copying",
  "verifying",
]);

/** Failures that say what the folder's own status says, while it is shown. */
const unusableFolderCodes = new Set([
  "destination_volume_missing",
  "destination_folder_missing",
  "destination_permission_denied",
  "destination_unavailable",
]);

interface BackupPopoverProps {
  snapshot: AppSnapshot;
  actions: BackupActions;
}

export function BackupPopover({ snapshot, actions }: BackupPopoverProps) {
  const setupComplete = snapshot.setup_state === "ready";
  const active = activePhases.has(snapshot.phase) || snapshot.current_stage !== null;
  const waitingForDevice = isWaitingForDevice(snapshot);
  const problem = storageProblem(snapshot);
  // A run that has started reports its own end. Waiting for a recorder would promise a backup
  // that the folder does not allow.
  const blocked = problem !== null && (!active || waitingForDevice);
  const explained = (messageCode: string) => blocked && unusableFolderCodes.has(messageCode);
  const failed =
    !active &&
    (snapshot.phase === "error" || snapshot.phase === "partial_failure") &&
    !explained(snapshot.error?.message_code ?? snapshot.message_code);
  const mountedCount = snapshot.sources.filter(({ mounted }) => mounted).length;
  const {
    pending,
    busy,
    cancelRequested,
    proposal,
    actionError,
    runQuietly,
    refreshAndBackup,
    cancelCurrentBackup,
    prepare,
    confirm,
    confirmFolderChange,
    dismissProposal,
  } = usePopoverActions({ snapshot, actions, active, canBackUp: setupComplete && !blocked });

  const openLogs = () => runQuietly("logs", actions.openLogs);

  return (
    <main className="flex h-dvh flex-col" aria-label="Backup Mic">
      <PopoverHeader
        mountedCount={mountedCount}
        setupComplete={setupComplete}
        canBackUp={!active && !blocked}
        busy={busy}
        pending={pending}
        onRefresh={() => void refreshAndBackup()}
        onShowSettings={() => runQuietly("settings", actions.showSettings)}
      />

      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto overscroll-contain px-4 pt-0.5 pb-4">
        {setupComplete ? (
          <>
            <section className="flex flex-col gap-3" aria-live="polite">
              {blocked ? (
                <StorageStatus
                  key={problem.status}
                  snapshot={snapshot}
                  problem={problem}
                  pending={pending}
                  onChooseDestination={() => runQuietly("destination", actions.chooseDestination)}
                  onOpenPrivacySettings={() => runQuietly("privacy", actions.openPrivacySettings)}
                />
              ) : active ? (
                <ActiveStatus key={waitingForDevice ? "waiting" : "active"} snapshot={snapshot} />
              ) : failed ? null : (
                <SettledStatus
                  key={snapshot.phase}
                  snapshot={snapshot}
                  mountedCount={mountedCount}
                />
              )}
              {failed ? (
                <FailureStatus snapshot={snapshot} busy={busy} onOpenLogs={openLogs} />
              ) : null}
              {actionError && !snapshot.folder_change && !explained(actionError.messageCode) ? (
                <FailureAlert
                  failure={actionError}
                  busy={busy}
                  onOpenLogs={snapshot.current_log_available ? openLogs : undefined}
                />
              ) : null}
            </section>

            <RecorderList
              snapshot={snapshot}
              active={active}
              storageUsable={problem === null}
              pending={pending}
              onPrepareTrash={prepare}
            />

            <ActivityFeed activity={snapshot.recent_activity} />
          </>
        ) : (
          <section aria-label="초기 설정">
            <SetupFlow snapshot={snapshot} actions={actions} busy={busy} />
          </section>
        )}
      </div>

      <PopoverFooter
        setupComplete={setupComplete}
        active={active}
        busy={busy}
        pending={pending}
        cancelRequested={cancelRequested}
        problem={blocked ? problem : null}
        logAvailable={snapshot.current_log_available}
        onRefresh={() => void refreshAndBackup()}
        onCancel={() => void cancelCurrentBackup()}
        onOpenDestination={() => runQuietly("open", actions.openDestination)}
        onOpenLogs={openLogs}
        onQuit={() => runQuietly("quit", actions.quitApp)}
      />

      <FolderChangeDialog
        snapshot={snapshot}
        busy={pending === "folder-change"}
        failure={actionError}
        onConfirm={confirmFolderChange}
        onCancel={() => runQuietly("folder-change", actions.cancelFolderChange)}
      />

      <TrashDialog
        proposal={proposal}
        busy={pending === "confirm-trash"}
        error={proposal ? (actionError?.detail ?? null) : null}
        onOpenChange={(open) => {
          if (!open) dismissProposal();
        }}
        onConfirm={confirm}
      />
    </main>
  );
}
