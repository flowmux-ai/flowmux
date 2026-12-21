# Flowmux 정량 지표: 측정 방법과 원자료

측정일: 2026년 11월 13일. 지원서의 정량 표에 쓴 수치가 어디서 나왔는지 정리했습니다. 실사용자를 대상으로 한 실험이나 장기 작업 로그는 없습니다. 모든 수치는 시뮬레이션 실측이거나, 가정을 밝힌 모델 값입니다.

## 측정 환경

| 항목 | 값 |
|---|---|
| 대상 | 11월 13일 19:10에 설치된 로컬 빌드(`~/.local/bin/flowmux`, 버전 표기 0.14.1, sha256 `885717aa…47e8`), CLI `flowmuxctl` (sha256 `e33483b7…a1a8`). 저장소의 `target/fast/flowmux`(같은 시각 빌드)와 sha256이 같아 로컬 빌드임을 확인. 어느 커밋 상태에서 빌드했는지는 기록이 없음 |
| 측정 당시 저장소 HEAD | `0e4fc4e6` (v0.14.1 태그에서 28커밋 뒤) |
| 호스트 | Intel Core Ultra 9 185H, 메모리 62GiB, Linux 7.0.0-42 |
| 실행 방식 | 별도 Xvfb·D-Bus·XDG 디렉터리를 쓰는 격리 인스턴스(`scripts/test-ssh-workspace-gui.py`의 Harness). 사용 중인 Flowmux 창은 건드리지 않음 |
| 렌더러 | `GSK_RENDERER=cairo`, 화면 1600×1000 |

재현 명령:

```sh
python3 -B docs/ax-usecase-assets/benchmarks/simulate-terminal-vs-flowmux.py \
  --gui ~/.local/bin/flowmux --cli ~/.local/bin/flowmuxctl \
  --docs ~/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/share/doc/rust/html \
  --output docs/ax-usecase-assets/benchmarks/results.json \
  --protected-pid <사용 중인 Flowmux PID>
```

## 적용 전 기준

**일반 터미널 에뮬레이터에서 에이전트 CLI 하나만 쓰는 환경**입니다. 터미널 멀티플렉서와 브라우저 도구는 없다고 봤습니다. tmux 같은 도구를 함께 쓰면 일부 항목(다른 터미널 읽기)은 적용 전에도 가능합니다. Flowmux도 tmux 호환 별칭을 제공합니다.

표의 값은 두 종류입니다.

- **실측**: 스크립트가 CLI를 호출해 잰 값. 호출 수, 응답 바이트, 경과 시간.
- **모델**: 사람이 해야 하는 조작 횟수를 가정으로 센 값. 시간을 재지 않았습니다.

## 시나리오별 결과

### 1. 다른 터미널의 로그 확인 → 수정 → 재실행

서버 역할의 터미널에서 스크립트를 실행하면 로그 30줄과 오류 한 줄이 나옵니다. 오류를 네 번 고치면 다섯 번째 실행에서 통과합니다. 에이전트 역할의 스크립트는 `send-keys`·`send-key`로 실행하고 `read-screen`으로 결과를 읽어 다음 수정을 정합니다.

| 항목 | 값 |
|---|---|
| 반복 | 시나리오 10회, 매회 5번 실행 |
| 결과 | 10회 모두 사람 개입 없이 PASS |
| CLI 호출 | 시나리오당 20회(중앙값) |
| 소요 시간 | 중앙값 153ms (151~166ms) |
| 읽은 화면 텍스트 | 시나리오당 약 9.8KB |
| CLI 한 번의 응답 시간 | `read-screen` 2.2ms, `send-keys` 2.2ms, `tree` 2.2ms (각 100회 중앙값) |

에이전트 역할의 스크립트가 한 일은 실행과 로그 확인 5번, 오류 수정 4번입니다. 적용 전 25회는 모델입니다. 한 번 실행할 때 ① 서버 터미널로 전환 ② 로그 선택·복사 ③ 에이전트 터미널로 전환 ④ 붙여넣기 ⑤ 서버 터미널에서 재실행, 다섯 번의 수동 조작이 든다고 보고 5회를 곱했습니다.

에이전트가 자기 터미널에서 직접 실행한 명령은 원래 결과를 볼 수 있습니다. 이 항목은 **다른 터미널에서 이미 돌고 있는 프로세스**(개발 서버, 디바이스 로그 등)에 해당합니다.

참고로 조작 시간 모델(KLM: 키 입력 K 0.28초, 포인팅 P 1.1초, 클릭 B 0.2초, 손 이동 H 0.4초, 판단 M 1.35초)로 계산한 값은 다음과 같습니다. 실제 사람을 측정한 값이 아니며, 로그를 읽고 판단하는 시간은 넣지 않았습니다.

| 조작 | 계산 | 초 |
|---|---|---:|
| ① 서버 터미널로 전환 | M + P + B | 2.65 |
| ② 로그 선택·복사 | H + P + 0.1 + P + 0.1 + 2K | 3.36 |
| ③ 에이전트 터미널로 전환 | H + P + B | 1.70 |
| ④ 붙여넣기와 Enter | H + 2K + K | 1.24 |
| ⑤ 서버 터미널에서 재실행 | H + P + B + H + 2K | 2.66 |
| 1번 반복 합계 | | 11.61 |
| 5번 반복 | 11.61 × 5 | 58.05 |

### 2. 작업을 마친 에이전트 찾기

백그라운드 workspace 4개에 터미널 8개를 만들고, 그중 하나에서 완료 신호(`notify-complete`, 에이전트의 Stop hook이 호출하는 명령)를 보냅니다.

| 항목 | 값 |
|---|---|
| 완료 신호 → 알림 목록 등록 | 중앙값 5.9ms (5.1~9.8ms), 30회. CLI 두 번의 실행 시간 포함 |
| 알림으로 위치 확인 | CLI 1회, 357바이트. pane과 workspace ID 포함 |
| 화면을 하나씩 읽어 확인 | CLI 8회, 18.1ms |

적용 전 4.5개는 모델입니다. 어느 터미널인지 알려주는 알림이 없어 순서대로 확인한다고 보면 기댓값은 (8+1)/2 = 4.5개, 최악은 8개입니다. 개선율 78%는 기댓값 기준입니다.

화면 텍스트의 바이트 비교는 표에서 뺐습니다. 시뮬레이션의 셸 화면은 실제 에이전트 화면보다 내용이 훨씬 적어 비교가 의미 없기 때문입니다.

### 3. 문서에서 필요한 내용 찾기

오프라인 Rust 문서 5쪽을 로컬 HTTP 서버로 열고, 쪽마다 API 항목 하나를 찾았습니다. 적용 전은 원본 HTML을 통째로 내려받는 방식(`curl`과 같음)이고, 적용 후는 내부 브라우저의 `grep`으로 정의 위치를 찾고 그 위치에서 `read`(1,500자)하는 두 번의 호출입니다. 읽어 온 텍스트에 해당 항목의 설명 문장이 들어 있는지 스크립트가 확인합니다.

| 문서 | 검색어 | 원본 HTML | 본문 텍스트 | Flowmux 조회 | 감소율 |
|---|---|---:|---:|---:|---:|
| `std::vec::Vec` | `fn with_capacity(` | 951,960 | 222,874 | 1,880 | 99.8% |
| `std::collections::HashMap` | `fn contains_key` | 196,067 | 40,528 | 1,970 | 99.0% |
| `std::fs::File` | `fn sync_all(` | 189,085 | 39,824 | 1,838 | 99.0% |
| `std::process::Command` | `fn current_dir` | 111,765 | 25,507 | 1,970 | 98.2% |
| Rust Book 4.1 | `Ownership Rules` | 56,185 | 25,544 | 1,913 | 96.6% |
| **합계** | | **1,505,062** | **354,277** | **9,571** | **99.4%** |

단위는 바이트입니다. 본문 텍스트 전체와 비교하면 97.3% 감소입니다. 5쪽 모두 검색 결과가 정의 한 곳으로 좁혀졌습니다.

한계가 있습니다. 문서 종류와 검색어에 따라 결과가 달라지고, 검색어가 넓으면 조회량이 늘어납니다. 페이지를 요약해서 돌려주는 웹 조회 도구와는 비교하지 않았습니다. 토큰 수는 재지 않았고, 바이트가 줄면 토큰도 줄어든다는 정도만 말할 수 있습니다.

### 4. 브라우저 조작 방식

같은 Flowmux 브라우저에서 두 가지 방식을 비교했습니다. 페이지 구성은 저장소의 `scripts/benchmark-browser-control.py`와 같습니다. 각 20회, 준비 실행 3회 제외.

| 작업 | 방식 | CLI 호출 | 응답 크기 | 시간(중앙값) |
|---|---|---:|---:|---:|
| 요소 500개 중 버튼 1개 찾기 | 전체 스냅샷 | 1 | 204,005 B | 18.1ms |
| | `find` | 1 | 598 B | 10.7ms |
| 입력 5개 채우기 | `fill` 5회 | 5 | 65 B | 29.2ms |
| | `form` 1회 | 1 | 817 B | 16.8ms |
| 250ms 뒤 화면 변화 기다리기 | 스냅샷 반복 조회 | 10 | 3,181 B | 271ms |
| | `wait --text` | 1 | 39 B | 263ms |

`form`은 필드별 검증 결과를 돌려주므로 응답 크기는 오히려 큽니다. 표에는 호출 수만 썼습니다. 에이전트에게는 CLI 한 번이 모델 호출 한 번의 왕복이므로, 밀리초보다 호출 수가 더 큰 차이를 만듭니다.

### 5. 재시작 후 작업 환경 복원

workspace 5개, pane 11개(터미널 10, 브라우저 1)를 만든 상태에서 창을 닫고 다시 실행했습니다.

| 항목 | 값 |
|---|---|
| 반복 | 5회 |
| 결과 | 5회 모두 workspace ID·작업 폴더·pane 수가 닫기 전과 일치. 분할 방향, 탭 전체, 브라우저 상태는 비교하지 않음 |
| 작업 폴더 확인 | 마지막 회차에 터미널 10개 모두에서 현재 경로를 출력해 각 workspace의 폴더와 일치함을 확인 |
| 실행 → 위 세 항목이 일치하는 응답 | 중앙값 33.9ms (33.7~44.2ms). 창이 그려지는 시간은 포함하지 않음 |

적용 전 22회는 모델입니다. pane마다 탭 열기와 작업 경로 이동, 두 번의 명령이 든다고 봤습니다. 에이전트를 다시 실행하고 이전 대화를 찾는 수고는 넣지 않았습니다.

## 시간 수치의 변동

문서 조회와 브라우저 조작의 호출 수·바이트는 실행할 때마다 같습니다. 시나리오 1의 호출 수는 화면을 읽는 타이밍에 따라 18~20회로 달라집니다. 시간은 실행마다 차이가 큽니다. `results.json`에는 마지막 실행만 남아 있고, 여기서 터미널 CLI 세 가지의 응답은 1.6~4.5ms(중앙값 약 2.2ms)입니다. 같은 날 앞선 실행에서는 12~15ms가 나왔지만 그 원자료는 남기지 않았으므로 지원서에는 쓰지 않았습니다.

## 안정성 확인

저장소의 `scripts/test-idle-stability-gui.py`를 설치된 바이너리로 실행했습니다(`--cycles 12 --idle-seconds 60`). 요약은 `idle-stability-summary.json`, 표본은 `idle-stability-samples.jsonl`에 있습니다.

| 구간 | 내용 | 결과 |
|---|---|---|
| 반복 | 터미널에 120만 자 출력, 탭 닫기, 브라우저 열고 닫기, AgentOffice 전환, 창 크기 변경을 15회(앞 3회는 준비, 12회 측정) | 초기·후기 표본군의 중앙값 차이로 메모리(RSS) +972KiB, 열린 파일 −1, 스레드 +2, 자식 프로세스 증가 0. 매회 WebKit 프로세스 정리 확인 |
| 표시 idle | 60초 | 응답 유지, 자원 증가 허용 범위(64MiB) 이내 |
| 숨김 idle | 60초 | 응답 유지, 자원 증가 허용 범위 이내 |
| 렌더러 종료 | 브라우저 렌더러를 강제 종료 | 창 유지, 다시 불러오기로 페이지 복구 |

IPC 응답 지연은 표시 idle에서 최대 4.4ms, 숨김 idle에서 최대 0.5ms였고, 전체 182초(97회 표본)에서는 최대 5.04ms였습니다. 메모리 수치는 회귀 신호이며 누수가 없다는 증명은 아닙니다.

저장소 집계(11월 13일, `0e4fc4e6`): Rust 테스트 선언 1,966개, GUI 테스트 스크립트 38개, CI Linux 회귀 25단계·확장 27단계, 커밋 1,700개. 11월 17일(HEAD `4c21e00d`)에 다시 세면 `#[test]` 1,623개와 `#[tokio::test]` 359개로 1,982개, 그 밖에 `#[gtk::test]` 348개, GUI 테스트 스크립트 39개, Linux 회귀 26단계·확장 28단계, 커밋 1,729개입니다. 이 확장 테스트(`idle-stability`)는 CI의 확장 스위트에서만 돕니다.

## 개발 이력에서 가져온 수치

Flowmux와 일반 터미널의 비교가 아니라, 에이전트로 유지보수하면서 버전 사이에 개선된 값입니다. 당시 개발 빌드에서 잰 수치를 커밋 메시지에서 옮겼습니다.

| 항목 | 이전 | 이후 | 근거 |
|---|---|---|---|
| 이전 세션 목록 다시 불러오기 | 1.4~1.6초 | 2~7ms | `40d9d4c6` (2026-11-02). 매번 약 270MB를 다시 읽던 것을 바뀐 파일만 읽도록 수정 |
| GTK 아이콘 캐시 충돌 | 경합 조건에서 종료(재현) | 비동기 로딩 10만 회 통과 | `eca41136` (2026-11-12). GTK 의존성 패치이며 Flowmux만 다시 빌드해서는 적용되지 않음 |

## 하지 않은 것

- 실제 사용자의 작업 시간 측정, 장기간 작업 로그 분석
- 다른 제품과의 성능 비교
- 실제 LLM 에이전트를 연결한 토큰 사용량 측정(스크립트가 에이전트 역할을 대신함)
- macOS에서의 측정

## 사실 확인 내역 (11월 17일)

지원서 추가 항목(`docs/ax-usecase-e2e-effects.md`)의 문장을 저장소와 이 PC의 기록에 하나씩 대조했습니다.

| 문서의 내용 | 확인한 근거 | 결과 |
|---|---|---|
| 참고 구현과 브라우저 제어 평가 31건(CLI 호출 1,317회) 분석, 목표와 제약은 사람이 정함 | `~/.local/state/flowmux/benchmarks/`의 실행 기록에서 과제 폴더 31개, `browser.jsonl` 합계 1,317줄. 11월 9일 Claude 세션 기록에 사용자의 분석 요청(제어 확장·속도 개선)과 회귀 오류를 내지 말라는 지시가 있음. 분석 결과(과제당 CLI 호출 중앙값 35회, 스냅샷의 62%가 잘림 등)는 당시 에이전트의 작업 메모에 남아 있음. 분석 뒤 22개 커밋으로 반영(`bcae4020`..`eb3d6a0a`) | 요청·기록 수·커밋은 일치. 분석 수행은 작업 메모가 근거 |
| 설계 단계에서 에이전트가 대안을 비교해 제안하고, 선택이 갈리면 사람에게 물음 | 11월 12일 Codex 세션 기록: GTK 충돌에서 우회책과 의존성 패치를 비교해 패치를 택함(`eca41136`), 단축키 충돌에서 두 가지 안을 제시했고 사용자가 선택(`949c6b82`). 11월 9일 Claude 세션에도 대안 제안이 있음 | 사례는 확인, 빈도는 입증되지 않음 |
| Team workspace 작업 기록 62건, 리뷰 역할 28건, 완료 53건, 리드와 작업자 | `~/.local/state/flowmux/team-jobs/`의 `job.json` 62개(2026.10.16~11.12). 작업자 Codex 43·Claude 18·Gemini 1. 역할 이름에 review가 든 것 28개. `status.json`의 completed 53개. 다른 프로젝트 작업도 포함. 작업을 맡긴 쪽(리드)은 세션 로그의 `team.py start` 호출로 확인(Codex 세션 22개, Claude 세션 5개) | 건수 일치, 리드 세션 수는 작성자 집계 |
| 세션 로그에 브라우저 명령·`read-screen`·`send-keys` 기록 | `~/.claude/projects`와 `~/.codex/sessions`의 세션 로그(2026.7.15~11.17)에서 에이전트의 도구 호출을 집계. 세션 수는 세는 규칙에 따라 67개 또는 69개, 호출 횟수는 1,806회 또는 1,756회로 달라져 지원서에는 수를 쓰지 않음 | 기록이 있다는 사실만 사용 |
| 격리 인스턴스에서 GUI 테스트로 검증 | `AGENTS.md`의 Runtime fix verification 규칙, 11월 12일 Codex 세션(Alt+W 확인창, GTK 패치 검증) | 일치 |
| 버전을 올려 push하면 자동 릴리스 | `.github/workflows/version-tag.yml`(Cargo.toml 버전 변경 시 태그 생성 후 Release 실행), `release.yml`, `test.yml`(push·PR마다 Linux·macOS) | 일치 |
| CI 실패를 에이전트가 수정 | 11월 12일 Codex 세션과 커밋 `0e4fc4e6` | 일치 |
| 크래시·성능 저하 원인 분석과 패치 | 커밋 `eca41136`, `40d9d4c6`의 본문과 해당 세션 기록 | 일치 |
| 사용 모델 | Claude 세션 로그의 모델명(Fable·Opus 계열 등), Codex 세션 기록의 `gpt-6-astra`·`gpt-5.6-sol`·`gpt-6.1-sol` | 일치 |
| Gemini·Antigravity·Cline·OpenCode | Team 위임 기록에 Gemini 1건. `docs/agent-state-validation.md`(11월 16일): Gemini·Cline은 실제 CLI와 로컬 응답 fixture, Antigravity는 로그인 문제로 이벤트 재생만. `test.yml`에 OpenCode hook 통합 테스트 | 일치 |
| crate 15개 | `crates/*/Cargo.toml` 15개, `Cargo.toml`의 `members = ["crates/*"]` | 일치 |
| 내장 IPC 서버, 일반 소켓과 제어 소켓, 환경 변수 | `CLAUDE.md`의 GTK and async code, `docs/setup.md`의 Troubleshooting(일반 소켓과 `.ctl` 제어 엔드포인트), `crates/flowmux-ipc/src/server.rs`, `AGENTS.md`의 환경 변수 목록 | 일치 |
| 에이전트 상태 종류 | `crates/flowmux-core/src/lib.rs`의 `AgentStatus`(working·blocked·done·idle·unknown) | 일치 |
| `read-screen`은 현재 화면만 | `AGENTS.md`, `scripts/test-terminal-read-screen-gui.py` | 일치 |
| 브라우저 스냅샷·ref 토큰·`form`·`run`·`--receipt` | `AGENTS.md`의 Action coverage, `flowmux browser --help`, `CLAUDE.md`의 Agent integration invariants | 일치 |
| 상태 판정 근거 | `CLAUDE.md`: hook은 활동 근거, 프로세스 검사는 정체·생존, 화면 텍스트는 보조 | 일치 |
| 리뷰 의견 전달, Take control, 쿠키 동의 | `docs/diff-review.md`, `docs/browser-workflow.md`, `CLAUDE.md` | 일치 |
| Linux 회귀 26단계, macOS 빌드·스모크, 주간 sanitizer, 라이선스 점검 | `scripts/test-ci-runner.py`의 단계 수 검사, `.github/workflows/`의 네 파일 | 일치 |
| 정량 표의 수치 | `results.json`, `idle-stability-summary.json` | 일치 |

이전 초안에서 사실과 달라 고친 곳:

- "Flowmux v0.14.1 인스턴스에서 측정" → 버전 표기만 0.14.1인 로컬 빌드였음
- "Session Flow로 대화를 분기해 설계안을 비교" → 그렇게 썼다는 기록이 없어 삭제(Session Flow의 분기 기록은 9건)
- "에이전트가 상태 판정·IPC 구조의 설계 문서를 작성" → IPC 설계 문서는 없고, Session Flow 설계 문서를 에이전트가 썼는지는 이 PC의 기록으로 확인되지 않아 삭제
- "다른 터미널의 빌드·서버 로그를 읽고" → 로그 종류를 확인할 수 없어 "명령을 보내고 화면을 읽어 확인"으로 바꿈
- "Codex CLI (GPT-6 계열)" → GPT-5.6 계열도 사용
- "Team workspace 작업자(Gemini·Antigravity)" → 위임 기록은 Gemini 1건뿐
- "창마다 열린 Unix 소켓" → GUI 프로세스마다 하나
- "화면 조작과 CLI가 같은 명령 경로" → 모든 기능에 해당하는지 확인하지 못해 삭제
- "hook, 프로세스 검사, 화면 텍스트 순" → 우선순위가 아니라 근거의 역할이 다름
- "CI 회귀 25단계(Linux·macOS)" → Linux 회귀가 26단계이고 macOS는 별도의 빌드·스모크 테스트
- "테스트 스크립트 67개" → 보조 파일까지 센 값이라 GUI 테스트 스크립트 39개로 바꿈
- "세션 기록 저장", "릴리스 승인" → Flowmux가 하는 일은 구성 저장·복원이고, 릴리스는 버전을 올려 push하면 자동

- 독립 검증 뒤 추가로 고친 곳: 명령 호출 횟수(재현되지 않아 삭제), "Rust 테스트 1,982개"(선언 종류를 나눠 표기), "CLI 2~15ms"(원자료가 있는 2.2ms만 남김), 복원의 "같은 구조"(비교한 항목을 명시), 안정성 "12회"(준비 3회 제외임을 명시), Antigravity 검증 범위, 조작 시간 58초의 계산식 추가

독립 검증: 11월 17일 Team workspace에서 Codex(gpt-6.1-sol)를 새 세션으로 띄워 읽기 전용으로 대조했습니다(작업 기록 `job-dn4hychm`). 지적 8건을 모두 반영했습니다. 정량 표의 수치는 `results.json`과 모두 일치한다는 결과였습니다. 반영하면서 바뀐 문장 8곳은 같은 검증자에게 다시 보냈고(`turns/0001`), 7곳은 근거와 일치, 1곳(기획 단계의 분석 수행)은 사용자 요청과 커밋만으로는 직접 입증되지 않는다는 결과였습니다. "67개 세션에서 직접 실행"은 "67개 세션의 도구 호출 기록에서 확인"으로 낮췄습니다.

확인하지 못한 것: Session Flow 설계 문서와 목업을 누가 썼는지, 설계 단계에서 방식을 묻고 고르는 일이 얼마나 자주 있었는지(확인한 사례는 1건), 7월 15일 이전의 세션 기록, 이 PC 밖(macOS)에서 한 작업.

재검증(11월 17일 오후): 글을 줄이고 다듬은 뒤 Codex(gpt-6.1-sol)를 새 세션으로 다시 띄워 전 문장을 대조했습니다(작업 기록 `job-u5z3wqgl`). 틀리거나 근거가 부족하다고 나온 3곳을 고쳤습니다. 세션 수 67개(세는 규칙에 따라 달라져 삭제), "프로세스마다 소켓 하나"(일반 소켓과 제어 소켓 두 개), "확인→수정→재실행 5번"(실행·확인 5번, 수정 4번)입니다. 나머지 문장과 정량 표의 모든 수치는 근거와 일치한다는 결과였습니다. 문체는 저장소 밖의 진단 스크립트로 쉼표·종결어미·대구 표현을 점검했고 위험도는 낮음으로 나왔습니다.

### E2E 적용 단계 재작성 (11월 17일)

E2E 적용 단계를 "단계마다 Flowmux 안에서 AI가 쓰이고 연동되는 구성"으로 다시 썼습니다. 그래서 위 표의 기획·설계 사례(평가 31건 분석, 단축키 충돌)는 이제 본문에 나오지 않습니다. 새 문장의 근거는 다음과 같습니다. 이 여섯 줄은 작성자가 문서와 CLI 도움말에 직접 대조했고 독립 검증은 받지 않았습니다.

| 단계 | 근거 |
|---|---|
| 기획·요구사항 | `AGENTS.md`의 Standard workflow와 Action coverage(`find`·`read`·`grep`, 터미널 옆에 브라우저 pane), `docs/agent-sessions.md`의 검색과 Resume in new tab |
| 설계 | `docs/agent-sessions.md`의 Session Flow(Claude Code, Codex, OpenCode의 Fork session과 그래프), `README.md`의 Markdown 미리보기(fenced `mermaid` 렌더링) |
| 개발 | `flowmux hooks --help`의 에이전트별 hook 처리기, `AGENTS.md`의 터미널 명령(`read-screen`, `send-keys`), `docs/agent-teams.md`의 리드와 작업자 |
| 테스트·품질 | `AGENTS.md`의 `--receipt`·`--expect-*`, `docs/diff-review.md`의 Comment where you read와 Send feedback |
| 배포·운영 | `docs/agent-skills.md`의 Options → Skills, `flowmux agent install`, `flowmux hooks setup`, `flowmux doctor`·`fix`, `docs/ssh-workspaces.md`의 Code Review(원격 Flowmux 설치와 로컬 복제 불필요). 원격 에이전트의 hook은 SSH로 설치되지 않음 |
| 유지보수·모니터링 | `crates/flowmux-core/src/lib.rs`의 `AgentStatus`, `docs/configuration.md`의 Agents 목록·Notifications·AI Usage, `flowmux notifications open`, 이 문서의 시나리오 5(구성 복원) |

### 목표 및 개선 방향 추가 (11월 17일)

"개선하려던 점"은 제출한 지원서 본문(`docs/ax-usecase-application.md`의 과제 배경, 현행 업무의 한계)과 작성자가 11월 12~13일 세션에서 직접 말한 개발 동기를 옮긴 것입니다. "실제로 개선한 점"의 기능은 위 사실 확인 내역과 같은 근거이고, 괄호 안 수치는 `results.json`의 값입니다(22→0, 4.5→1, 25→0, 1,505KB→9.6KB). 이 절은 독립 검증을 받지 않았습니다.

### 보완 항목의 근거 (11월 17일)

| 내용 | 근거 | 주의할 점 |
|---|---|---|
| 터미널 제어 예시 | `terminal-control-transcript.txt`. 시뮬레이션과 같은 격리 Harness에서 실행한 명령과 출력 | 에이전트 역할은 스크립트. 본문에는 일부 줄만 옮김 |
| Team 검증 2건의 소요 시간 | `~/.local/state/flowmux/team-jobs/job-dn4hychm`, `job-u5z3wqgl`의 `task.txt`와 `result.md` 수정 시각 | 첫 과제 기준. 후속 과제는 제외 |
| 내부 브라우저로 첨부 업로드 | 11월 12일 Codex 세션 두 개의 도구 호출에 `browser open`·`find`·`fill`·`file-chooser`·`wait`·`download` 명령 | 명령 종류만 확인. 횟수는 쓰지 않음 |
| 위임 요청에서 결과까지 중앙값 1.6분 | `usage-stats.py` → `usage-stats.json`. `task.txt`에서 `result.md`까지, 완료 53건 | `job.json`의 `created_at`은 후속 과제 때 다시 써져 쓰지 않음 |
| 사람 응답 대기 108초, 132초 | 같은 스크립트. 에이전트 턴 종료에서 사용자의 다음 직접 입력까지. 자동 생성 턴과 Team 과제 문구는 제외 | 10분 안에 답한 경우의 중앙값. 10분을 넘긴 비율은 Claude Code 25.7%, Codex 36.1%. 전체 중앙값은 189초, 285초. 모두 Flowmux를 쓰던 기간의 기록이라 적용 전 값이 아니며 창을 찾는 시간만 잰 것도 아님 |
| 약 9분 | 108초 × 5 | 산출값. 실측 아님 |
| 스타, 포크, 릴리스, 다운로드, 방문자 | `gh api repos/flowmux-ai/flowmux`, `/releases`, `/traffic/views`. 2026-11-17 조회 | 방문자와 조회는 최근 14일 이동 구간. 다운로드는 `.sha256` 파일 제외. tar.gz는 앱 내 업데이트(`crates/flowmux/src/update/install.rs`)도 내려받음 |
| 클론 수를 뺀 이유 | 14일 클론 961회(고유 249), 같은 기간 Actions 실행 86회 | CI 체크아웃이 섞여 사용자 수로 볼 수 없음 |
| 사용 통계 전송 기능 없음 | `crates/*/src`의 외부 주소는 GitHub(업데이트 확인), Anthropic API(AI Usage) 등이며 통계 수집 주소가 없음 | 소스의 URL 문자열 검색으로 확인 |
| 로그가 남은 날 75일 | `~/.local/state/flowmux/logs/flowmux.log.*`의 날짜 수 | 로그 보존 범위 안의 값 |
| 실행 중인 workspace 8·pane 16·에이전트 12 | 11월 17일 `flowmux --json tree`, `agents` | 조회 순간의 값 |

넣지 않은 것: 파트 내 사용자 수(기록으로 알 수 없음), 유튜브 채널 수치(조회 실패), 이슈·PR 작성자(본인 외 1명뿐). 이 보완 항목은 독립 검증을 받지 않았습니다.

