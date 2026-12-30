import { useEffect, useRef, useState, type ReactNode } from "react";
import { CheckIcon, HardDriveIcon, MicIcon, ShieldCheckIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Item, ItemContent, ItemDescription, ItemMedia, ItemTitle } from "@/components/ui/item";
import { Spinner } from "@/components/ui/spinner";
import { cn, enter } from "@/lib/utils";
import { AutomaticTrashDialog } from "./AutomaticTrashDialog";
import type { BackupActions } from "./client";
import type { AppSnapshot } from "./contracts";
import { FailureAlert } from "./FailureAlert";
import { describeError, type ActionError } from "./format";
import { SettingRow } from "./SettingsControls";
import { StorageRows } from "./StorageRows";

type SetupSettingKey = keyof AppSnapshot["settings"];

export type SetupActions = Pick<
  BackupActions,
  | "chooseDestination"
  | "openPrivacySettings"
  | "completeInitialSetup"
  | "setAutomaticBackup"
  | "setM4aConversion"
  | "setAutomaticTrash"
  | "setAutostart"
>;

interface SetupFlowProps {
  snapshot: AppSnapshot;
  actions: SetupActions;
  busy: boolean;
}

export function SetupFlow({ snapshot, actions, busy }: SetupFlowProps) {
  const [viewSnapshot, setViewSnapshot] = useState(snapshot);
  const [pending, setPending] = useState<string | null>(null);
  const [actionError, setActionError] = useState<ActionError | null>(null);
  const [confirmAutomaticTrash, setConfirmAutomaticTrash] = useState(false);
  const pendingRef = useRef<string | null>(null);

  useEffect(() => {
    setViewSnapshot((current) => (snapshot.revision > current.revision ? snapshot : current));
  }, [snapshot]);

  async function run(
    key: string,
    operation: () => Promise<AppSnapshot>,
    errorTitle: string,
  ): Promise<AppSnapshot | null> {
    if (pendingRef.current || busy) return null;
    pendingRef.current = key;
    setPending(key);
    setActionError(null);
    try {
      const persisted = await operation();
      setViewSnapshot(persisted);
      return persisted;
    } catch (error) {
      setActionError(describeError(error, { title: errorTitle }));
      return null;
    } finally {
      pendingRef.current = null;
      setPending(null);
    }
  }

  async function chooseDestination() {
    await run("destination", actions.chooseDestination, "백업 폴더를 설정하지 못했습니다");
  }

  async function openPrivacySettings() {
    setActionError(null);
    try {
      await actions.openPrivacySettings();
    } catch (error) {
      setActionError(describeError(error, { title: "시스템 설정을 열지 못했습니다" }));
    }
  }

  async function persistSetting(
    key: SetupSettingKey,
    enabled: boolean,
    operation: () => Promise<AppSnapshot>,
  ) {
    if (pendingRef.current || busy) return;
    const previous = viewSnapshot;
    setViewSnapshot((current) => ({
      ...current,
      settings: { ...current.settings, [key]: enabled },
    }));
    const persisted = await run(key, operation, "설정을 저장하지 못했습니다");
    if (!persisted) setViewSnapshot(previous);
  }

  const locked = busy || pending !== null;
  const failure = actionError ? <FailureAlert failure={actionError} /> : null;

  if (viewSnapshot.setup_state === "ready") {
    return (
      <SetupStep
        icon={<ShieldCheckIcon />}
        title="백업 준비가 끝났습니다"
        description="DJI Mic Mini 2S 기본 규칙이 등록되어 있습니다. 다른 녹음기는 설정에서 추가할 수 있습니다."
      />
    );
  }

  if (viewSnapshot.setup_state === "needs_destination") {
    return (
      <SetupStep
        icon={<HardDriveIcon />}
        title="백업 폴더를 확인해 주세요"
        description="녹음은 선택한 폴더 안에서 녹음기별 규칙과 날짜에 따라 정리됩니다."
      >
        <p className="text-xs text-muted-foreground">
          DJI Mic Mini 2S 기본 규칙은 이미 준비되어 있으며 폴더 경로는 앱 밖으로 전송되지 않습니다.
        </p>
        {failure}
        <Button size="lg" disabled={locked} onClick={() => void chooseDestination()}>
          {pending === "destination" ? <Spinner /> : null}
          백업 폴더 선택
        </Button>
      </SetupStep>
    );
  }

  const settings: Array<{
    key: SetupSettingKey & string;
    label: string;
    checked: boolean;
    onChange: (enabled: boolean) => void;
  }> = [
    {
      key: "automatic_backup",
      label: "자동으로 백업",
      checked: viewSnapshot.settings.automatic_backup,
      onChange: (enabled) =>
        void persistSetting("automatic_backup", enabled, () => actions.setAutomaticBackup(enabled)),
    },
    {
      key: "m4a_conversion",
      label: "WAV 백업 후 M4A로 변환",
      checked: viewSnapshot.settings.m4a_conversion,
      onChange: (enabled) =>
        void persistSetting("m4a_conversion", enabled, () => actions.setM4aConversion(enabled)),
    },
    {
      key: "automatic_trash",
      label: "백업 후 휴지통으로 이동",
      checked: viewSnapshot.settings.automatic_trash,
      onChange: (enabled) => {
        if (enabled) setConfirmAutomaticTrash(true);
        else {
          void persistSetting("automatic_trash", false, () =>
            actions.setAutomaticTrash(false, false),
          );
        }
      },
    },
    {
      key: "autostart",
      label: "로그인할 때 시작",
      checked: viewSnapshot.settings.autostart,
      onChange: (enabled) =>
        void persistSetting("autostart", enabled, () => actions.setAutostart(enabled)),
    },
  ];

  return (
    <>
      <SetupStep
        icon={<ShieldCheckIcon />}
        title="기본 설정을 확인해 주세요"
        description="아래 값은 지금 바꿀 수 있으며, 확인을 마칠 때까지 백업은 시작되지 않습니다."
      >
        <Card className="gap-0 divide-y overflow-hidden py-0">
          <StorageRows
            snapshot={viewSnapshot}
            pending={pending === "destination"}
            locked={locked}
            onChoose={() => void chooseDestination()}
            onOpenPrivacySettings={() => void openPrivacySettings()}
          />
          {settings.map(({ key, ...setting }) => (
            <SettingRow
              key={key}
              id={`setup-${key}`}
              pending={pending === key}
              disabled={locked && pending !== key}
              {...setting}
            />
          ))}
          <Item>
            <ItemMedia>
              <MicIcon className="size-4 text-muted-foreground" aria-hidden="true" />
            </ItemMedia>
            <ItemContent>
              <ItemTitle>DJI Mic Mini 2S</ItemTitle>
              <ItemDescription>기본 제공 · DJI-MIC-1 / DJI-MIC-2 · T01 · T02</ItemDescription>
            </ItemContent>
          </Item>
        </Card>
        {failure}
        <Button
          size="lg"
          disabled={locked || !viewSnapshot.destination_display}
          onClick={() =>
            void run("complete", actions.completeInitialSetup, "초기 설정을 완료하지 못했습니다")
          }
        >
          {pending === "complete" ? <Spinner /> : <CheckIcon />}
          설정 확인 완료
        </Button>
      </SetupStep>

      <AutomaticTrashDialog
        open={confirmAutomaticTrash}
        onOpenChange={setConfirmAutomaticTrash}
        onConfirm={() =>
          void persistSetting("automatic_trash", true, () => actions.setAutomaticTrash(true, true))
        }
      />
    </>
  );
}

function SetupStep({
  icon,
  title,
  description,
  children,
}: {
  icon: ReactNode;
  title: string;
  description: string;
  children?: ReactNode;
}) {
  return (
    // Keyed by its title so moving to the next step replays the entrance.
    <div key={title} className={cn("flex flex-col gap-4", enter)}>
      <div className="flex flex-col gap-1.5 pt-1">
        <span
          className="mb-1 flex size-9 items-center justify-center rounded-full bg-primary/10 text-primary [&_svg]:size-5"
          aria-hidden="true"
        >
          {icon}
        </span>
        <h2 className="text-base font-semibold">{title}</h2>
        <p className="text-muted-foreground">{description}</p>
      </div>
      {children}
    </div>
  );
}
