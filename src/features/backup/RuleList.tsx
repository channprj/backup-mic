import { useState } from "react";
import { ArchiveIcon, CopyIcon, PencilIcon, PlusIcon, RotateCcwIcon } from "lucide-react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemGroup,
  ItemTitle,
} from "@/components/ui/item";
import { Spinner } from "@/components/ui/spinner";
import { cn } from "@/lib/utils";
import type { BackupRule, BackupRuleDraft } from "./contracts";
import { SettingsSection } from "./SettingsControls";

export interface RuleListProps {
  rules: BackupRule[];
  busyRuleId: string | null;
  onAdd: () => void;
  onEdit: (rule: BackupRule) => void;
  onDuplicate: (rule: BackupRule) => void;
  onArchive: (ruleId: string) => Promise<void>;
  onRestoreDji: () => Promise<void>;
}

const dateFolderLayoutLabels: Record<BackupRule["date_folder_layout"], string> = {
  year_month_day: "YYYY/MM/DD/",
  year_month: "YYYY/MM/",
  compact_date: "YYMMDD/",
};

export function duplicateRuleDraft(rule: BackupRule): BackupRuleDraft {
  return {
    id: null,
    name: `${rule.name} 복사본`,
    archive_directory_name: `${rule.archive_directory_name} 복사본`,
    enabled: true,
    volume_name_glob: rule.volume_name_glob,
    required_path_globs: [...rule.required_path_globs],
    backup_file_globs: [...rule.backup_file_globs],
    session_directory_globs: [...rule.session_directory_globs],
    filename_prefix: rule.filename_prefix,
    filename_suffix: rule.filename_suffix,
    date_folder_layout: rule.date_folder_layout,
  };
}

export function RuleList({
  rules,
  busyRuleId,
  onAdd,
  onEdit,
  onDuplicate,
  onArchive,
  onRestoreDji,
}: RuleListProps) {
  const [archiveCandidate, setArchiveCandidate] = useState<BackupRule | null>(null);
  const [confirmingArchive, setConfirmingArchive] = useState(false);
  const ordered = [...rules].sort(
    (left, right) =>
      Number(right.is_dji_preset) - Number(left.is_dji_preset) ||
      left.name.localeCompare(right.name),
  );
  const dji = ordered.find((rule) => rule.is_dji_preset);
  const busy = busyRuleId !== null;

  function requestArchive(rule: BackupRule) {
    if (rule.archive_directory_locked || rule.is_dji_preset) {
      setArchiveCandidate(rule);
      setConfirmingArchive(true);
    } else {
      void onArchive(rule.id);
    }
  }

  return (
    <SettingsSection
      id="recorder-rules-title"
      title="녹음기 규칙"
      description="녹음기별로 백업할 파일과 파일 이름을 정합니다."
      action={
        <>
          {dji ? (
            <Button variant="ghost" size="sm" disabled={busy} onClick={() => void onRestoreDji()}>
              {busyRuleId === dji.id ? <Spinner /> : <RotateCcwIcon />}
              DJI 기본값 복원
            </Button>
          ) : null}
          <Button
            variant="outline"
            size="sm"
            aria-label="녹음기 규칙 추가"
            disabled={busy}
            onClick={onAdd}
          >
            <PlusIcon />
            규칙 추가
          </Button>
        </>
      }
    >
      <ItemGroup className="divide-y">
        {ordered.map((rule) => (
          <Item key={rule.id} role="listitem" className="gap-4">
            <ItemContent className={cn(rule.archived && "opacity-60")}>
              <ItemTitle>
                {rule.name}
                {rule.is_dji_preset ? <Badge variant="secondary">기본 규칙</Badge> : null}
                {!rule.enabled ? <Badge variant="outline">사용 안 함</Badge> : null}
                {rule.archived ? <Badge variant="outline">보관됨</Badge> : null}
              </ItemTitle>
              <ItemDescription>
                {rule.volume_name_glob === "*" ? "모든 녹음기" : rule.volume_name_glob} ·{" "}
                {rule.backup_file_globs.join(", ")}
              </ItemDescription>
              <ItemDescription className="font-mono">
                {rule.archive_directory_name}/{dateFolderLayoutLabels[rule.date_folder_layout]}
              </ItemDescription>
            </ItemContent>
            <ItemActions className="gap-0.5">
              <Button
                variant="ghost"
                size="icon"
                aria-label={`${rule.name} 편집`}
                title="편집"
                disabled={busy || rule.archived}
                onClick={() => onEdit(rule)}
              >
                <PencilIcon />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                aria-label={`${rule.name} 복제`}
                title="복제"
                disabled={busy}
                onClick={() => onDuplicate(rule)}
              >
                <CopyIcon />
              </Button>
              {!rule.archived ? (
                <Button
                  variant="ghost"
                  size="icon"
                  aria-label={`${rule.name} 보관`}
                  title="보관"
                  disabled={busy}
                  onClick={() => requestArchive(rule)}
                >
                  {busyRuleId === rule.id ? <Spinner /> : <ArchiveIcon />}
                </Button>
              ) : null}
            </ItemActions>
          </Item>
        ))}
      </ItemGroup>

      <AlertDialog open={confirmingArchive} onOpenChange={setConfirmingArchive}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{archiveCandidate?.name} 규칙을 보관할까요?</AlertDialogTitle>
            <AlertDialogDescription>
              규칙은 더 이상 새 녹음기에 적용되지 않지만 기존 백업 기록은 유지됩니다.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>취소</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                if (archiveCandidate) void onArchive(archiveCandidate.id);
              }}
            >
              규칙 보관
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </SettingsSection>
  );
}
