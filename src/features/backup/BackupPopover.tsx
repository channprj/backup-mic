import type { BackupActions } from "./client";
import type { AppSnapshot } from "./contracts";
import { FailureAlert } from "./FailureAlert";
import { isWaitingForDevice } from "./format";
import { ActivityFeed, PopoverFooter, PopoverHeader } from "./PopoverChrome";
import { ActiveStatus, FailureStatus, RecorderList, SettledStatus } from "./PopoverStatus";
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

interface BackupPopoverProps {
  snapshot: AppSnapshot;
  actions: BackupActions;
}

export function BackupPopover({ snapshot, actions }: BackupPopoverProps) {
  const setupComplete = snapshot.setup_state === "ready";
  const active = activePhases.has(snapshot.phase) || snapshot.current_stage !== null;
  const waitingForDevice = isWaitingForDevice(snapshot);
  const failed = snapshot.phase === "error" || snapshot.phase === "partial_failure";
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
    dismissProposal,
  } = usePopoverActions({ snapshot, actions, active, setupComplete });

  const openLogs = () => runQuietly("logs", actions.openLogs);

  return (
    <main className="flex h-dvh flex-col" aria-label="Backup Mic">
      <PopoverHeader
        mountedCount={mountedCount}
        setupComplete={setupComplete}
        active={active}
        busy={busy}
        pending={pending}
        onRefresh={() => void refreshAndBackup()}
        onShowSettings={() => runQuietly("settings", actions.showSettings)}
      />

      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto overscroll-contain px-4 pt-0.5 pb-4">
        {setupComplete ? (
          <>
            <section className="flex flex-col gap-3" aria-live="polite">
              {active ? (
                <ActiveStatus key={waitingForDevice ? "waiting" : "active"} snapshot={snapshot} />
              ) : failed ? (
                <FailureStatus snapshot={snapshot} busy={busy} onOpenLogs={openLogs} />
              ) : (
                <SettledStatus
                  key={snapshot.phase}
                  snapshot={snapshot}
                  mountedCount={mountedCount}
                />
              )}
              {actionError ? (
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
        logAvailable={snapshot.current_log_available}
        onRefresh={() => void refreshAndBackup()}
        onCancel={() => void cancelCurrentBackup()}
        onOpenDestination={() => runQuietly("open", actions.openDestination)}
        onOpenLogs={openLogs}
        onQuit={() => runQuietly("quit", actions.quitApp)}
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
