import { CircleCheckIcon, LockIcon, TriangleAlertIcon, UnplugIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import type { AppSnapshot } from "./contracts";
import { formatBytes, storageProblem, type StorageProblem } from "./format";
import { formatRulePreview } from "./RuleEditor";
import { FolderRow, SettingField, SettingNote } from "./SettingsControls";

export const chooseFolderAgain = "폴더 다시 지정…";

/** An icon of its own for each problem, so that color is never the only sign. */
export const storageIcons: Record<StorageProblem["status"], typeof LockIcon> = {
  volume_missing: UnplugIcon,
  folder_missing: TriangleAlertIcon,
  permission_denied: LockIcon,
};

/** The backup folder: whether it can be used, and where the next recording goes. */
export function StorageRows({
  snapshot,
  pending,
  locked = pending,
  onOpen,
  onChoose,
  onOpenPrivacySettings,
}: {
  snapshot: AppSnapshot;
  pending: boolean;
  locked?: boolean;
  onOpen?: () => void;
  onChoose: () => void;
  onOpenPrivacySettings: () => void;
}) {
  const { storage } = snapshot;
  const problem = storageProblem(snapshot);
  const rule = snapshot.backup_rules.find(({ enabled, archived }) => enabled && !archived);
  const example =
    rule &&
    formatRulePreview(
      rule,
      rule.is_dji_preset,
      snapshot.settings.m4a_conversion ? "m4a" : "wav",
    ).result;
  const nameStart = example ? example.lastIndexOf("/") + 1 : 0;
  return (
    <>
      <FolderRow
        label="백업 폴더"
        display={snapshot.destination_display}
        description={storage ? <StorageState snapshot={snapshot} problem={problem} /> : undefined}
        pending={pending}
        locked={locked}
        chooseLabel={problem?.status === "folder_missing" ? chooseFolderAgain : undefined}
        action={
          problem?.status === "permission_denied" ? (
            <Button disabled={locked} onClick={onOpenPrivacySettings}>
              시스템 설정 열기
            </Button>
          ) : null
        }
        onOpen={problem ? undefined : onOpen}
        onChoose={onChoose}
      />
      {storage?.cloud ? (
        <SettingNote>
          {storage.cloud === "icloud" ? "iCloud와" : "클라우드와"} 동기화되는 폴더입니다. 용량이 큰
          WAV도 함께 올라갑니다.
        </SettingNote>
      ) : null}
      {example && snapshot.destination_display ? (
        <SettingField
          label="다음 녹음은 이렇게 저장합니다"
          description={
            <code className="select-text">
              {example.slice(0, nameStart)}
              {/* A path too long for one line breaks before the file's name, not inside it. */}
              <span className="inline-block">{example.slice(nameStart)}</span>
            </code>
          }
        />
      ) : null}
    </>
  );
}

function StorageState({
  snapshot: { storage },
  problem,
}: {
  snapshot: AppSnapshot;
  problem: StorageProblem | null;
}) {
  if (!storage) return null;
  const Icon = problem ? storageIcons[problem.status] : CircleCheckIcon;
  const free = storage.free_bytes === null ? "" : `${formatBytes(storage.free_bytes)} `;
  return (
    // A changing amount of free space is not worth interrupting for, but losing the folder is.
    <span className="mt-0.5 flex items-start gap-1.5" aria-live={problem ? "polite" : "off"}>
      <Icon
        className={cn(
          "mt-px size-3.5 shrink-0",
          !problem && "text-success",
          problem && problem.status !== "volume_missing" && "text-warning",
        )}
        aria-hidden="true"
      />
      <span className="tabular-nums">
        {problem
          ? problem.line
          : [
              `${free}사용 가능`,
              storage.recording_count > 0
                ? `녹음 ${storage.recording_count.toLocaleString("ko-KR")}개(${formatBytes(storage.recording_bytes)})`
                : null,
            ]
              .filter(Boolean)
              .join(" · ")}
      </span>
    </span>
  );
}
