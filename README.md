# Backup Mic

녹음기를 연결하면 녹음 파일을 로컬 폴더에 자동 백업하는 macOS 메뉴 막대 앱입니다.
**macOS 13 이상 · Apple Silicon**을 지원합니다.

## 주요 기능

- DJI Mic Mini 2S 기본 규칙과 사용자 정의 녹음기 규칙
- SHA-256 검증, 중복 백업 방지, 중단된 작업 재시도
- WAV 백업 후 AAC-LC 128 kbps M4A 변환
- 검증된 원본을 macOS 휴지통으로 이동 — 자동 이동은 기본으로 꺼져 있습니다.
- 전사 서버(Cohere Transcribe 2) 또는 이 Mac의 Whisper(whisper.cpp)로 전사 — 기본으로 꺼져 있으며 녹음 시각이 붙은 TXT와 SRT·VTT·JSON으로 저장하고, 사전과 Ollama 번역을 지원합니다.
- 백업, 검증, 변환은 이 Mac에서만 처리하며, 녹음은 서버 모델로 전사를 켰을 때만 전사 서버로 보냅니다.

## 시작하기

개발 환경: Node.js 26, pnpm 10.33.4, Rust 1.97 이상, Xcode Command Line Tools, CMake(whisper.cpp 빌드용).

```bash
pnpm install --frozen-lockfile
pnpm tauri dev
```

앱에서 백업 폴더를 선택하고 녹음기를 연결한 뒤, 메뉴 막대에서 `백업 검증 완료`를 확인합니다.
기본 백업 위치는 `~/Documents/Backup Mic`이며, 다른 녹음기는 설정의 `녹음기 규칙`에서 추가할 수 있습니다.

자동 백업과 M4A 변환은 기본으로 켜져 있습니다. 변환을 끄면 WAV로 보관하며 원본 휴지통 이동은 비활성화됩니다.
오류가 발생하면 앱의 `로그 열기`로 확인할 수 있습니다.

## 전사

설정 창의 `전사` 탭에서 `백업 후 자동 전사`를 켜면, 백업이 끝날 때마다 새로 검증된 녹음을 전사합니다.
기본 모델은 앱 소유자가 운영하는 서버 `transcribe.chann.dev`의 Cohere Transcribe 2입니다. 녹음을 밖으로 보내지 않으려면 `전사 모델`에서 Whisper 모델을 고릅니다. Whisper는 이 Mac에서 whisper.cpp와 Apple Silicon GPU(Metal)로 전사하며 녹음을 외부로 보내지 않습니다.

### 전사 서버 사용하기

1. [transcribe.chann.dev](https://transcribe.chann.dev)에 Google 계정으로 로그인합니다. 처음에는 소유자의 승인이 필요합니다.
2. 승인을 받은 뒤 API 키를 만들어 복사합니다.
3. 설정 창의 `전사` 탭에서 `Cohere Transcribe 2` 아래의 `API 키`에 붙여 넣고 저장합니다. 키는 이 Mac의 로그인 키체인에만 저장하며, 화면과 로그에는 표시하지 않습니다.

서버로 보내는 것은 16 kHz 모노로 줄인 녹음의 소리, 고른 언어, 사전을 켰을 때의 정식 표기입니다. 사전의 별칭은 보내지 않습니다. 전사가 꺼져 있으면 녹음과 사전을 보내지 않습니다.
서버에 연결할 수 없거나 서버가 전사에 실패하면 녹음을 대기열에 두고 10분에서 한 시간 간격으로 다시 시도합니다. 서버의 하루 사용량을 다 쓰면 서버가 알려 준 시각까지 기다립니다. 서버가 키를 거부하면 새 키를 저장하거나 `지금 전사`를 누르거나 앱을 다시 시작할 때까지 멈춥니다.

### 전사 설정

- **언어**: 두 모델에 함께 적용하며 기본값은 자동 감지입니다. 서버가 지원하지 않는 언어를 골라 두었다면 서버에서는 자동으로 감지합니다.
- **Whisper 모델**: Tiny부터 Large v3까지 15개 ggml 모델 중에서 고릅니다. 모델은 고정된 Hugging Face 리비전에서 내려받고 크기와 SHA-256이 맞을 때만 설치합니다. 중단된 다운로드는 이어서 받습니다.
- **모델 경로**: 모델 폴더(기본 `~/Library/Application Support/com.channprj.BackupMic/whisper-models`)를 바꾸거나, 이미 가진 ggml `.bin` 파일을 직접 선택할 수 있습니다.
- **저장 위치**: 기본 `~/Documents/Backup Mic Transcripts`이며 백업 폴더와 같은 하위 폴더 구조로 저장합니다. 이미 있는 전사 파일은 덮어쓰지 않으므로, 다시 전사하려면 해당 파일을 지우고 `지금 전사`를 누릅니다.
- **타임스탬프**: TXT는 WakeNote 내보내기처럼 줄마다 `2025-10-28 14:30:25 [TX01] - 텍스트` 형식으로 녹음 시각과 출처(DJI 송신기 또는 녹음기 규칙 이름)를 붙입니다. 시각은 원본 파일명의 시작 시각(`TX01_MIC001_20251028_143022.wav` 등)에 구간 위치를 더해 계산하고, 파일명에 시각이 없으면 원본 수정 시각에서 녹음 길이를 빼서 구합니다. SRT·VTT는 재생기를 위해 파일 기준 상대 시간을 유지하고, JSON에는 두 시간을 모두 넣습니다.
- **사전**: WakeNote 사전과 같은 `정식 표기 = 별칭, 별칭` 형식입니다. 정식 표기는 전사 모델에 힌트로 주고, 별칭은 저장하기 전에 정식 표기로 바꿉니다. 영문 별칭은 대소문자를 무시하고 단어 경계에서만, 그 밖의 별칭은 정확히 일치할 때만 바꿉니다. 단어를 칩으로 하나씩 편집하거나 `텍스트로 편집`으로 한꺼번에 고칠 수 있습니다.
- **번역**: Ollama 주소(기본 `http://localhost:11434`)와 모델 이름을 넣으면 전사가 끝난 뒤 고른 언어로 번역해 원본 옆에 `이름.언어.확장자`(예: `….en.txt`)로 저장합니다. 모델을 비워 두면 번역하지 않고, 번역이 실패해도 원본 전사는 남습니다. 다른 컴퓨터의 주소를 쓰면 전사 텍스트가 그 컴퓨터로 전송됩니다.
- **Whisper 옵션**: Whisper 모델을 골랐을 때 빔 서치·그리디, 온도와 고급 옵션(스레드, GPU, 임계값, 세그먼트 길이 등)을 설정할 수 있습니다.

전사를 켜기 전에 백업한 녹음은 `이전에 백업한 녹음도 전사`를 켰을 때만 오래된 순서로 전사합니다.
백업이 진행 중이면 끝날 때까지 기다렸다가 이어서 전사합니다.

## 앱 빌드와 설치

```bash
pnpm build install open
```

현재 `VERSION`으로 빌드하며, 앱은 `~/Applications`에 설치됩니다. 로컬 빌드는 ad-hoc 서명을 사용하며 Apple 공증은 포함하지 않습니다.

## 릴리스

버전은 `{head}.{yearweek}.{patch}` 형식입니다. `yearweek`는 ISO 8601 주 기준 연도 두 자리와 주 번호 두 자리(`Asia/Seoul`)이고, `patch`는 매주 0부터 다시 시작합니다. `head`는 `.headver2`에서 사람이 올립니다.

1. `sh scripts/headver2.sh bump`로 버전을 발급합니다. `.headver2`를 갱신하고 새 버전을 출력합니다. 릴리스마다 한 번만 실행합니다.
2. 출력된 버전을 다음 파일에 씁니다.
   - `VERSION`
   - `package.json`
   - `src-tauri/tauri.conf.json`
   - `src-tauri/Cargo.toml`
   - `src-tauri/crates/backup-core/Cargo.toml`
3. `cargo update --manifest-path src-tauri/Cargo.toml --workspace --offline`으로 `src-tauri/Cargo.lock`의 `backup-mic`과 `backup-core` 버전을 맞춥니다.
4. `.headver2`와 위 파일들을 `chore(release): v<버전>`으로 함께 커밋하고 `git tag -a v<버전> -m v<버전>`으로 태그를 답니다.

## 개발 검사

Python 3.9 이상, ripgrep, Gitleaks 8.30 이상과 `cargo-audit`가 필요합니다.
보안 검사에는 전체 Git 이력과 네트워크 접근이 필요합니다.

```bash
brew install ripgrep gitleaks cargo-audit cmake
./scripts/check.sh
```

Rust·프런트엔드 테스트, 타입 검사, 빌드, 비밀정보·의존성 감사를 실행합니다.
보안 검사만 실행하려면 `pnpm security:check`를 사용합니다.

## 작업 관리

작업 진행 상태는 [backup-mic Project](https://github.com/users/channprj/projects/7/views/1)에서 Issue로 관리합니다.
커밋 메시지에는 작업이 속한 Issue를 `Refs #번호`로 남기며, `pnpm install`이 설치하는 `commit-msg` 훅이 이를 확인합니다.
훅만 다시 설치하려면 `pnpm run setup:hooks`, 푸시 전 범위를 확인하려면 `pnpm run tasks:check`를 사용합니다.
자세한 규칙은 [AGENTS.md](AGENTS.md)와 [GitHub Project 운영 가이드](docs/github-project-workflow.md)를 참고합니다.

## 라이선스

[MIT](LICENSE) · Copyright (c) 2026 channprj
