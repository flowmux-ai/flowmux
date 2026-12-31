<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Flowmux 데스크톱 기능별 회귀 검사

[전환 기준](CUTOVER.ko.md)의 50개 기능군에 어떤 검사가 있는지, 어디까지 확인할 수 있는지 정리했다. 표는 검사 범위다. 특정 빌드의 통과 여부는 해당 커밋의 실행 로그로 확인한다.

## 검증 결과 기록

커밋, OS, 설치본 또는 개발 빌드, 실행 명령과 입력, 기대한 변화, 관찰한 결과와 로그 위치를 기록한다. 한 시나리오에서도 단계별로 구분한다.

- **실행 확인**은 앱에 입력한 뒤 화면, 파일, 프로세스 또는 PTY에서 해당 동작을 관찰한 경우다.
- **대역 사용**은 실제 앱에서 가짜 제공자, 임시 서버 또는 입력 이벤트를 사용한 경우다. 대체한 부분을 밝힌다.
- **부분 확인**은 설정 저장이나 요청 전송 등 중간 단계까지만 확인한 경우다. 마지막 관찰 지점을 적는다.
- **실패**는 기대와 다른 동작, 오류, 시간 초과다. 재현 절차와 실패 로그를 남긴다.
- **미검증**은 생략하거나 실행하지 못한 경우다. OS별 제외 조건과 필요한 장비를 남긴다.

## 설정과 단축키 재현

[빌드 안내](README.md#run-locally)에 따라 현재 코드의 호스트와 CLI를 준비한다. 아래 명령은 apps/desktop에서 각각 새 임시 프로필을 쓴다. Linux의 그래픽 세션이 없으면 node 앞에 xvfb-run -a를 붙인다. 화면을 직접 보려면 FLOWMUX_TEST_VISIBLE=1을 추가한다.

```sh
npm run build
FLOWMUX_TEST_OPTIONS=1 node test/run-ui.cjs
FLOWMUX_TEST_SHORTCUTS=1 node test/run-ui.cjs
FLOWMUX_TEST_SHORTCUTS=remap node test/run-ui.cjs
FLOWMUX_TEST_TERMINAL=1 node test/run-ui.cjs
FLOWMUX_TEST_NAVIGATION=1 node test/run-ui.cjs
FLOWMUX_TEST_STREAM=1 node test/run-ui.cjs
FLOWMUX_TEST_FEATURES=1 node test/run-ui.cjs
FLOWMUX_TEST_PARITY=1 node test/run-ui.cjs
FLOWMUX_TEST_FONTS=1 node test/run-ui.cjs
FLOWMUX_TEST_UPDATES=1 node test/run-ui.cjs
FLOWMUX_TEST_UPDATES=1 FLOWMUX_TEST_USER_COPY=1 node test/run-ui.cjs
```

| 대상 | 실제 판정 기준 | 별도 확인할 부분 |
|---|---|---|
| [일반과 테마](test/options-ui.cjs) | 5개 섹션, 사용자 지정 프로필과 채팅 허용 목록 등 조건부 필드를 펼친 상태에서 입력 목록을 대조한다. 기존 탭, 새 탭, 재시작 후 터미널 기록의 보관 줄 수와 초기화 결과를 검사한다. 읽지 않은 응답을 두 목록에 함께 또는 따로 표시하고, 포커스 투명도 슬라이더의 미리보기와 0% 저장을 확인한다. 테마별 미리보기와 터미널 배경, 6개 색상, 포커스 색과 불투명도, 미니맵 폭·투명도, 채팅 글자 크기·줄 높이, Monaco 미니맵을 대조한다. | 유휴 시간은 비활성 표시만 확인한다. Linux에서는 새 셸의 cgroup 메모리 한도 또는 OOM 점수를 읽고, 격리를 끄고 재시작한 뒤 OOM 점수를 확인한다. 메모리 한도 검증에는 systemd 사용자 세션과 cgroup v2가 필요하다. |
| [휠](test/wheel-ui.cjs) | 기록 한도를 100만 줄로 올려 5천 줄 이상을 남긴 뒤 1천 줄로 줄이고, 스크롤 설정을 바꿔도 프로그램이 지정한 배경색이 유지되는지 확인한다. 일반 화면은 Chromium 휠 입력으로 0.5·1·5배에서 이동한 행 수를 비교한다. 대체 화면은 0.5~5배를 0.25씩 바꾸며 양방향 4회 입력과 방향 전환을 검사한다. 3.25배에서는 휠 네 칸을 개별·병합·분할 입력했을 때 각각 SGR 마우스 보고 13개가 전달되는지 확인한다. Unix에서는 1.25배에서 실제 PTY로 받은 구형 마우스 보고의 개수와 상위 비트도 대조한다. | 대체 화면은 렌더러 출력까지 확인한다. Windows ConPTY 원시 바이트, 물리 휠과 트랙패드의 정밀 입력은 별도다. |
| [터미널 파일 경로](test/terminal-ui.cjs) | 자동 줄바꿈된 긴 경로와 개행이 삽입된 한글 경로의 양쪽에 마우스를 올려 포인터와 DOM 밑줄을 확인한다. 일반 클릭은 탭을 열지 않고 Ctrl+클릭은 편집기 내용 또는 SVG 크기까지 검사한다. Ctrl+Shift+클릭은 새 탭 없이 기본 앱에 전달한 절대 경로를 대조한다. 늦게 도착한 응답과 클릭 직전 삭제도 검사한다. | Linux에서 터미널 출력과 마우스 입력을 주입하고 shell.openPath는 대역을 쓴다. 실제 파일 연결과 WebGL 밑줄은 별도다. |
| 브라우저와 셸 | 일시 프로필의 저장 경로, 기본·Chrome·Firefox·사용자 지정 Chromium 세션 분리, 새 페이지 배율을 확인한다. Unix는 재시작한 셸의 프로세스 이름, Windows는 FEATURES에서 새 cmd 탭과 기존 PowerShell PID를 확인한다. | 실제 로그인 유지와 외부 브라우저 데이터 가져오기는 별도다. |
| [단축키](test/shortcuts-ui.cjs) | 기본값과 편집 가능한 모든 키를 바꾼 뒤의 재시작 상태에서 Electron 키 이벤트를 보낸다. 실행한 ID 집합을 목록과 대조한다. 활성 탭·패널·창, 분할 포커스, 8개 워크스페이스 이동과 토글 복귀를 확인한다. | 복사·붙여넣기와 tig는 요청 수신까지, 닫기와 종료는 확인창과 취소까지다. OS 예약 키, 키보드 배열과 편집기·웹페이지 포커스는 별도 확인한다. |
| [벡터 미리보기](test/parity-ui.cjs) | SVG 탭에서 크기 변경 전후와 다른 탭에서 돌아온 뒤 도형의 색, 한글 영역의 픽셀과 가로세로 비율을 확인한다. `.lottie`와 Lottie JSON의 프레임이 빨강·파랑·빨강 순으로 반복되는지 검사한다. 손상된 파일의 오류와 일반 JSON의 편집기 전환도 확인한다. 열린 SVG를 그 자리에서 저장하거나 다른 파일로 교체하면 같은 캔버스에 새 색이 나오는지, 깨진 내용에는 마지막 정상 그림과 오류가 함께 남는지 본다. `Edit`에서 저장하지 않은 내용이 `Image Preview`에 나오고 디스크 변경에도 유지되는지, Lottie JSON·`.lottie`·PNG도 파일을 따라가는지, 뒤에 있는 탭은 감시하지 않는지 검사한다. | 로컬 예제와 패키지에 포함하는 ThorVG를 쓴다. 외부 리소스와 여러 애니메이션 선택은 지원하지 않는다. |
| [편집기 파일 경로](test/features.cjs) | 줄 바꿈 버튼 왼쪽에 연 파일의 전체 경로가 보이는지 확인한다. 실제 마우스로 경로 오른쪽 끝에서 왼쪽 사이드 패널 위까지 드래그해 전체가 선택되고 복사되는지 대조한다. | 좁은 분할 창과 `Ctrl+P`로 바꾼 파일의 경로는 별도로 확인한다. 복사는 이벤트로 확인하고 OS 클립보드는 바꾸지 않는다. |
| [편집기 줄 바꿈](test/features.cjs) | 새로고침 왼쪽의 Word wrap 버튼과 Alt+Z로 긴 한글·영문 한 줄을 접고 펼친다. Monaco의 화면 행 수와 버튼 상태, 탭·미리보기 전환 후 복원, 원본 파일 내용을 대조한다. | 실제 키보드 입력과 OS 예약 키는 별도로 확인한다. |
| [편집기 탭 복귀](test/features.cjs)와 [문서 전환](test/parity-ui.cjs) | 터미널을 경유해 돌아왔을 때 Monaco와 Markdown 미리보기 프레임이 유지되는지, 편집기에 포커스가 돌아오고 외부 변경이 반영되는지 확인한다. 문서 3개를 열어 숨은 편집기가 하나만 남고 검색이 현재 문서에서 열리는지 확인한다. | 터미널에서 1분 이상 기다린 뒤 편집기로 돌아와 미저장 내용이 남아 있는지 확인한다. |
| [언어별 로딩](test/parity-ui.cjs) | Rust와 TypeScript 파일을 차례로 열고 `const`가 별도 토큰으로 표시되는지 확인한다. TypeScript에서 문자열 변수에 숫자를 대입하면 오류 밑줄이 나타나야 한다. | 패키지에서도 언어 모듈과 진단 워커가 로드되는지 확인한다. |
| [채팅 파일 링크](test/navigation-ui.cjs) | 경로 앞에 U+200C가 있는 링크를 클릭하고 이미지 탭의 파일 경로와 PNG 너비를 확인한다. Markdown 미리보기에서 Edit로 원문을 연다. 줄 번호 링크에 Enter를 누르면 해당 줄이, 제목 링크를 클릭하면 해당 절이 보이는지 확인한다. 바이너리 파일은 취소 후 다시 열어 승인한 경우에만 절대 경로가 전달되는지 검사한다. | 채팅 응답과 shell.openPath는 대역을 쓰고 마우스와 키 입력은 Electron으로 주입한다. 실제 기본 앱 실행은 별도다. |
| [긴 코드 응답](test/chat-stream.cjs) | JavaScript 코드 700줄 뒤에 문장을 추가한다. 수신 중에는 코드 원문과 복사 버튼을 확인하고, 완료 후에는 강조된 키워드 수와 원문을 대조한다. | 제공자 응답은 대역이다. |
| [터미널 출력](test/terminal-ui.cjs)과 [가속](test/live.cjs) | 색상과 한글이 섞인 5천 줄을 16KiB씩 주입해 마지막 행과 순서를 확인한다. 가속 장비에서는 FLOWMUX_TEST_VISIBLE=1 FLOWMUX_TEST_GPU=1로 탭 전환 전후의 WebGL 컨텍스트와 화면 갱신을 확인한다. | 표시 지연 비교에는 같은 GPU와 디스플레이 설정을 사용한다. |
| [기능 통합](test/features.cjs) | 잘못된 값 거부, 커서 점멸 주기, SGR·구형 마우스 보고, 단축키 충돌·해제·복수 지정·초기화, 스킬별 미리보기·설치·제거, 수정한 스킬의 상태 갱신·업데이트·백업, 진단과 Team 설정을 확인한다. | 채팅 권한·사용량은 대역을 쓴다. 실제 계정과 사용자 훅 신뢰는 바꾸지 않는다. |
| [글꼴](test/font-ui.cjs)과 [업데이트](test/updates-ui.cjs) | 설치된 글꼴 검색·선택·측정·초기화, 버전 확인·무시·오류·재시도와 설치·롤백 요청을 확인한다. | 글꼴 전용 PR 검사는 Linux에서 실행한다. 설치와 롤백은 대역이다. |

새 필드나 단축키를 추가할 때 목록 대조만 갱신하면 실제 효과는 빠질 수 있다. 기존 대상과 새 대상에 각각 적용되는 시점, 재실행과 초기화 후 상태를 확인한다. 결함 수정 시 같은 입력으로 수정 전 실패와 수정 후 통과를 남긴다.

## 같은 탭에서 에이전트 전환

위 빌드 후 임시 프로필에서 아래 검사를 실행한다. Linux에서는 각 명령의 node 앞에 xvfb-run -a를 붙인다. Unix에서 FLOWMUX_TEST_CLI에 같은 빌드의 flowmuxctl 절대 경로를 지정하면 CLI가 보고하는 에이전트와 마지막 질문도 대조한다.

```sh
FLOWMUX_TEST_CHAT_HOST=1 FLOWMUX_TEST_SWITCH=1 node test/run-ui.cjs
FLOWMUX_TEST_CHAT_RECOVERY=1 FLOWMUX_TEST_SWITCH=1 node test/reconnect.cjs
FLOWMUX_TEST_CHAT_HOST=1 FLOWMUX_TEST_CHAT_RECOVERY=1 FLOWMUX_TEST_SWITCH=1 node test/reconnect.cjs
```

- [전환 검사](test/agent-switch-ui.cjs)에서 Claude → Codex → Claude를 같은 탭과 폴더에서 실행한다. 선택 취소 후 초안과 이미지, 승인 대기 중 대기열 수정·취소, 수신자, 직전 답변 전달, 인증 실패와 연결 종료 후 복원, 재시작 후 발송 횟수, 확대 권한 취소와 중단 후 대기 상태를 확인한다.
- [비정상 종료 검사](test/reconnect-ui.cjs)에서 전환 도중 테스트 앱만 강제 종료한다. 채팅 호스트가 살아 있으면 기존 승인을 처리한다. 연결이 사라지면 이전 세션과 새 수신자 초안을 복원한다. 어느 경우에도 요청을 재전송하지 않는다. 별도 채팅 호스트는 Unix에서만 지원한다.
- 위 검사는 로컬 제공자 대역과 실제 Electron 창을 이용한다. [단위 검사](test/agent-switch.test.cjs)는 공유 용량, 권한 대응, 과거 세션의 독립성, 체크포인트와 비용 집계를 확인한다.

## Linux 채팅 메모리 격리

빌드 후 apps/desktop에서 별도 창과 임시 프로필로 [채팅 격리 검사](test/chat-isolation.cjs)를 실행한다.

```sh
FLOWMUX_TEST_CHAT_HOST=1 FLOWMUX_TEST_CHAT_ISOLATION=1 FLOWMUX_TEST_VISIBLE=1 xvfb-run -a node test/run-ui.cjs
```

GUI, 채팅 호스트, 두 채팅과 셸의 cgroup을 비교한다. 첫 채팅에서 `memory.high` 설정만 읽는다. 둘째 채팅에서 속도 제한이 없고 `memory.max`가 128 MiB인지 확인한 뒤에만 MCP 대역이 144 MiB 할당을 시도한다. 메모리 부족 안내, 설정 초기화 후 재연결, 두 채팅의 후속 응답과 셸 생존을 확인한다. 사용자 전체의 메모리 압력을 높일 수 있으므로 부하 검사와 `memory.high`를 결합하지 않는다. systemd 사용자 세션이나 cgroup v2가 없으면 대체 OOM 점수만 검사한다.

## 전체 기능 대조

검사 이름은 test 디렉터리의 파일 또는 FLOWMUX_TEST_ 환경 변수의 뒷부분이다. 운영체제별 실행 목록은 로컬 검사와 CI가 함께 쓰는 [scenarios.sh](test/scenarios.sh)를 따른다.

| 번호 | 기능 | 기존 검사에서 확인하는 동작 | 추가 검증이 필요한 범위 |
|---|---|---|---|
| 01–05 | 워크스페이스·분할·탭·창·종료 | live.cjs, CWD, MOVE, EXIT_DIALOG에서 이름과 경로, 이동 후 입력, 닫기 취소, 모두 닫은 뒤 빈 창에서 다시 열기. FEATURES에서 편집기와 Markdown 미리보기 위로 탭을 끌어 오른쪽·아래쪽 분할 표시와 이동 후 탭 ID를 확인한다. | 여러 모니터 간 이동 중 화면 복구, 저장 장치 장애 |
| 06–10 | 메뉴·겹침·배율·접근성·화면 | MENU_REFERENCE, COMPOSITE, FULLSCREEN, PARITY에서 메뉴 항목, 페이지 위 입력, 화면 복귀와 좁은 창 | 혼합 DPI, 화면 읽기 도구의 낭독 순서와 전체 키보드 탐색 |
| 11–14 | 셸·PTY·백그라운드·재접속 | CWD, COMPOSITION, TERMINAL, BACKGROUND, reconnect.cjs에서 경로, 입력 대상, PID와 오프라인 명령 결과 | 실사용 셸 초기화 스크립트, 절전과 OS 재시작 |
| 15–16 | 출력과 세션 복원 | CUT_TAIL, HOST_LOSS, CHAT_RECOVERY, run-native.cjs --restore에서 잘린 기록과 복구, 대역 에이전트 재개 | 장시간 TUI의 화면 복원과 실제 제공자 연결 단절 |
| 17–20 | CLI·SSH·성능·Agent Host | chat-cli-ui.cjs, ssh-ports-ui.cjs, memory.py와 memory.ps1, 별도 GTK 인계 검사에서 명령 결과·포트·프로세스 메모리와 세션 인계 | [CLI 차이](cli-comparison.csv), 원격 인증·절전, GPU 장비별 지연과 전력 |
| 21–25 | 채팅·대기열·첨부·Session Flow·모델 | FEATURES, WORK, REWIND, ACP에서 응답 표시, 대기열 변경, 이미지 복원, 분기·계획과 모델 선택 | 실제 모델 응답·요금·원격 장애, 제공자별 파일 되돌리기 |
| 26–30 | 훅·사용량·AgentOffice·명령·Team | run-native.cjs, LIMITS, OFFICE, SIDE, TEAM에서 대역 이벤트 귀속, 한도 재개, 표시 상태와 배정·취소 | 실제 계정 비용, 다중 제공자의 동시 승인과 장시간 작업 |
| 31, 34–37 | 브라우저·대화상자·파일·제어·권한 | BROWSER, DIALOG, RETURN, UNLOAD, SITE_TOOLS, webdriver-ui.cjs에서 로컬 페이지 탐색, 복귀, 다운로드, 참조 만료와 탭 격리 | 실서비스 로그인, OS 파일 선택기와 미디어 권한 |
| 32–33, 38–40 | 편집기·파일·Git·리뷰 | FEATURES, FILES, NAVIGATION, GITHUB에서 저장 충돌·복구, 취소, Ctrl+Alt+F로 연 파일 패널의 드래그·방향키 폭 조절과 다시 열 때 폭 복원, 파일 끌어놓기, 작업 트리, 리뷰 댓글과 오프라인 상태 | OS 휴지통, 대규모 저장소, 인증된 GitHub 상태 전환 |
| 41–44 | 설정·테마·글꼴·단축키 | 위의 설정 및 입력 검사 | 물리 입력 장치와 OS별 글꼴 대체 |
| 45–46 | 알림·클립보드·IME | PARITY, notification-bus.py, COMPOSITION에서 강조 위치, 격리한 Linux 알림 클릭과 Chromium 조합 이벤트 | OS 배너 권한, 실제 클립보드, 한영 전환과 후보 선택 |
| 47–48 | 스킬·자동 승인 | FEATURES, AUTO_ALLOW, ACP에서 임시 설치와 대역 제공자 승인 경계를 확인한다. Linux OPTIONS에서 기존 탭, 새 탭, 재시작 후 [agy 대역](test/agy.cjs)이 요청당 `1`만 한 번 받고 초기화 후에는 입력을 받지 않는지 검사한다. 초안 복귀 직후 겹친 `1`과 Enter는 차단되고 300ms 뒤에는 정상 전달돼야 한다. | AUTO_ALLOW는 별도 실행한다. 실제 agy에서는 격리한 폴더에서 일회성 승인만 있는 메뉴와 영구 허용도 있는 메뉴로 파일 작업 결과를 확인한다. 좁은 분할창에서 동일 명령과 MCP 호출을 연속 요청해 실행 횟수를 비교한다. 한글 조합 중에 승인 후 초안과 커서 위치가 유지되는지, 일반 질문과 정책으로 차단된 작업에 입력이 없는지 확인한다. |
| 49–50 | 설치·업데이트·GTK 이관 | UPDATES, import-gtk.cjs, import-large.cjs와 패키지 검사에서 오류 처리, 임시 복사본과 첨부 복원. USER_COPY는 대역 설치기로 알림의 다운로드 진행률과 재시작 안내를, user-copy.test.cjs는 시험용 deb로 서명 확인과 종료 시 교체를, deb-update.test.cjs는 관리자 도우미가 서명된 패키지만 받는지를 확인한다. 패키지 CI는 deb-update.sh로 이전 deb를 pkexec를 거쳐 올리고, mac-update.cjs로 실제 DMG를 교체하며, Windows 설치판을 앱이 켜진 채 업데이트한다 | 배포 서명, Ubuntu 암호 창, 실제 Mac의 앱 관리 권한, 이전 버전 복귀 |

## 실행 시점

- PR에서는 세 OS에서 일반 회귀 검사를 실행한다. 검사하지 않은 일반·테마 입력이나 편집 가능한 단축키가 생기면 목록 대조에서 실패한다.
- 메모리 측정은 릴리스 태그에서 Linux와 Windows로 실행하며, 실패하면 게시하지 않는다. Team과 재접속을 2시간 유지하는 검사는 예약하지 않고 recovery 또는 extended로 직접 실행한다.
- 태그 게시 단계는 세 OS 회귀 검사와 패키지 서명 검사를 모두 요구한다. 실제 설치본은 [릴리스 체크리스트](../../docs/desktop-release.md)를 따른다.
