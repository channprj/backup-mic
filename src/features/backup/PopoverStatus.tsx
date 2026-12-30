import {
  CheckIcon,
  CircleAlertIcon,
  CircleIcon,
  MicIcon,
  ShieldCheckIcon,
  Trash2Icon,
  UsbIcon,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import {
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemFooter,
  ItemGroup,
  ItemMedia,
  ItemTitle,
} from "@/components/ui/item";
import { Progress } from "@/components/ui/progress";
import { Spinner } from "@/components/ui/spinner";
import { cn, enter } from "@/lib/utils";
import type { AppSnapshot, SourceSnapshot } from "./contracts";
import { FailureAlert } from "./FailureAlert";
import {
  activeTitle,
  errorCopy,
  formatBytes,
  formatCompactTime,
  isFinishing,
  isWaitingForDevice,
  retirementOutcomeLabel,
  takesTurns,
  type StorageProblem,
} from "./format";
import { chooseFolderAgain, storageIcons } from "./StorageRows";

/** Phases that come before anything is copied, when there is nothing to count yet. */
const findingPhases: ReadonlyArray<AppSnapshot["phase"]> = [
  "detecting",
  "scanning",
  "checking_capacity",
];

export function ActiveStatus({ snapshot }: { snapshot: AppSnapshot }) {
  const progress = snapshot.overall_progress;
  const waitingForDevice = isWaitingForDevice(snapshot);
  // A recorder plugged in halfway changes the phase, but a stage means files are being worked on.
  const findingFiles = snapshot.current_stage === null && findingPhases.includes(snapshot.phase);
  return (
    <Card className={enter}>
      <CardHeader>
        <CardTitle className="text-base leading-snug">{activeTitle(snapshot)}</CardTitle>
        <CardDescription>
          {waitingForDevice
            ? "녹음기를 연결하면 백업을 자동으로 시작합니다."
            : "완료될 때까지 녹음기를 연결해 두세요."}
        </CardDescription>
        {/* The title is announced; numbers that change four times a second are not. */}
        <CardAction
          aria-live="off"
          className={cn(
            "font-semibold tabular-nums",
            findingFiles ? "text-muted-foreground" : "text-2xl text-primary",
          )}
        >
          {waitingForDevice ? "대기 중" : findingFiles ? "확인 중" : `${progress.percent}%`}
        </CardAction>
      </CardHeader>
      {waitingForDevice ? null : (
        <CardContent className="flex flex-col gap-3" aria-live="off">
          <div className="flex flex-col gap-2">
            <Progress
              value={findingFiles ? undefined : progress.percent}
              aria-label={findingFiles ? "백업 파일 검색 상태" : "전체 백업 진행률"}
            />
            {findingFiles ? null : (
              <div className="flex justify-between gap-3 text-xs text-muted-foreground tabular-nums">
                <span>
                  {progress.verified_files}/{progress.total_files}개 확인
                </span>
                <span>
                  {formatBytes(progress.copied_bytes)} /{" "}
                  {formatBytes(progress.bytes_requiring_copy)}
                </span>
              </div>
            )}
          </div>
          <StageSequence snapshot={snapshot} />
        </CardContent>
      )}
    </Card>
  );
}

type Stage = NonNullable<AppSnapshot["current_stage"]>;

type Step = [label: string, stages: ReadonlyArray<Stage>];

/** Every file is checked right after it is copied or converted, so those stages take turns for
 * each file. As steps of their own they would keep completing and starting over. */
const copyStep: Step = ["전체 WAV 복사와 검증", ["copy", "source_verification"]];
const conversionStep: Step = ["128kbps M4A 변환과 검증", ["conversion", "artifact_verification"]];
/** Several recorders take turns in the same way, each copied and converted before the next. */
const turnsStep: Step = ["WAV 복사, M4A 변환과 검증", [...copyStep[1], ...conversionStep[1]]];
const retirementSteps: ReadonlyArray<Step> = [
  ["원본 재검증", ["source_revalidation"]],
  ["휴지통 이동", ["trash"]],
];

/** The steps this run will take; steps the settings leave out are not listed. */
export function StageSequence({ snapshot }: { snapshot: AppSnapshot }) {
  const visibleStage = snapshot.current_stage ?? snapshot.failure_stage;
  const isVisible = ([, stages]: Step) => stages.some((stage) => stage === visibleStage);
  const converts = snapshot.artifact_format === "m4a";
  const fileSteps = !converts
    ? [copyStep]
    : takesTurns(snapshot)
      ? [turnsStep]
      : [copyStep, conversionStep];
  const retires = converts && snapshot.retirement_mode === "automatic";
  const steps = [
    ...fileSteps,
    ...(retires || retirementSteps.some(isVisible) ? retirementSteps : []),
  ];
  const finishing = isFinishing(snapshot);
  const activeIndex = finishing ? fileSteps.length : steps.findIndex(isVisible);
  // A tick says that it was done for every file of every recorder.
  const { verified_files, total_files } = snapshot.overall_progress;
  const nothingMissed =
    total_files > 0 &&
    verified_files === total_files &&
    snapshot.sources.every((source) => source.phase !== "partial_failure");
  return (
    <ol className="flex flex-col gap-1.5" aria-label="백업 단계">
      {steps.map(([label, stages], index) => {
        const failed = stages.some((stage) => stage === snapshot.failure_stage);
        const current = !finishing && activeIndex === index;
        const complete = nothingMissed && activeIndex > index;
        return (
          <li
            key={label}
            className={cn(
              "flex items-center gap-2 transition-colors duration-200",
              failed
                ? "font-medium text-destructive"
                : current
                  ? "font-medium"
                  : "text-muted-foreground",
            )}
            aria-current={current ? "step" : undefined}
          >
            {failed ? (
              <CircleAlertIcon className="size-4" aria-hidden="true" />
            ) : current ? (
              <Spinner className="text-primary" />
            ) : complete ? (
              <CheckIcon
                className="size-4 text-success animate-in fade-in-0 zoom-in-50 duration-200"
                aria-hidden="true"
              />
            ) : (
              <CircleIcon className="size-4 scale-50 opacity-60" aria-hidden="true" />
            )}
            {label}
          </li>
        );
      })}
    </ol>
  );
}

export function SettledStatus({
  snapshot,
  mountedCount,
}: {
  snapshot: AppSnapshot;
  mountedCount: number;
}) {
  const complete = snapshot.phase === "completed_deletion_pending";
  const nothingNew = snapshot.phase === "nothing_new";
  const verified = complete || nothingNew;
  const mountedIdle = snapshot.phase === "idle" && mountedCount > 0;
  const title = complete
    ? "백업 검증 완료"
    : nothingNew
      ? "새 녹음 없음"
      : mountedIdle
        ? "녹음기 연결됨"
        : "연결 대기 중";
  const description = complete
    ? "모든 파일의 크기와 SHA-256이 일치합니다."
    : nothingNew
      ? "기존 백업도 다시 검증했습니다."
      : mountedIdle
        ? "지금 백업을 눌러 새 녹음을 확인하세요."
        : snapshot.settings.automatic_backup
          ? "녹음기를 연결하면 자동으로 백업합니다."
          : "녹음기를 연결한 뒤 지금 백업을 눌러 주세요.";
  const Icon = verified ? ShieldCheckIcon : UsbIcon;
  return (
    <Card className={enter}>
      <CardHeader>
        <CardTitle className="text-base leading-snug">{title}</CardTitle>
        <CardDescription>{description}</CardDescription>
        <CardAction
          className={cn(
            "flex size-9 items-center justify-center rounded-full",
            verified ? "bg-success/10 text-success" : "bg-muted text-muted-foreground",
          )}
        >
          <Icon className="size-5" aria-label={verified ? "검증 완료" : undefined} />
        </CardAction>
      </CardHeader>
      <CardContent>
        <dl className="grid grid-cols-3 gap-3 border-t pt-3">
          <Fact label="검증된 녹음" value={`${snapshot.overall_progress.verified_files}개`} />
          <Fact
            label="백업 용량"
            value={formatBytes(snapshot.overall_progress.bytes_requiring_copy)}
          />
          <Fact label="최근 완료" value={formatCompactTime(snapshot.last_success_at) ?? "—"} />
        </dl>
        {snapshot.settings.m4a_conversion ? null : (
          <p className="pt-3 text-xs text-muted-foreground">
            M4A 변환이 꺼져 있어 원본은 녹음기에 그대로 둡니다.
          </p>
        )}
      </CardContent>
    </Card>
  );
}

/** Why the backup folder cannot be used and what to do about it. A missing disk only waits. */
export function StorageStatus({
  snapshot,
  problem,
  pending,
  onChooseDestination,
  onOpenPrivacySettings,
}: {
  snapshot: AppSnapshot;
  problem: StorageProblem;
  pending: string | null;
  onChooseDestination: () => void;
  onOpenPrivacySettings: () => void;
}) {
  const Icon = storageIcons[problem.status];
  const waiting = problem.status === "volume_missing";
  const working = pending === "destination" || pending === "privacy";
  return (
    <Card className={enter}>
      <CardHeader>
        <CardTitle className="text-base leading-snug">{problem.title}</CardTitle>
        <CardDescription>{problem.detail}</CardDescription>
        <CardAction
          className={cn(
            "flex size-9 items-center justify-center rounded-full",
            waiting ? "bg-muted text-muted-foreground" : "bg-warning/10 text-warning",
          )}
        >
          <Icon className="size-5" aria-hidden="true" />
        </CardAction>
      </CardHeader>
      <CardContent>
        <div className="flex items-center justify-between gap-3 border-t pt-3">
          <dl className="min-w-0">
            <dt className="text-xs text-muted-foreground">백업 폴더</dt>
            <dd className="select-text">{snapshot.destination_display}</dd>
          </dl>
          {waiting ? null : (
            <Button
              aria-busy={working}
              disabled={pending !== null && !working}
              onClick={
                problem.status === "folder_missing" ? onChooseDestination : onOpenPrivacySettings
              }
            >
              {working ? (
                <span className="absolute">
                  <Spinner />
                </span>
              ) : null}
              <span className={working ? "opacity-0" : undefined}>
                {problem.status === "folder_missing" ? chooseFolderAgain : "시스템 설정 열기"}
              </span>
            </Button>
          )}
        </div>
      </CardContent>
    </Card>
  );
}

export function Fact({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd className="font-semibold tabular-nums">{value}</dd>
    </div>
  );
}

export function FailureStatus({
  snapshot,
  busy,
  onOpenLogs,
}: {
  snapshot: AppSnapshot;
  busy: boolean;
  onOpenLogs: () => void;
}) {
  const messageCode = snapshot.error?.message_code ?? snapshot.message_code;
  return (
    <>
      <FailureAlert
        failure={{ messageCode, ...errorCopy(messageCode) }}
        busy={busy}
        onOpenLogs={snapshot.current_log_available ? onOpenLogs : undefined}
      />
      {snapshot.failure_stage ? (
        <Card>
          <CardContent>
            <StageSequence snapshot={snapshot} />
          </CardContent>
        </Card>
      ) : null}
    </>
  );
}

export function RecorderList({
  snapshot,
  active,
  storageUsable,
  pending,
  onPrepareTrash,
}: {
  snapshot: AppSnapshot;
  active: boolean;
  /** Without the backup its original cannot be verified, so nothing is offered for the Trash. */
  storageUsable: boolean;
  pending: string | null;
  onPrepareTrash: (sourceId: string) => Promise<void>;
}) {
  if (snapshot.sources.length === 0) return null;
  const verified =
    storageUsable && ["completed_deletion_pending", "nothing_new"].includes(snapshot.phase);
  return (
    <section aria-label="녹음기 상태">
      <Card className="gap-0 py-0">
        <ItemGroup className="divide-y">
          {snapshot.sources.map((source) => (
            <RecorderRow
              key={source.source_id}
              source={source}
              active={active}
              showProgress={active && takesTurns(snapshot)}
              waiting={snapshot.current_stage !== null && source.phase === "scanning"}
              pending={pending}
              onPrepareTrash={
                verified && !snapshot.error && source.deletion_ready ? onPrepareTrash : undefined
              }
            />
          ))}
        </ItemGroup>
      </Card>
    </section>
  );
}

function RecorderRow({
  source,
  active,
  showProgress,
  waiting,
  pending,
  onPrepareTrash,
}: {
  source: SourceSnapshot;
  active: boolean;
  /** With one recorder the card above already counts it, so only several get their own count. */
  showProgress: boolean;
  /** Its files were found and another recorder is being backed up first. */
  waiting: boolean;
  pending: string | null;
  /** Given only while Rust says this recorder's originals may go to the Trash. */
  onPrepareTrash?: (sourceId: string) => Promise<void>;
}) {
  const { progress, volume_name: name } = source;
  const retirement = retirementOutcomeLabel(source.retirement_outcome);
  const finding = active && findingPhases.includes(source.phase);
  const failed = source.phase === "error" || source.phase === "partial_failure";
  const running =
    showProgress && source.mounted && !finding && !failed && progress.percent < 100;
  const state = !source.mounted
    ? "연결 안 됨"
    : (retirement ??
      (failed
        ? "확인 필요"
        : waiting
          ? "차례를 기다리는 중"
          : finding
            ? "확인 중"
            : progress.percent === 100
              ? "검증 완료"
              : showProgress
                ? `${progress.percent}%`
                : active
                  ? "백업 중"
                  : "연결됨"));
  return (
    <Item role="listitem">
      <ItemMedia variant="icon" className={source.mounted ? undefined : "text-muted-foreground"}>
        <MicIcon aria-hidden="true" />
      </ItemMedia>
      <ItemContent>
        <ItemTitle>{name}</ItemTitle>
        <ItemDescription className="tabular-nums">
          {source.rule_name} · {state}
        </ItemDescription>
      </ItemContent>
      <ItemActions>
        {onPrepareTrash ? (
          <Button
            variant="outline"
            size="sm"
            aria-label={`${name} 휴지통으로 이동`}
            title="백업을 다시 검증한 뒤 원본을 휴지통으로 이동합니다"
            disabled={pending !== null}
            onClick={() => void onPrepareTrash(source.source_id)}
          >
            {pending === `prepare-${source.source_id}` ? <Spinner /> : <Trash2Icon />}
            휴지통으로 이동
          </Button>
        ) : progress.total_files > 0 && (!active || (showProgress && !finding)) ? (
          <span className="text-xs text-muted-foreground tabular-nums">
            {progress.verified_files}/{progress.total_files}개
          </span>
        ) : null}
      </ItemActions>
      {running ? (
        <ItemFooter>
          <Progress className="h-1" value={progress.percent} aria-label={`${name} 백업 진행률`} />
        </ItemFooter>
      ) : null}
      {source.error ? (
        <ItemFooter>
          <p className="text-xs text-destructive" role="alert">
            {errorCopy(source.error.message_code).title} · 오류 코드: {source.error.message_code}
          </p>
        </ItemFooter>
      ) : null}
    </Item>
  );
}
