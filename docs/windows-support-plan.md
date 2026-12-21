<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Windows 지원: 아키텍처 검토와 계획

작성일 2026-12-10. 상태: 검토용 초안(구현 전).

목표는 네이티브 Windows에서 PowerShell, cmd, Git Bash 터미널로 Claude Code와
Codex CLI를 쓰고 채팅 탭도 쓸 수 있게 하는 것이다. 조건은 가볍고 메모리를 적게
쓰면서 현재 기능을 유지하는 것이다.

수치에는 근거 등급을 붙였다. **측정**은 공개된 벤치마크 측정값, **보고**는
사용자 이슈에 적힌 값, **추정**은 이 문서의 판단, **미측정**은 값이 없음을 뜻한다.

## 1. 결론

1. **코어 구조는 바꿀 필요가 없다.** 참고 구현 3종이 도달한 구조(UI와 분리된
   장수 호스트가 PTY를 소유, 호스트 쪽 헤드리스 에뮬레이터, 공급자별 구조화
   프로토콜로 채팅, 훅 우선 상태 감지)를 Flowmux는 Agent Host로 이미 갖고 있다.
   (3.5절)
   Windows에 없는 것은 그 아래의 플랫폼 계층이다.
2. **"GTK 기반을 전부 새로 만든다"는 전제는 사실과 다르다.** GTK4와 libadwaita는
   Windows에서 동작한다. Windows에 없는 것은 VTE(터미널 위젯)와 WebKitGTK(웹뷰)
   둘뿐이다. macOS 빌드가 이미 같은 GTK 앱에 네이티브 웹뷰를 얹는 방식이고,
   그 외 플랫폼용 브라우저·에디터 stub도 코드에 있다.
3. **권장안: GTK4 UI를 유지하고 Windows용 터미널 위젯과 WebView2 백엔드만 새로
   만든다.** GUI 운영 코드 약 9.6만 줄 대부분을 그대로 쓰고, 새 코드는 약
   1만 줄 규모다(추정). UI 재작성 안은 8만 줄 이상을 다시 써야 한다(추정).
4. **단, 권장안은 실측으로 확인해야 한다.** GTK4의 Windows 메모리, 한글 IME,
   WebView2 겹침은 문서로 판정할 수 없다. 1~2주짜리 스파이크(9절)를 통과하지
   못하면 네이티브 GPU UI 재작성 안으로 전환한다.
5. **UI 결정과 무관하게 먼저 할 일은 헤드리스 코어의 Windows 포팅이다.** ConPTY,
   named pipe, Host 기동, 프로세스 검사, 훅 설치가 여기에 든다. 어떤 UI를 골라도
   필요하고, Windows CI로 검증할 수 있다.

## 2. 현재 코드에서 재사용할 수 있는 범위

Windows용 코드는 현재 한 줄도 없다(`cfg(windows)` 0건).

| 크레이트 | 줄 수(운영/테스트) | Windows에서의 상태 |
|---|---|---|
| `flowmux` (GUI) | 166k (약 96k / 70k) | GTK4, libadwaita, VTE, WebKitGTK 의존. 202개 파일 중 148개가 GTK 사용 |
| `flowmux-daemon` | 43k (16k / 27k) | 채팅 런타임과 Host 로직은 UI 무관. PTY fd, 프로세스 그룹, systemd scope 부분만 Unix 전용 |
| `flowmux-cli` | 27k (12k / 15k) | `pty_tee`, `agent_relay`, Host 기동, 훅 설치가 Unix 전용 |
| `flowmux-core` | 11k | 그대로 사용 |
| `flowmux-state` | 9k | `/proc` 읽기 일부만 교체 |
| `flowmux-ipc` | 7k | 프로토콜은 그대로, 전송(Unix 소켓, `peer_cred`)만 교체 |
| `flowmux-editor` | 7k | 그대로 사용. Monaco/Mermaid 번들은 어떤 웹뷰에서도 동작 |
| `flowmux-config` | 4k | 소켓 경로 규칙만 교체 |
| `flowmux-browser` | 3k | 스냅샷/액션 스크립트 그대로, 프로필 권한 비트만 교체 |
| `flowmux-terminal` | 2k | `forkpty` 기반 `pty.rs`를 ConPTY로 교체 |
| `flowmux-procmon`, `-notify`, `-cookies`, `-vcs` | 합계 6k | 각각 Windows 백엔드 추가 |

UI 선택에 영향을 주는 사실:

- **PTY는 VTE가 아니라 Rust 코드가 소유한다.** VTE는 표시와 입력만 맡는다.
- **Host에 헤드리스 터미널이 이미 있다.** Host가 `alacritty_terminal`로 출력을
  한 번 파싱하고, 보기에는 렌더링 결과(ANSI 문자열)를 보낸다
  (`crates/flowmux-daemon/src/agent_host/terminal.rs`).
- **터미널 타입에 교체 지점이 있다.** GUI 전체가 `PaneTerminal` 별칭을 통해
  터미널을 쓴다(`crates/flowmux/src/ui/pane_terminal.rs`).
- **네이티브 웹뷰를 GTK 위에 얹는 패턴이 있다.** macOS 브라우저 pane은 GTK
  placeholder 위젯의 좌표를 계산해 네이티브 뷰의 프레임을 맞추고, GTK 오버레이가
  그 위에 그려져야 할 때는 네이티브 뷰를 숨기고 정지 이미지를 보여 준다
  (`crates/flowmux/src/ui/browser_pane_macos.rs`). WebView2 child 창도 같은
  방식으로 얹을 수 있다.
- **채팅 UI는 GTK 네이티브 위젯이다**(약 1.7만 줄). 채팅 런타임(약 8천 줄)은
  UI와 분리되어 있다.
- **교체할 터미널 위젯이 제공해야 하는 기능**: 출력 표시와 입력, 스크롤백,
  텍스트 추출, 스타일 포함 스크롤백 저장/복원, 정규식 검색, 경로·URL 링크와
  OSC 8, OSC 7 현재 디렉터리와 제목, 선택·복사·붙여넣기, 글꼴·색·커서, 셀
  크기와 커서 위치(미니맵용), 한글 IME 조합 표시, 입력 잠금.

## 3. 참고 구현 3종 분석

외부 프로젝트는 이름 없이 A, B, C로 적는다. 소스와 공개 이슈를 읽어 정리했고
직접 빌드하거나 실행하지 않았다.

### 3.1 참고 구현 A: 웹 셸 기반 데스크톱 오케스트레이터

- **스택:** Chromium 내장 데스크톱 셸(Electron) + React + TypeScript. 코드 대부분이
  TypeScript이고 소규모 Rust/Swift/C 보조 바이너리가 있다.
- **프로세스:** UI, 분리된 터미널 데몬(세션, 헤드리스 VT, 스크롤백), 그 아래
  얇은 Rust PTY 호스트(ConPTY 핸들과 Job Object 보유)의 3단. 데몬을 교체할 때
  PTY를 살린 채 넘긴다. 세션은 앱 종료, 크래시, 업데이트를 넘어 유지된다.
- **전송:** Windows는 named pipe, 그 외는 Unix 소켓. 토큰 파일로 인증하고
  줄 단위 JSON에 바이너리 프레이밍을 협상한다. CLI도 같은 pipe로 붙는다.
- **터미널:** xterm.js(WebGL, DOM 폴백)를 직접 패치해 쓴다. 터미널마다 WebGL
  컨텍스트가 하나라서 숨은 터미널의 버퍼를 해제하는 보완책을 둔다.
- **에이전트:** 터미널 모드(셸 안에서 CLI 실행)와 구조화 채팅을 모두 지원한다.
  Claude는 공식 SDK로 사용자가 설치한 바이너리를 구동하고, Codex는 app-server,
  나머지 약 20종은 ACP를 쓴다.
- **상태 감지 우선순위:** 관리형 훅(루프백 HTTP로 보고, Windows에서는 네이티브
  훅 실행 파일) → 인밴드 전용 OSC → 제목 글리프와 포그라운드 프로세스.
- **Windows:** x64/ARM64 서명 설치본. PowerShell 5.1/7, cmd, WSL, Git Bash 지원.
  데몬은 설치 폴더 밖의 런타임 사본에서 실행해 업데이트가 데몬을 죽이지 않게 한다.
- **무게:** 설치본 약 210~270 MB. Windows 사용자 한 명의 보고는 프로세스 16개
  합계 약 2.2 GB, 데몬 하나당 300~430 MB였다(보고). idle이나 터미널당 측정값은
  없다(미측정).
- **Windows 이슈(보고):** 터미널 5개 수준에서 UI 멈춤, 백그라운드 전환 시 데몬이
  종료되어 PTY 소실, 탭 전환마다 글리프 아틀라스를 다시 만들어 컴포지터 메모리
  급증, 한국어 IME 중복 입력, 백신 오탐, 업데이트 뒤 옛 데몬 세대 잔존.

### 3.2 참고 구현 B: 데몬 + 다중 클라이언트

- **스택:** 전부 TypeScript. Node 데몬(WebSocket, SQLite 타임라인), 데스크톱은
  웹 빌드를 Chromium 내장 셸로 감싼 것, 모바일 앱, CLI, 원격용 릴레이 서비스.
- **프로세스:** supervisor → 데몬 → 분리된 터미널 worker → PTY. 클라이언트마다
  WebSocket 하나(JSON + 바이너리 프레임)로 붙는다. 터미널은 데몬 재시작을 넘어
  유지된다.
- **에이전트:** 공급자 인터페이스 하나가 스트림 이벤트, 타임라인 항목, 도구 호출,
  권한 요청을 정규화한다. Claude는 공식 SDK, Codex는 세션마다 app-server 자식
  프로세스, 그 외 수십 종은 ACP. 터미널 모드(훅으로 활동 보고)도 따로 있다.
- **터미널:** worker 안의 헤드리스 에뮬레이터가 1만 행을 유지하고 재접속 때
  직렬화해 보낸다. 클라이언트는 xterm.js(WebGL).
- **Windows:** x64/ARM64 설치본(서명 없음), Windows CI 있음.
  - 기본 셸이 cmd.exe로 고정되어 있고 설정이 없다.
  - `.cmd` shim은 cmd.exe를 거쳐 실행하며 자체 이스케이프를 쓴다. Claude는 JSON
    인자가 깨져서 셸 없이 실행한다.
  - ConPTY가 확장자 탐색을 하지 않아 실행 파일 경로를 미리 해석한다.
- **Windows 이슈(보고):** 기본 포트가 Windows 예약 범위와 충돌, POSIX sh로 쓴
  훅이 PowerShell에서 실패, 콘솔 창 깜빡임, 드라이브 문자 경로 버그, 업데이트 뒤
  재실행 실패, worker가 설치 폴더를 잠가 앱 종료 때 터미널을 닫아야 함.
- **무게:** 설치본 약 150~200 MB. 렌더러와 GPU 프로세스가 이틀 동안 약 3.4 GB까지
  증가, 플러그인마다 약 200 MB 헬퍼 프로세스, 인메모리 타임라인으로 데몬 힙
  고갈(모두 보고). 기준 메모리는 미측정.

### 3.3 참고 구현 C: Rust 터미널 멀티플렉서와 네이티브 클라이언트

- **스택:** Rust 단일 바이너리. TUI로 그리며, VT 엔진은 C ABI VT 라이브러리를
  정적 링크하고 PTY는 범용 PTY 크레이트를 패치해 쓴다.
- **프로세스:** 서버가 PTY를 소유하고 클라이언트가 붙었다 떨어진다. 엔드포인트가
  둘로 나뉜다. 자동화용 JSON API(메서드와 이벤트 100여 개)와 비공개 렌더
  프로토콜(바이너리, 버전 있음)이다.
- **상태 감지:** 프로세스 검사로 에이전트를 식별한 뒤 다음 순서로 판정한다.
  전용 OSC 자기 보고 → 화면의 승인 대기 표시 → 훅 보고(순번으로 순서 보장) →
  에이전트별 선언형 화면 규칙. 화면 규칙은 재빌드 없이 갱신된다. Claude와 Codex
  훅은 세션 식별(재개용)에만 쓴다.
- **Windows:** 네이티브 정식 지원(x64).
  - 해시를 검증한 ConPTY 런타임을 함께 배포한다. 구형 Windows 10의 시스템
    ConPTY가 kitty 키보드 시퀀스를 버리기 때문이다.
  - named pipe에 접근 제어 목록과 무결성 레이블을 건다. 프로세스 묶음은 Job
    Object, 프로세스 검사는 스냅샷 API를 쓴다.
  - 미지원 또는 부분 지원: 업데이트 중 PTY 넘기기, 포그라운드 프로세스 그룹,
    실시간 cwd, IME 위치, 코드 서명.
- **채팅 모드와 내장 브라우저·에디터는 없다.**
- **무게:** 바이너리 약 20~30 MB(Windows 압축본 약 10 MB). 메모리는 미측정.

### 3.4 참고 구현 C의 네이티브 GPU 클라이언트

같은 프로젝트가 TUI와 별도로 내놓은 데스크톱 클라이언트다. Windows에서 네이티브
GPU UI로 터미널을 그리는 가장 가까운 선례라서 따로 적는다.

- **스택:** Rust GPU UI 툴킷(GPUI)의 특정 시점 스냅샷을 저장소에 넣고 패치 목록을
  관리한다. 패치는 40여 건이고 그중 Windows용은 6건이다. 상위 버전 따라가기는
  지금까지 한 번 했다.
- **터미널 렌더:** VT 라이브러리는 상태만 관리하고 렌더러는 쓰지 않는다. 툴킷의
  글리프·사각형·이미지 그리기 호출로 셀을 직접 그리고, 상자·블록·점자 문자는
  도형으로 그린다. Windows에서는 DirectWrite, Direct3D 11, DirectComposition을
  쓴다. 바뀌지 않은 행은 다시 읽지 않는다.
- **IME:** 툴킷의 입력 핸들러로 조합 문자열을 커서 위치에 그린다. Windows
  백엔드는 IMM32를 쓴다. **Windows에서 한국어·일본어 확정 문자가 사라지는 이슈가
  미해결이다(보고).** IME 관련 이슈 10건 중 9건이 열려 있다.
- **프로세스:** 3단이다. 작은 holder 프로세스가 모든 PTY를 소유하고 터미널마다
  최근 출력 약 1 MB를 보관하며, 코어가 죽으면 다시 띄운다. 코어는 접속한
  클라이언트에 첫 화면을 직렬화해 보낸 뒤 원본 출력을 그대로 넘긴다. 채널별
  흐름 제어(credit)가 있는 바이너리 프레이밍을 쓴다.
- **Windows:** ConPTY를 직접 호출하고 실행 파일 옆의 동봉 런타임을 먼저 쓴다.
  Job Object로 자식을 정리한다. 코어는 서비스가 아니라 분리된 프로세스로 띄운다.
  기본 셸은 PowerShell 7, 없으면 Windows PowerShell이다.
- **상태 감지:** 프로그램이 직접 내보내는 전용 OSC만 쓴다. 훅 설치도 화면 추측도
  없다. Claude Code와 Codex가 이 신호를 내는지는 확인하지 못했다.
- **없는 것:** 웹뷰, 브라우저 pane, 채팅 UI. 파일·변경 내역 같은 화면은 내장
  JavaScript 엔진에서 도는 확장으로 만든다.
- **무게:** 압축본 약 24 MB(Windows), 코어 3~5 MB. 메모리와 시작 시간은 미측정.
- **비용:** 앱 본체 약 4.7만 줄에 확장 런타임 약 8.4만 줄, 넣어 둔 툴킷이 약
  19만 줄이다. 공개 두 달가량이고 미해결 이슈가 수백 건이다. 어려웠던 부분은
  IME, 셀 치수 맞추기, 글리프 폴백, GPU 없는 환경의 CPU 비용, Linux의 Vulkan
  드라이버 요구였다.

Flowmux에 주는 의미: 이 선례는 네이티브 GPU UI가 작고 빠른 배포본을 만든다는
것을 보여 주지만, 툴킷을 직접 고쳐 가며 써야 하고 한글 IME가 아직 풀리지
않았으며 웹뷰를 얹은 사례가 아니다. Flowmux에 필요한 브라우저·에디터·채팅 화면은
이 길에서 선례가 없다.

### 3.5 구현들의 공통점과 Flowmux 대조

| 공통 설계 | Flowmux 현재 |
|---|---|
| UI와 분리된 장수 호스트가 PTY 소유, 호스트 쪽 헤드리스 에뮬레이터로 재접속 | Agent Host가 동일(Linux). Windows 기동 수단만 없음 |
| 채팅은 공급자의 구조화 프로토콜, 사용자가 설치한 CLI와 로그인 재사용 | 동일(Claude stream-json, Codex app-server, 그 외 ACP) |
| 상태 감지는 훅 → 인밴드 신호 → 화면/프로세스 순 | 동일한 불변식(`CLAUDE.md`) |
| Windows: named pipe, ConPTY 런타임 동봉, Job Object, 셸에 의존하지 않는 훅, 실행 파일 사전 해석 | 전부 미구현 |
| 무게는 UI 셸에서 갈림. 웹 셸 2종은 설치본 150~270 MB에 GB급 메모리 보고, 네이티브 2종(TUI, GPU 클라이언트)은 수십 MB | GTK 네이티브 |

피해야 할 것으로 확인된 사항:

- 터미널마다 WebGL 컨텍스트를 두는 구조와 xterm.js 포크 유지 부담.
- 업데이트 뒤 남는 옛 호스트 세대, 호스트가 설치 폴더를 잠그는 문제.
- 기본 셸 고정, POSIX 셸 전용 훅 명령, cmd.exe를 거치는 JSON 인자.
- 서명 없는 설치본(백신 오탐, SmartScreen).
- 무제한 인메모리 타임라인.

## 4. UI 스택 후보 비교

코어 포팅(6절)은 모든 후보에 똑같이 필요하므로 표에서 뺐다.

| 후보 | 재사용하는 GUI 코드 | 새로 쓰는 코드(추정) | 터미널 | 브라우저·에디터 | 한글 IME | 메모리 근거 |
|---|---|---|---|---|---|---|
| **G. GTK4 유지 + 교체 2건** | 운영 96k 줄 대부분 | 터미널 위젯 4~8k, WebView2 백엔드 3~4k | `alacritty_terminal` 그리드를 GSK로 직접 렌더 | WebView2 child 창 + macOS식 프레임 동기화 | GTK Win32 IME 모듈. 결함 보고 있음 | 미측정 |
| **R. 네이티브 GPU UI로 재작성(GPUI)** | GTK 무관 파일 약 10k 줄 | 80k 줄 이상. 툴킷 패치 유지 포함 | 같은 에뮬레이터 기반 터미널 요소 선례 있음(GPL-3.0-or-later, 호환) | wry child 창. 웹뷰가 오버레이를 덮음. Linux Wayland 미지원. 참고 구현에 선례 없음 | 참고 구현 C에서 Windows 한국어 확정 문자 소실 미해결(보고) | 미측정. 배포본 약 24 MB(참고 구현 C) |
| **W. WebView2 셸 + 웹 UI(Tauri)** | 없음(에디터 번들만) | UI 전체를 TypeScript로 | xterm.js. 페이지당 WebGL 컨텍스트 약 16개 한계, 조합 입력 버그 미해결 | child 웹뷰가 아직 unstable | 중간 위험 | idle 약 142 MB(측정) |
| **E. Chromium 내장 셸(Electron)** | 없음 | W와 같음 | W와 같음 | 가장 쉬움 | 중간 위험 | idle 약 143 MB(측정), 참고 구현 2종의 GB급 보고 |
| **N. WinUI/Win32 네이티브** | 없음 | Windows 전용 UI 한 벌 | 직접 구현 | WebView2 네이티브 | 낮음 | 미측정 |

판정:

- **W, E 탈락.** 측정값 기준으로 WebView2 셸과 Chromium 내장 셸의 idle 메모리가
  같다. 차이는 설치본 크기(약 1 MB 대 116 MB)뿐이다. "가볍게"라는 조건을
  만족하지 못하고, UI를 다른 언어로 전부 다시 써야 하며, Linux에 가져오면
  WebKitGTK의 WebGL 문제를 만난다.
- **N 탈락.** Windows 전용 UI를 영구히 따로 유지해야 하고, Rust용 WinUI 바인딩은
  공식 지원이 끝났다.
- **R은 차선.** 가장 가볍고 빠를 가능성이 높지만 8만 줄 이상을 다시 써야 한다.
  Linux에서는 Wayland에 웹뷰를 얹지 못해 GTK UI를 버릴 수 없으므로 UI가 두 벌이
  된다. API가 1.0 이전이라 호환이 깨지는 릴리스가 나오고, 참고 구현 C는 툴킷을
  저장소에 넣어 수십 건의 패치를 유지한다. 그 선례에서도 Windows 한글 IME는
  아직 풀리지 않았다.
- **G가 1순위.** 새 코드가 가장 적고 UI가 한 벌로 유지된다. 대신 확인되지 않은
  것이 셋 있다. GTK4의 Windows 메모리와 시작 시간, 직접 만든 터미널 위젯의 한글
  IME 품질, WebView2 child 창과 GTK 팝오버의 겹침이다. 9절 스파이크로 판정한다.

G를 택할 때 감수할 점:

- 모양이 Windows 네이티브가 아니라 Linux와 같은 libadwaita 스타일이다.
- GTK4 런타임 DLL을 동봉해야 한다. 크기는 미측정이다.
- GTK 4.20에서 Win32 백엔드가 D3D11/D3D12와 DirectComposition으로 바뀌었고,
  그 뒤 회귀 보고가 있다. GTK 버전을 고정해 배포해야 한다.
- 터미널이 Windows에서는 자체 위젯, Linux/macOS에서는 VTE로 갈린다. 자체 위젯이
  안정되면 세 플랫폼을 하나로 합칠 수 있다.

## 5. 권장 아키텍처

```
flowmux.exe (GTK4 UI)                      flowmux-daemon.exe --agent-host
  창, 워크스페이스, pane, 탭               (사용자당 1개, UI 종료 뒤에도 유지)
  터미널 위젯: 그리드 렌더 + 입력    <-->    ConPTY 핸들 + Job Object
  채팅 UI (기존 GTK 위젯)           pipe     alacritty_terminal 그리드, OSC 추출
  WebView2 child: 브라우저/에디터/MD          채팅 런타임: claude / codex / ACP
        ^
        | named pipe (PID별)
  flowmuxctl.exe: CLI, 훅 수신, 에이전트 shim
```

Linux와 다른 점은 하나다. 지금은 터미널 하나에 프로세스가 겹겹이 선다(VTE의
PTY → `pty-tee` → `agent-relay` → Host PTY). ConPTY는 출력을 그대로 넘기는 pipe가
아니라 한 번 다시 그리는 터미널이므로 겹쳐 쓰면 시퀀스가 손실된다. Windows에서는
Host가 ConPTY 하나만 소유하고, 알림 OSC 추출도 Host 안에서 하며, UI의 터미널
위젯이 Host에 직접 붙는다. 터미널마다 추가 프로세스가 생기지 않는다.

## 6. 플랫폼 계층 설계 (UI와 무관, 먼저 진행)

| 영역 | 현재(Unix) | Windows 설계 |
|---|---|---|
| PTY | `forkpty` | ConPTY. Microsoft 배포 ConPTY 런타임(MIT)을 버전 고정해 동봉하고 시스템 것은 폴백 |
| IPC 전송 | Unix 소켓, `peer_cred` uid 검사, symlink 포인터 | tokio 내장 named pipe. 현재 사용자 SID만 허용하는 접근 제어, 원격 클라이언트 거부, 클라이언트 PID/토큰 확인. 포인터는 pipe 이름을 담은 파일 |
| Host 기동 | `systemd-run --user`, launchd | 분리된 프로세스로 직접 실행. 실행 단위마다 Job Object(종료 시 자식 정리). pipe 이름에 프로토콜 버전 포함 |
| Host와 업데이트 | 해당 없음 | 설치 폴더 밖 사본에서 Host 실행. 세션이 끝난 옛 버전 Host는 스스로 종료 |
| 프로세스 검사 | `/proc`, 포그라운드 프로세스 그룹 | 스냅샷 API로 ConPTY 자식의 자손 트리 조회. cwd는 셸이 보고하는 값을 우선 사용 |
| 훅 명령 | 셸 인용된 명령 문자열 | Claude Code는 exec 형식(`command` + `args`, 셸을 거치지 않음), Codex는 Windows 전용 명령 필드. 둘 다 `flowmux.exe` 절대 경로 |
| 에이전트 shim | bash 스크립트 | `flowmuxctl.exe`를 `claude.exe`, `codex.exe` 이름으로 복사해 이름으로 분기. `.exe`라서 네 가지 셸 모두에서 npm의 `.cmd`보다 먼저 잡힌다 |
| 채팅 공급자 실행 | `tokio::process` | PATH와 PATHEXT로 미리 해석, `.exe` 우선. npm `.cmd` shim은 `node` + 스크립트로 풀어서 실행. JSON 인자를 cmd.exe에 넘기지 않음. 콘솔 창 숨김 |
| 알림 | D-Bus, UserNotifications | WinRT 토스트 |
| 경로 | XDG | `%APPDATA%`, `%LOCALAPPDATA%` (`dirs` 크레이트를 이미 사용) |
| 쿠키 가져오기 | secret-service, Keychain | Firefox만 가능. Chromium 계열은 앱 결합 암호화 때문에 보류 |
| 브라우저 입력·캡처 | X11, Wayland 포털 | WebView2의 DevTools 프로토콜 호출 |

훅에 대해 공식 문서로 확인한 사실:

- Claude Code는 훅마다 `shell` 필드가 있다. 기본값은 Git Bash이고 Git Bash가
  없으면 PowerShell이다. exec 형식을 쓰면 어느 플랫폼에서도 셸 토큰화가 없다.
  따라서 Git Bash 설치 여부와 무관하게 동작하게 만들 수 있다.
- Claude Code는 네이티브 Windows에서 Git for Windows 없이 동작한다(Windows 10
  1809 이상). 없으면 PowerShell을 셸 도구로 쓴다.
- Codex는 네이티브 Windows를 지원하고 자체 Windows 샌드박스가 있다. 훅 설정에
  Windows 전용 명령 필드가 있다. Flowmux의 Codex 훅 신뢰 결정 불변식은 그대로
  지킨다.

### 셸 지원표

| 셸 | 실행 | cwd 보고 | shim 해석 | 훅 |
|---|---|---|---|---|
| PowerShell 7 | 기본값(있을 때) | 프롬프트 함수에서 OSC 방출 | PATH 앞의 `.exe` | 셸 무관 |
| Windows PowerShell 5.1 | 기본값(7이 없을 때) | 위와 같음 | 위와 같음 | 셸 무관 |
| cmd | 프로필로 선택 | `PROMPT` 변수에 OSC 삽입 | 위와 같음 | 셸 무관 |
| Git Bash | 프로필로 선택 | 기존 bash 통합 재사용, 경로 형식 변환 | 위와 같음 | 셸 무관 |
| WSL | 일반 터미널로만 동작 | 보류 | 보류 | 보류 |

WSL은 `wsl.exe`를 셸로 실행하면 터미널로는 쓸 수 있다. WSL 안의 에이전트가
Windows 쪽 pipe로 훅을 보내는 경로는 이번 범위에서 뺀다.

## 7. 단계별 계획

기간은 모두 추정이며 스파이크 결과에 따라 달라진다.

| 단계 | 내용 | 완료 조건 | 기간(추정) |
|---|---|---|---|
| **0. 결정 스파이크** | 9절의 S1~S4. 실패 시 S5 | 게이트 판정과 UI 안 확정 | 1~2주 |
| **1. 헤드리스 코어** | 6절 전체. 기본 워크스페이스 멤버를 Windows에서 빌드 | Windows CI 통과. 헤드리스로 ConPTY 셸 열기, 화면 읽기, 입력 보내기, 가짜 공급자와 채팅 한 턴, 가짜 에이전트 훅으로 상태 전이 | 4~6주 |
| **2. UI 최소 기능** | GUI 크레이트 Windows 빌드, 터미널 위젯, 워크스페이스·side panel·pane 분할, 세션 복원, Claude/Codex 상태와 알림, kept shell | PowerShell·cmd·Git Bash 탭에서 Claude Code와 Codex 실행, 창을 닫았다 열어도 세션 유지 | 4~6주 |
| **3. 탭 종류 확장** | 채팅 탭, 에디터·Markdown 탭(WebView2 + 기존 번들), 브라우저 탭과 CLI 자동화, 이미지 뷰어 | 채팅 탭에서 Claude와 Codex 한 턴씩, 권한 요청 승인, 브라우저 스냅샷·클릭·입력 | 4~6주 |
| **4. 배포** | 설치본, 코드 서명, 업데이트, CI 릴리스, 문서 | 서명된 설치본으로 새 Windows 11에 설치해 2~3단계 시나리오 통과 | 2주 |

1단계는 0단계와 병행할 수 있다. UI 결정에 의존하지 않기 때문이다.

재작성 안(R)으로 전환하면 2~3단계가 8만 줄 이상의 재작성으로 바뀌고 기간은
몇 배로 늘어난다(추정). 1단계와 4단계는 그대로다.

## 8. 기능 대응표

| 기능 | 단계 | 비고 |
|---|---|---|
| 워크스페이스, side panel, pane 분할, zoom, overview | 2 | G안에서는 기존 코드 |
| 터미널 탭(검색, 링크, 스크롤백 복원) | 2 | 새 터미널 위젯 |
| 터미널 미니맵, 전체 출력 검색 | 3 | 위젯의 셀·텍스트 API에 의존 |
| 관리형 에이전트 탭, 상태 표시, 알림(Claude, Codex) | 2 | |
| 세션 복원, 에이전트 재개, kept shell, background agent | 2 | Host 기반 |
| 채팅 탭 | 3 | 런타임은 1단계에서 포팅 |
| 에디터 탭, Markdown 미리보기 | 3 | 번들 재사용 |
| 브라우저 탭, 스냅샷·클릭 등 CLI 자동화 | 3 | WebView2 |
| 이미지 뷰어 | 3 | ThorVG Windows 빌드 필요 |
| 파일 브라우저, worktree 패널, 코드 리뷰 창, Session Flow, usage, command palette, 옵션, 테마, 키 바인딩, AgentOffice | 2~3 | G안에서는 기존 코드. 키 바인딩 기본값만 Windows용 검토 |
| 탭을 다른 창으로 끌어 옮기기 | 3 | Windows 드래그 앤 드롭 검증 필요 |
| 업데이트 배너, 설치본 | 4 | |
| Gemini, Antigravity, OpenCode, Cline 훅과 채팅 | 보류 | 요청 범위가 Claude와 Codex. 채팅은 ACP라 추가 비용이 작음 |
| SSH 워크스페이스 | 보류 | Windows OpenSSH의 연결 다중화 지원을 먼저 확인 |
| Team 워크스페이스, tmux 호환 shim | 보류 | bash shim을 네이티브 실행 파일로 바꿔야 함 |
| Chromium 계열 쿠키 가져오기 | 보류 | 앱 결합 암호화 |
| WebDriver 자동화, 녹화 | 보류 | |
| WSL 안의 에이전트 통합 | 보류 | |

## 9. 스파이크와 게이트

스파이크는 GUI 크레이트 전체가 아니라 작은 시험 앱으로 한다. 기준값은 제안이며
시작 전에 조정한다.

| ID | 확인할 것 | 통과 기준(제안) |
|---|---|---|
| **S1** ConPTY 시퀀스 | 동봉 런타임에서 OSC 7/8/9/99/777, 제목, kitty 키보드, bracketed paste, 마우스, 동기화 출력이 자식과 Host 사이를 손실 없이 지나는지 | Flowmux가 의존하는 시퀀스 전부 통과. 통과하지 못한 것은 대체 경로 확정 |
| **S2** GTK4 Windows 기본기 | libadwaita 창, 팝오버, 다이얼로그, 분할, 드래그 앤 드롭, 150%·175% 배율 | idle private bytes 120 MB 이하, 첫 프레임 1초 이내, 배율에서 흐림 없음, 동봉 런타임 압축 80 MB 이하 |
| **S3** WebView2 겹침 | placeholder에 child 창 맞추기, 팝오버 순서, 포커스와 단축키 왕복 | 리사이즈·탭 전환에서 어긋남 없음. 팝오버가 웹뷰 위에 보이거나 정지 이미지로 대체됨 |
| **S4** 터미널 위젯 | 그리드를 GSK로 렌더, 두벌식 한글 조합, 대량 출력, 터미널 20개 | 조합 중 글자 중복·소실 0건, 조합 위치가 커서와 일치, 터미널당 증가분 15 MB 이하(Host 포함), 대량 출력에서 입력 지연 없음 |
| **S5** 대안 UI(S2~S4 실패 시) | GPU UI 툴킷으로 터미널, 한글 IME, WebView2 child | S3, S4와 같은 기준 |

비교 기준선: 웹 셸의 빈 창 하나가 idle 약 142 MB(측정). 네이티브 터미널 에뮬레이터는
창 하나에 약 72~131 MB(측정, 2024년).

## 10. 위험

| 위험 | 영향 | 대응 |
|---|---|---|
| GTK4 Windows 품질이 기준 미달 | UI 안 변경 | 0단계에서 판정. 1단계 작업은 그대로 유효 |
| 직접 만든 터미널 위젯의 품질(글꼴 폴백, 넓은 문자, IME) | 2단계 지연 | 에뮬레이터 로직은 `alacritty_terminal`에 맡기고 렌더와 입력만 구현 |
| ConPTY가 일부 시퀀스를 바꾸거나 버림 | 알림, 링크, 키 입력 손실 | 런타임 동봉과 S1 |
| 공급자 CLI의 Windows 동작 차이(경로, 셸, 샌드박스) | 채팅·훅 오동작 | 1단계의 가짜 공급자 테스트에 더해 실제 CLI로 실기 확인 |
| 서명 없는 실행 파일에 대한 백신 오탐 | 설치 실패 | 4단계에서 코드 서명. 훅 경로에서 PowerShell·cmd를 띄우지 않음 |
| `cfg` 분기 증가(macOS만 600여 곳) | 유지 비용 | Windows 분기는 백엔드 모듈 단위로 모음 |

## 11. 결정이 필요한 사항

| 결정 | 권장 기본값 |
|---|---|
| UI를 한 벌로 유지할지(G), Windows 전용으로 새로 만들지(R) | G. 0단계 게이트를 통과하지 못하면 R |
| Windows에서 libadwaita 모양을 받아들일지 | 받아들임. Linux와 같은 모양 |
| 최소 지원 버전 | Windows 10 22H2와 Windows 11, x64 우선. ConPTY 런타임 동봉 |
| 기본 셸 | PowerShell 7, 없으면 Windows PowerShell 5.1. 프로필로 cmd와 Git Bash 선택 |
| 1차 범위의 에이전트 | Claude Code와 Codex. 나머지는 보류 |
| WSL 통합 | 보류 |

## 12. 확인하지 못한 것

- GTK4와 libadwaita의 Windows 메모리, 시작 시간, 동봉 크기.
- GTK4 창에 WebView2 child 창을 얹는 실제 동작. 공개된 동작 예제를 찾지 못했다.
- 한글 IME 동작: GTK4 Win32, GPUI, WebView2의 xterm.js 모두 최근 자료가 없다.
- ConPTY 런타임을 거친 kitty 키보드 전달. 자료가 엇갈린다.
- Windows OpenSSH의 연결 다중화, Codex CLI의 Windows 설치 형태(`.cmd` shim인지
  네이티브 실행 파일인지).
- 참고 구현들의 메모리 수치는 모두 사용자 보고이며 직접 측정하지 않았다.

## 13. 출처

- Claude Code 훅 참조와 설치 요구 사항: <https://code.claude.com/docs/en/hooks>,
  <https://code.claude.com/docs/en/setup>
- Codex Windows 샌드박스, 훅, app-server 문서: <https://developers.openai.com/codex/windows>
- 웹 셸 메모리 비교 측정(2026-12): <https://dawloom.com/blog/tauri-vs-electron-vs-wpf-benchmark/>
- 네이티브 터미널 메모리 측정(2024-02): <https://chadaustin.me/2024/02/windows-terminal-latency/>
- WebView2 프로세스 모델과 API: <https://learn.microsoft.com/microsoft-edge/webview2/concepts/process-model>
- ConPTY 런타임 패키지: <https://www.nuget.org/packages/Microsoft.Windows.Console.ConPTY>
- GTK 4.20 Windows 변경: <https://download.gnome.org/sources/gtk/4.19/gtk-4.19.2.news>
- gtk4-rs Windows 설치: <https://gtk-rs.org/gtk4-rs/git/book/installation_windows.html>
- GTK 창에 웹뷰 넣기 논의: <https://gitlab.gnome.org/GNOME/gtk/-/issues/3929>
- xterm.js 다수 터미널 이슈: <https://github.com/xtermjs/xterm.js/issues/4379>
- Tauri child 웹뷰 상태: <https://v2.tauri.app/reference/javascript/api/namespacewebview>
- GPUI: <https://github.com/zed-industries/gpui>
- tokio Windows Unix 소켓 지원 이슈: <https://github.com/tokio-rs/tokio/issues/2201>
