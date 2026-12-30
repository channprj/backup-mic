import type { AppSnapshot, Storage } from "./contracts";

/**
 * Sizes as Finder shows them, where 1 MB is 1,000,000 bytes. The space does not break, so a number
 * never ends a line without its unit.
 */
export function formatBytes(bytes: number) {
  if (bytes < 1000) return `${bytes}\u00a0B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1000;
  let unit = units[0];
  for (let index = 1; index < units.length && value >= 1000; index += 1) {
    value /= 1000;
    unit = units[index];
  }
  return `${new Intl.NumberFormat("ko-KR", {
    maximumFractionDigits: value >= 100 ? 0 : 1,
  }).format(value)}\u00a0${unit}`;
}

export function formatTime(value: string | null) {
  if (!value) return null;
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return null;
  return new Intl.DateTimeFormat("ko-KR", {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  }).format(date);
}

export function formatCompactTime(value: string | null) {
  if (!value) return null;
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return null;
  const hours = String(date.getHours()).padStart(2, "0");
  const minutes = String(date.getMinutes()).padStart(2, "0");
  return `${date.getMonth() + 1}/${date.getDate()} ${hours}:${minutes}`;
}

export function isWaitingForDevice(snapshot: AppSnapshot) {
  return snapshot.phase === "detecting" && snapshot.message_code === "waiting_for_device";
}

/** Why nothing can be backed up into the folder right now, and what the button can wait for. */
export interface StorageProblem {
  status: Exclude<Storage["status"], "available">;
  /** The state in one line, for the row that shows the folder. */
  line: string;
  title: string;
  detail: string;
  /** What "지금 백업" says while it cannot be pressed. */
  backupLabel: string;
}

export function storageProblem(snapshot: AppSnapshot): StorageProblem | null {
  const { storage, settings } = snapshot;
  switch (storage?.status) {
    case "volume_missing": {
      const disk = storage.volume_name ? `${storage.volume_name} 디스크` : "백업 디스크";
      // A backup already asked for waits for the disk as well.
      const resumes = settings.automatic_backup || isWaitingForDevice(snapshot);
      return {
        status: "volume_missing",
        line: resumes
          ? `${disk}를 연결하면 이어서 백업합니다`
          : `${disk}를 연결하면 백업할 수 있습니다`,
        title: `${disk}를 기다리는 중`,
        detail: resumes
          ? "디스크를 연결하면 이어서 백업합니다. 원본은 그대로 있습니다."
          : "디스크를 연결한 뒤 지금 백업을 눌러 주세요. 원본은 그대로 있습니다.",
        backupLabel: "디스크 연결 후 백업",
      };
    }
    case "folder_missing":
      return {
        status: "folder_missing",
        line: "백업 폴더를 찾을 수 없습니다",
        ...errorCopy("destination_folder_missing"),
        backupLabel: "폴더 지정 후 백업",
      };
    case "permission_denied":
      return {
        status: "permission_denied",
        line: "이 폴더에 접근할 권한이 없습니다",
        ...errorCopy("destination_permission_denied"),
        backupLabel: "권한 허용 후 백업",
      };
    default:
      return null;
  }
}

/** Every file is done and only the result has to be recorded. */
export function isFinishing(snapshot: AppSnapshot) {
  return snapshot.phase === "verifying" && snapshot.current_stage === null;
}

const turnsTitle = "녹음기를 차례로 백업하는 중";

/** Whether several recorders take turns, each being copied and then converted. */
export function takesTurns(snapshot: AppSnapshot) {
  return snapshot.sources.filter((source) => source.mounted).length > 1;
}

export function activeTitle(snapshot: AppSnapshot) {
  if (isWaitingForDevice(snapshot)) return "녹음기 연결을 기다리는 중";
  if (snapshot.phase === "scanning") return "백업할 파일을 찾는 중";
  if (snapshot.phase === "checking_capacity") return "저장 공간을 확인하는 중";
  if (isFinishing(snapshot)) return "백업을 마무리하는 중";
  // Stages that take turns share a title, so it stays still instead of going back and forth.
  switch (snapshot.current_stage) {
    case "copy":
    case "source_verification":
      return takesTurns(snapshot) ? turnsTitle : "녹음을 복사하고 확인하는 중";
    case "conversion":
    case "artifact_verification":
      return takesTurns(snapshot) ? turnsTitle : "M4A로 변환하고 확인하는 중";
    case "source_revalidation":
      return "원본을 다시 확인하는 중";
    case "trash":
      return "원본을 휴지통으로 옮기는 중";
    case null:
      return snapshot.phase === "detecting" ? "녹음기를 확인하는 중" : "백업을 준비하는 중";
  }
}

const activityMessages: Record<string, string> = {
  device_detected: "녹음기를 감지했습니다",
  device_removed: "녹음기 연결이 해제됐습니다",
  devices_paired: "녹음기 연결 설정을 저장했습니다",
  destination_changed: "백업 폴더를 변경했습니다",
  destination_followed: "옮긴 백업 폴더를 따라갔습니다",
  copy_started: "녹음 백업을 시작했습니다",
  backup_complete: "복사와 검증을 마쳤습니다",
  verification_complete: "복사와 검증을 마쳤습니다",
  nothing_new: "새 녹음이 없습니다",
  partial_failure: "일부 녹음을 백업하지 못했습니다",
  deletion_complete: "검증된 원본을 휴지통으로 이동했습니다",
  deletion_refused: "휴지통 이동을 중단했습니다",
  partial_deletion: "일부 원본만 휴지통으로 이동했습니다",
  trash_complete: "검증된 원본을 휴지통으로 이동했습니다",
  trash_refused: "원본을 이동하지 않고 중단했습니다",
  partial_trash: "일부 원본만 휴지통으로 이동했습니다",
  automatic_trash_complete: "검증된 원본을 자동으로 휴지통으로 이동했습니다",
  automatic_trash_partial: "자동 휴지통 이동이 일부만 완료됐습니다",
  backup_cancelled: "백업을 취소했습니다",
  legacy_session_moved_to_trash: "빈 이전 세션 폴더를 휴지통으로 이동했습니다",
  capacity_check_failed: "백업 공간이 부족합니다",
};

export function activityLabel(code: string, sourceLabel: string | null) {
  const message = activityMessages[code] ?? "상태가 변경됐습니다";
  return sourceLabel ? `${sourceLabel} · ${message}` : message;
}

export function retirementOutcomeLabel(
  outcome: AppSnapshot["sources"][number]["retirement_outcome"],
) {
  const labels = {
    inactive: null,
    preparing: "이동 준비 중",
    awaiting_confirmation: "확인 대기 중",
    revalidating: "다시 검증 중",
    moving_to_trash: "휴지통 이동 중",
    moved_to_trash: "휴지통 이동 완료",
    refused: "이동 중단됨",
    partially_moved_to_trash: "일부만 이동됨",
  } as const;
  return labels[outcome];
}

export function errorCopy(messageCode: string) {
  const messages: Record<string, { title: string; detail: string }> = {
    insufficient_capacity: {
      title: "저장 공간이 부족합니다",
      detail:
        "백업 폴더의 여유 공간을 늘리거나, 설정에서 남길 여유 공간을 줄인 뒤 다시 시도해 주세요.",
    },
    device_removed: {
      title: "녹음기 연결이 끊겼습니다",
      detail: "녹음기를 다시 연결해 주세요.",
    },
    source_changed: {
      title: "녹음이 변경됐습니다",
      detail: "녹음이 안정된 뒤 다시 백업합니다. 원본은 그대로 남아 있습니다.",
    },
    hash_mismatch: {
      title: "백업 검증이 일치하지 않습니다",
      detail: "검증되지 않은 원본은 그대로 있습니다. 다시 시도해 주세요.",
    },
    copy_failed: {
      title: "파일을 백업 폴더로 복사하지 못했습니다",
      detail: "원본은 그대로 있습니다. 저장 장치 연결과 백업 폴더 권한을 확인해 주세요.",
    },
    sync_failed: {
      title: "복사한 파일을 안전하게 기록하지 못했습니다",
      detail: "원본은 그대로 있습니다. 백업 디스크를 확인한 뒤 다시 시도해 주세요.",
    },
    ledger_operation_failed: {
      title: "백업 기록을 저장하지 못했습니다",
      detail: "원본은 그대로 있습니다. 로그를 확인한 뒤 다시 시도해 주세요.",
    },
    ledger_corrupt: {
      title: "백업 기록을 읽을 수 없습니다",
      detail: "안전을 위해 원본 처리를 중단했습니다. 로그를 확인해 주세요.",
    },
    audit_log_unavailable: {
      title: "오류 로그를 기록하지 못했습니다",
      detail: "원본은 그대로 있습니다. 백업 폴더와 사용자 로그 폴더 권한을 확인해 주세요.",
    },
    audit_event_invalid: {
      title: "안전한 오류 기록을 만들지 못했습니다",
      detail: "민감한 정보는 표시하지 않았습니다. 앱을 다시 실행해 주세요.",
    },
    audio_conversion_failed: {
      title: "M4A로 변환하지 못했습니다",
      detail: "백업된 WAV와 녹음기의 원본은 그대로 있습니다. 로그를 확인해 주세요.",
    },
    artifact_validation_failed: {
      title: "변환된 M4A를 검증하지 못했습니다",
      detail: "검증되지 않은 결과는 원본 삭제 근거로 사용하지 않습니다. 다시 시도해 주세요.",
    },
    session_contains_unverified_file: {
      title: "세션에 검증되지 않은 파일이 있습니다",
      detail: "원본은 이동하지 않았습니다. 새 파일까지 백업한 뒤 다시 검증합니다.",
    },
    deletion_preflight_refused: {
      title: "원본을 다시 검증하지 못했습니다",
      detail: "세션이 백업 당시와 달라 원본을 이동하지 않았습니다. 백업을 다시 실행해 주세요.",
    },
    proposal_expired: {
      title: "휴지통 이동 확인 시간이 지났습니다",
      detail: "원본은 그대로 있습니다. 이동 대상을 다시 준비해 주세요.",
    },
    proposal_invalidated: {
      title: "휴지통 이동 대상이 변경됐습니다",
      detail: "원본은 그대로 있습니다. 백업과 원본 검증을 다시 실행해 주세요.",
    },
    invalid_rule: {
      title: "규칙을 사용할 수 없습니다",
      detail: "같은 이름의 규칙이 있는지, 입력한 패턴이 올바른지 확인해 주세요.",
    },
    rule_conflict: {
      title: "녹음기에 맞는 규칙이 여러 개입니다",
      detail: "설정에서 이 녹음기에 맞는 규칙을 하나만 남겨 주세요. 그때까지 백업하지 않습니다.",
    },
    destination_invalid: {
      title: "이 폴더에는 백업할 수 없습니다",
      detail: "디스크 최상위나 연결된 녹음기 안이 아닌 폴더를 선택해 주세요.",
    },
    destination_unavailable: {
      title: "백업 폴더나 그 안의 백업 파일을 찾을 수 없습니다",
      detail:
        "원본은 그대로 있습니다. 백업 디스크가 연결되어 있고 백업 파일이 제자리에 있는지 확인해 주세요.",
    },
    destination_volume_missing: {
      title: "백업 디스크가 연결되어 있지 않습니다",
      detail: "디스크를 연결한 뒤 다시 시도해 주세요. 원본은 그대로 있습니다.",
    },
    destination_folder_missing: {
      title: "백업 폴더를 찾을 수 없습니다",
      detail: "폴더를 옮겼거나 지운 것 같습니다. 백업할 폴더를 다시 지정해 주세요.",
    },
    destination_permission_denied: {
      title: "백업 폴더에 접근할 권한이 없습니다",
      detail: "시스템 설정의 '파일 및 폴더'에서 Backup Mic을 허용해 주세요.",
    },
    operation_busy: {
      title: "다른 작업이 진행 중입니다",
      detail: "진행 중인 작업이 끝난 뒤 다시 시도해 주세요.",
    },
    open_logs_failed: {
      title: "로그를 열지 못했습니다",
      detail: "로그 폴더 권한을 확인한 뒤 다시 시도해 주세요.",
    },
    setting_save_failed: {
      title: "설정을 저장하지 못했습니다",
      detail: "변경 전 값으로 되돌렸습니다. 로그를 확인한 뒤 다시 시도해 주세요.",
    },
    settings_persist_failed: {
      title: "설정을 저장하지 못했습니다",
      detail: "변경 전 값으로 되돌렸습니다. 로그를 확인한 뒤 다시 시도해 주세요.",
    },
    partial_deletion: {
      title: "일부 원본만 휴지통으로 이동했습니다",
      detail: "녹음기를 분리하지 말고 로그에서 이동 결과를 확인해 주세요.",
    },
    partial_trash: {
      title: "일부 원본만 휴지통으로 이동했습니다",
      detail: "녹음기를 분리하지 말고 로그에서 이동 결과를 확인해 주세요.",
    },
    trash_move_failed: {
      title: "휴지통으로 이동하지 못했습니다",
      detail: "이동되지 않은 원본은 그대로 있습니다. 연결 상태를 확인해 주세요.",
    },
    ledger_reindex_required: {
      title: "백업 기록을 다시 확인해야 합니다",
      detail: "안전을 위해 휴지통 이동이 잠겼습니다. 백업을 다시 실행해 주세요.",
    },
    snapshot_unavailable: {
      title: "현재 상태를 불러오지 못했습니다",
      detail: "메뉴 막대를 다시 열거나 앱을 재시작해 주세요.",
    },
    model_download_failed: {
      title: "모델을 다운로드하지 못했습니다",
      detail: "네트워크 연결을 확인한 뒤 다시 시도해 주세요. 받은 부분부터 이어서 받습니다.",
    },
    model_checksum_mismatch: {
      title: "다운로드한 모델이 검증을 통과하지 못했습니다",
      detail: "손상된 파일은 지웠습니다. 다시 다운로드해 주세요.",
    },
    model_storage_failed: {
      title: "모델을 저장하지 못했습니다",
      detail: "모델 폴더의 여유 공간과 권한을 확인해 주세요.",
    },
    model_download_busy: {
      title: "다른 모델을 다운로드하고 있습니다",
      detail: "진행 중인 다운로드가 끝나거나 중단된 뒤 다시 시도해 주세요.",
    },
    whisper_model_invalid: {
      title: "Whisper 모델 파일이 아닙니다",
      detail: "whisper.cpp용 ggml 모델(.bin) 파일을 선택해 주세요.",
    },
    whisper_model_unavailable: {
      title: "전사 모델을 불러오지 못했습니다",
      detail:
        "모델 파일이 손상됐거나 옮겨졌습니다. 모델 폴더에서 파일을 지우고 다시 다운로드하거나 다른 모델을 선택해 주세요.",
    },
    server_key_rejected: {
      title: "서버가 API 키를 거부했습니다",
      detail:
        "Google 계정으로 다시 로그인하거나, 승인받은 계정의 키를 빠짐없이 복사했는지 확인해 주세요.",
    },
    server_sign_in_pending: {
      title: "사용 승인을 기다리는 계정입니다",
      detail: "transcribe.chann.dev에서 승인을 받은 뒤 다시 로그인해 주세요.",
    },
    server_sign_in_blocked: {
      title: "이 계정으로는 서버를 쓸 수 없습니다",
      detail: "다른 Google 계정으로 로그인하거나 이 Mac에서 전사하는 모델을 골라 주세요.",
    },
    server_sign_in_timed_out: {
      title: "로그인 시간이 지났습니다",
      detail: "다시 로그인하고 브라우저에서 끝까지 마쳐 주세요.",
    },
    server_sign_in_failed: {
      title: "로그인하지 못했습니다",
      detail: "네트워크 연결을 확인한 뒤 다시 로그인해 주세요.",
    },
    bundled_model_unavailable: {
      title: "내장 모델을 찾을 수 없습니다",
      detail: "앱을 다시 설치하거나 다른 전사 모델을 골라 주세요.",
    },
    server_key_not_revoked: {
      title: "서버에 있는 키는 지우지 못했습니다",
      detail:
        "이 Mac에서는 키를 지웠습니다. transcribe.chann.dev의 키 목록에서 Backup Mic 키를 삭제해 주세요.",
    },
    server_key_storage_failed: {
      title: "키체인을 사용하지 못했습니다",
      detail: "macOS의 키체인 접근 앱에서 로그인 키체인이 잠겨 있는지 확인한 뒤 다시 시도해 주세요.",
    },
    transcription_folder_invalid: {
      title: "이 폴더는 사용할 수 없습니다",
      detail: "연결된 녹음기나 디스크 최상위가 아닌 폴더를 선택해 주세요.",
    },
    transcription_decode_failed: {
      title: "녹음을 전사용으로 읽지 못했습니다",
      detail: "백업된 파일을 확인해 주세요. 다른 녹음은 계속 전사합니다.",
    },
    transcription_failed: {
      title: "녹음을 전사하지 못했습니다",
      detail: "로그를 확인한 뒤 '지금 전사'로 다시 시도해 주세요.",
    },
    translation_unavailable: {
      title: "Ollama에 연결하지 못했습니다",
      detail: "Ollama가 실행 중인지, 번역 설정의 주소가 맞는지 확인해 주세요. 전사는 저장했습니다.",
    },
    translation_failed: {
      title: "전사한 내용을 번역하지 못했습니다",
      detail: "Ollama에 그 이름의 모델이 있는지 확인해 주세요. 전사는 저장했습니다.",
    },
    transcription_output_failed: {
      title: "전사 결과를 저장하지 못했습니다",
      detail: "전사 결과 폴더의 권한과 여유 공간을 확인해 주세요.",
    },
    open_folder_failed: {
      title: "폴더를 열지 못했습니다",
      detail: "폴더 권한을 확인한 뒤 다시 시도해 주세요.",
    },
    folder_dialog_failed: {
      title: "폴더 선택 창을 열지 못했습니다",
      detail: "잠시 후 다시 시도해 주세요.",
    },
    model_dialog_failed: {
      title: "파일 선택 창을 열지 못했습니다",
      detail: "잠시 후 다시 시도해 주세요.",
    },
  };
  return (
    messages[messageCode] ?? {
      title: "작업을 완료하지 못했습니다",
      detail: "잠시 후 다시 시도해 주세요.",
    }
  );
}

export interface ActionError {
  messageCode: string;
  title: string;
  detail: string;
}

/** The copy for a command Rust refused; `title` names the action the user tried. */
export function describeError(
  error: unknown,
  { fallback = "operation_failed", title }: { fallback?: string; title?: string } = {},
): ActionError {
  const messageCode =
    typeof error === "object" && error !== null && "message_code" in error
      ? String(error.message_code)
      : fallback;
  const copy = errorCopy(messageCode);
  return { messageCode, title: title ?? copy.title, detail: copy.detail };
}
