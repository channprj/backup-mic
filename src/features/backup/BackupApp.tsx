import { Skeleton } from "@/components/ui/skeleton";
import { backupClient } from "./client";
import { BackupPopover } from "./BackupPopover";
import { SnapshotUnavailable } from "./FailureAlert";
import { useBackupSnapshot } from "./useBackupSnapshot";

export function BackupApp() {
  const { snapshot, loading, errorCode, refresh } = useBackupSnapshot();

  if (loading) {
    return (
      <main className="flex h-dvh flex-col gap-4 p-4" aria-label="Backup Mic" aria-busy="true">
        <h1 className="sr-only">Backup Mic</h1>
        <Skeleton className="h-8 w-40" />
        <Skeleton className="h-36 w-full rounded-xl" />
        <Skeleton className="h-28 w-full rounded-xl" />
      </main>
    );
  }

  if (!snapshot) {
    return (
      <main className="flex h-dvh flex-col justify-center gap-4 p-4" aria-label="Backup Mic">
        <h1 className="sr-only">Backup Mic</h1>
        <SnapshotUnavailable errorCode={errorCode} onRetry={() => void refresh()} />
      </main>
    );
  }

  return <BackupPopover snapshot={snapshot} actions={backupClient} />;
}
