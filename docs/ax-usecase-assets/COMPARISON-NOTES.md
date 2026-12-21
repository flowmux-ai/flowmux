# Flowmux 지원서: 표현과 사실 확인

확인일: 2026년 11월 12일. Flowmux 저장소와 Git 공식 문서를 기준으로 확인했습니다.

## 지원서에 반영한 표현

| 검토한 주장 | 확인 내용 | 반영 방식 |
| --- | --- | --- |
| Worktree는 실제 브랜치가 아니므로 원래 브랜치로 가져와야 테스트할 수 있다 | Worktree는 브랜치 또는 커밋의 별도 체크아웃. 그 안에서 빌드·테스트 가능 | 평소 사용하는 빌드·테스트 폴더와 분리된 작업을 맞춰야 했던 개인 경험으로 정리 |
| Flowmux의 모든 모듈이 CLI 기반이다 | Rust의 역할별 모듈과 CLI·IPC 경로는 존재하지만 모든 GUI 기능에 공개 CLI가 있는 것은 아님 | 터미널·화면 구성·브라우저 등 주요 기능을 CLI로 제어한다고 기술 |
| Flowmux만 에이전트가 다른 터미널을 제어할 수 있다 | 다른 제품에도 CLI·자동화·에이전트 위임 기능이 있음 | 독점 기능으로 주장하지 않고, 사람이 쓰는 터미널 공간을 AI도 활용한다는 설계와 사용 예를 강조 |

## 공식 근거

- [Git — git-worktree](https://git-scm.com/docs/git-worktree): 하나의 저장소에 여러 작업 트리를 연결하고 브랜치·커밋을 별도 디렉터리에 체크아웃하는 기능.

## Flowmux 내부 근거와 CLI의 범위

| 근거 | 확인한 내용 |
| --- | --- |
| [개발 가이드의 모듈 구성](../../CLAUDE.md) | 터미널·브라우저·상태·IPC 등 역할별 Rust 모듈, GUI 안의 IPC 서버와 명령 전달 구조 |
| [Flowmux CLI 안내](../../AGENTS.md) | `tree`, `agents`, `read-screen`, `send-keys`, `send-key`, pane·탭·workspace 제어 |
| [설치되는 CLI 스킬](../../.agents/skills/flowmux-browser/SKILL.md) | 브라우저 자동화, 배경 workspace 동작, GUI 전용 기능과 CLI 지원 범위의 구분 |
| `flowmux workspace new --help` | 새 workspace는 지정한 디렉터리 또는 현재 디렉터리에서 시작. 새 Git worktree 생성이 필수 절차가 아님 |

`read-screen`은 현재 터미널 화면을 읽으며 전체 scrollback을 반환하지 않습니다. 입력 명령의 전달과 테스트·빌드의 성공은 별도로 확인해야 합니다. Code Review UI, 에디터, AI 사용량 등에 전용 공개 CLI가 있다고 표현하지 않았습니다.

지원서의 테스트용 터미널 구성과 결과 확인 흐름은 공개 CLI를 조합한 활용 예입니다. 이 지원서 수정을 위해 사용자의 다른 터미널에 명령을 입력하거나 실행 중인 에이전트를 제어하지는 않았습니다.
