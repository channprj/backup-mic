import { useState } from "react";
import { ChevronDownIcon, RotateCcwIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { cn } from "@/lib/utils";
import {
  NumberRow,
  SettingChoiceRow,
  SettingField,
  SettingRow,
  SettingsSection,
} from "../backup/SettingsControls";
import type { WhisperOptions } from "./contracts";
import { decoderChoices, languageChoices, samplingChoices, threadChoices } from "./options";

/** How whisper reads a recording: the few choices people make, and the rest folded away. */
export function WhisperOptionsSection({
  whisper,
  pending,
  onChange,
  onReset,
}: {
  whisper: WhisperOptions;
  pending: boolean;
  onChange: (change: Partial<WhisperOptions>) => void;
  onReset: () => void;
}) {
  const [expanded, setExpanded] = useState(false);
  return (
    <SettingsSection
      id="whisper-options-title"
      title="Whisper 옵션"
      description="언어와 디코딩 방식을 조정합니다. 바꾼 값은 다음 녹음부터 적용됩니다."
    >
      <SettingChoiceRow
        id="whisper-language"
        label="언어"
        description="자동 감지는 녹음 앞부분으로 언어를 판단합니다."
        value={whisper.language}
        choices={languageChoices}
        pending={pending}
        onChange={(language) => onChange({ language })}
      />
      <SettingChoiceRow
        id="whisper-sampling"
        label="디코딩 방식"
        description="빔 서치가 대체로 정확하고, 그리디가 더 가볍습니다."
        value={whisper.sampling}
        choices={samplingChoices}
        pending={pending}
        onChange={(sampling) => onChange({ sampling })}
      />
      {whisper.sampling === "beam_search" ? (
        <SettingChoiceRow
          id="whisper-beam-size"
          label="빔 크기"
          description="동시에 살펴볼 후보 수입니다."
          value={whisper.beam_size}
          choices={decoderChoices}
          pending={pending}
          onChange={(beam_size) => onChange({ beam_size })}
        />
      ) : (
        <SettingChoiceRow
          id="whisper-best-of"
          label="후보 수 (best of)"
          description="온도를 높여 다시 시도할 때 비교할 후보 수입니다."
          value={whisper.best_of}
          choices={decoderChoices}
          pending={pending}
          onChange={(best_of) => onChange({ best_of })}
        />
      )}
      <Collapsible open={expanded} onOpenChange={setExpanded}>
        <CollapsibleTrigger asChild>
          <Button
            variant="ghost"
            className="h-10 w-full justify-between rounded-none px-4 has-[>svg]:px-4 active:scale-100"
          >
            고급 옵션
            <ChevronDownIcon
              className={cn(
                "text-muted-foreground transition-transform duration-200",
                expanded && "rotate-180",
              )}
            />
          </Button>
        </CollapsibleTrigger>
        <CollapsibleContent className="overflow-hidden data-[state=closed]:animate-collapsible-up data-[state=open]:animate-collapsible-down">
          <div className="divide-y border-t">
            <SettingChoiceRow
              id="whisper-threads"
              label="CPU 스레드"
              description="자동은 최대 4개를 씁니다."
              value={whisper.threads}
              choices={threadChoices}
              pending={pending}
              onChange={(threads) => onChange({ threads })}
            />
            <SettingRow
              id="whisper-gpu"
              label="GPU(Metal) 사용"
              description="Apple Silicon GPU로 전사합니다. 끄면 CPU가 훨씬 오래 일합니다."
              checked={whisper.use_gpu}
              pending={pending}
              onChange={(use_gpu) => onChange({ use_gpu })}
            />
            <SettingRow
              id="whisper-flash-attention"
              label="Flash Attention"
              description="GPU 메모리를 덜 쓰고 더 빠르게 계산합니다."
              checked={whisper.flash_attention}
              pending={pending}
              onChange={(flash_attention) => onChange({ flash_attention })}
            />
            <SettingRow
              id="whisper-context"
              label="이전 문맥 이어 쓰기"
              description="앞 구간의 문장을 참고해 표기가 일관되지만, 오류가 반복될 수 있습니다."
              checked={whisper.condition_on_previous_text}
              pending={pending}
              onChange={(condition_on_previous_text) => onChange({ condition_on_previous_text })}
            />
            <NumberRow
              id="whisper-temperature"
              label="온도"
              description="0이면 가장 확실한 결과만 고릅니다 (0–1)."
              value={whisper.temperature}
              min={0}
              max={1}
              step={0.1}
              pending={pending}
              onChange={(temperature) => onChange({ temperature })}
            />
            <NumberRow
              id="whisper-temperature-increment"
              label="온도 증가폭"
              description="결과가 불확실할 때 온도를 이만큼 올려 다시 시도합니다. 0이면 다시 시도하지 않습니다."
              value={whisper.temperature_increment}
              min={0}
              max={1}
              step={0.1}
              pending={pending}
              onChange={(temperature_increment) => onChange({ temperature_increment })}
            />
            <NumberRow
              id="whisper-no-speech"
              label="무음 판정 임계값"
              description="이 값보다 무음일 확률이 높은 구간은 건너뜁니다 (0–1)."
              value={whisper.no_speech_threshold}
              min={0}
              max={1}
              step={0.05}
              pending={pending}
              onChange={(no_speech_threshold) => onChange({ no_speech_threshold })}
            />
            <NumberRow
              id="whisper-entropy"
              label="엔트로피 임계값"
              description="결과가 이보다 반복적이면 온도를 올려 다시 시도합니다 (0–10)."
              value={whisper.entropy_threshold}
              min={0}
              max={10}
              step={0.1}
              pending={pending}
              onChange={(entropy_threshold) => onChange({ entropy_threshold })}
            />
            <NumberRow
              id="whisper-logprob"
              label="로그 확률 임계값"
              description="평균 로그 확률이 이보다 낮으면 다시 시도합니다 (−10–0)."
              value={whisper.logprob_threshold}
              min={-10}
              max={0}
              step={0.1}
              pending={pending}
              onChange={(logprob_threshold) => onChange({ logprob_threshold })}
            />
            <NumberRow
              id="whisper-max-length"
              label="최대 세그먼트 길이"
              description="한 자막 구간의 최대 글자 수입니다. 0이면 모델에 맡깁니다."
              value={whisper.max_segment_length}
              min={0}
              max={1000}
              step={1}
              pending={pending}
              onChange={(max_segment_length) => onChange({ max_segment_length })}
            />
            <SettingRow
              id="whisper-split-on-word"
              label="단어 단위로 나누기"
              description="최대 길이로 자를 때 단어 중간을 끊지 않습니다."
              checked={whisper.split_on_word}
              pending={pending}
              onChange={(split_on_word) => onChange({ split_on_word })}
            />
            <SettingRow
              id="whisper-suppress-blank"
              label="빈 출력 억제"
              description="구간 시작에 빈 문장이 나오지 않게 합니다."
              checked={whisper.suppress_blank}
              pending={pending}
              onChange={(suppress_blank) => onChange({ suppress_blank })}
            />
            <SettingRow
              id="whisper-suppress-non-speech"
              label="비음성 토큰 억제"
              description="음악 기호나 효과음 표기를 줄입니다."
              checked={whisper.suppress_non_speech}
              pending={pending}
              onChange={(suppress_non_speech) => onChange({ suppress_non_speech })}
            />
            <SettingField
              label="기본값으로 되돌리기"
              description="언어와 디코딩 방식을 포함한 모든 Whisper 옵션을 처음 값으로 바꿉니다."
            >
              <Button
                variant="outline"
                aria-label="Whisper 옵션 기본값으로"
                disabled={pending}
                onClick={onReset}
              >
                <RotateCcwIcon />
                되돌리기
              </Button>
            </SettingField>
          </div>
        </CollapsibleContent>
      </Collapsible>
    </SettingsSection>
  );
}
