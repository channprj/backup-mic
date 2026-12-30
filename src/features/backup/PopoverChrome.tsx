import {
  FileTextIcon,
  FolderOpenIcon,
  PowerIcon,
  RefreshCwIcon,
  SettingsIcon,
  XIcon,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemMedia,
  ItemTitle,
} from "@/components/ui/item";
import { Spinner } from "@/components/ui/spinner";
import { cn } from "@/lib/utils";
import type { AppSnapshot } from "./contracts";
import { activityLabel, formatBytes, formatTime, type StorageProblem } from "./format";
import { ProductMark } from "./ProductMark";

export function PopoverHeader({
  mountedCount,
  setupComplete,
  canBackUp,
  busy,
  pending,
  onRefresh,
  onShowSettings,
}: {
  mountedCount: number;
  setupComplete: boolean;
  canBackUp: boolean;
  busy: boolean;
  pending: string | null;
  onRefresh: () => void;
  onShowSettings: () => void;
}) {
  return (
    <header className="flex items-center gap-2.5 px-4 pt-3.5 pb-3">
      <ProductMark />
      <div className="min-w-0 flex-1">
        <h1 className="leading-tight font-semibold">Backup Mic</h1>
        {setupComplete ? (
          <p
            className="flex items-center gap-1.5 text-xs text-muted-foreground"
            role="status"
            aria-label={`${mountedCount}개 녹음기 연결됨`}
          >
            <span
              className={cn(
                "size-1.5 rounded-full transition-colors",
                mountedCount > 0 ? "bg-success" : "bg-muted-foreground/50",
              )}
              aria-hidden="true"
            />
            {mountedCount > 0 ? `녹음기 ${mountedCount}개 연결됨` : "연결된 녹음기 없음"}
          </p>
        ) : null}
      </div>
      {setupComplete ? (
        <div className="flex items-center gap-0.5">
          <Button
            variant="ghost"
            size="icon"
            aria-label="녹음기 다시 확인 및 백업"
            title="녹음기 다시 확인 및 백업 (⌘R)"
            disabled={!canBackUp || busy}
            onClick={onRefresh}
          >
            {pending === "backup" ? <Spinner /> : <RefreshCwIcon />}
          </Button>
          <Button
            variant="ghost"
            size="icon"
            aria-label="설정"
            title="설정"
            disabled={busy}
            onClick={onShowSettings}
          >
            <SettingsIcon />
          </Button>
        </div>
      ) : null}
    </header>
  );
}

const severityDot = {
  info: "bg-muted-foreground/50",
  success: "bg-success",
  warning: "bg-warning",
  error: "bg-destructive",
} as const;

export function ActivityFeed({ activity }: { activity: AppSnapshot["recent_activity"] }) {
  // Rust keeps the newest 50, so a position says nothing about which entry it is.
  const repeats = new Map<string, number>();
  const keyOf = (entry: (typeof activity)[number]) => {
    const identity = JSON.stringify(entry);
    const repeat = repeats.get(identity) ?? 0;
    repeats.set(identity, repeat + 1);
    return `${identity}-${repeat}`;
  };
  return (
    <section aria-labelledby="activity-title">
      <div className="flex items-baseline justify-between pb-1.5 text-xs text-muted-foreground">
        <h2 id="activity-title" className="font-medium">
          최근 활동
        </h2>
        <span className="tabular-nums">{activity.length}</span>
      </div>
      {activity.length ? (
        <ol>
          {activity.map((entry) => (
            <Item
              key={keyOf(entry)}
              asChild
              className="gap-2.5 px-0 py-1.5 animate-in fade-in-0 duration-300"
            >
              <li>
                <ItemMedia className="mt-0.5">
                  <span
                    className={cn("size-1.5 rounded-full", severityDot[entry.severity])}
                    aria-hidden="true"
                  />
                </ItemMedia>
                <ItemContent>
                  <ItemTitle className="font-normal">
                    {activityLabel(entry.code, entry.source_label)}
                  </ItemTitle>
                  <ItemDescription className="tabular-nums">
                    {formatTime(entry.occurred_at)}
                    {entry.count_value !== null ? ` · ${entry.count_value}개` : ""}
                    {entry.byte_value !== null ? ` · ${formatBytes(entry.byte_value)}` : ""}
                  </ItemDescription>
                </ItemContent>
              </li>
            </Item>
          ))}
        </ol>
      ) : (
        <p className="py-1.5 text-muted-foreground">첫 백업 활동이 여기에 기록됩니다.</p>
      )}
    </section>
  );
}

export function PopoverFooter({
  setupComplete,
  active,
  busy,
  pending,
  cancelRequested,
  problem,
  logAvailable,
  onRefresh,
  onCancel,
  onOpenDestination,
  onOpenLogs,
  onQuit,
}: {
  setupComplete: boolean;
  active: boolean;
  busy: boolean;
  pending: string | null;
  cancelRequested: boolean;
  /** Why the backup folder cannot be used, while that is what keeps a backup from starting. */
  problem: StorageProblem | null;
  logAvailable: boolean;
  onRefresh: () => void;
  onCancel: () => void;
  onOpenDestination: () => void;
  onOpenLogs: () => void;
  onQuit: () => void;
}) {
  return (
    <footer className="flex items-center gap-2 border-t px-4 py-3">
      {setupComplete ? (
        <>
          {active ? (
            <Button
              variant="outline"
              className="flex-1"
              aria-label="백업 취소"
              disabled={cancelRequested || busy}
              onClick={onCancel}
            >
              {cancelRequested ? <Spinner /> : <XIcon />}
              {cancelRequested ? "취소 중…" : "백업 취소"}
            </Button>
          ) : (
            <Button className="flex-1" disabled={busy || problem !== null} onClick={onRefresh}>
              {pending === "backup" ? <Spinner /> : null}
              {problem?.backupLabel ?? "지금 백업"}
            </Button>
          )}
          <ItemActions className="gap-0.5">
            <Button
              variant="ghost"
              size="icon"
              aria-label="백업 폴더"
              title="백업 폴더 열기"
              disabled={busy || problem !== null}
              onClick={onOpenDestination}
            >
              <FolderOpenIcon />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              aria-label="로그 열기"
              title="로그 열기"
              disabled={!logAvailable || busy}
              onClick={onOpenLogs}
            >
              <FileTextIcon />
            </Button>
          </ItemActions>
        </>
      ) : null}
      <Button
        variant="ghost"
        size="icon"
        className={setupComplete ? "-ml-1.5" : "ml-auto"}
        aria-label="앱 종료"
        title="앱 종료"
        disabled={busy}
        onClick={onQuit}
      >
        <PowerIcon />
      </Button>
    </footer>
  );
}
