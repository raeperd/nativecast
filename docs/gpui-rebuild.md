# GPUI와 Lua로 다시 만든 앱

Native SDK 앱과 Bun 호스트를 Rust 프로세스 하나로 다시 만들었어요. UI는 GPUI 0.2.2이고, 확장은 앱 안의 Lua 5.4(`mlua`)에서 돌아요. 확장 작성법은 [extensions.md](extensions.md)에 있어요. Native SDK PoC 기록은 [poc-findings.md](poc-findings.md)에 있어요.

환경: macOS 26, Apple silicon, Rust 1.100.1.

## 구조

| 파일 | 맡은 일 |
| --- | --- |
| `app/src/main.rs` | 창, 결과 목록, 단축키, 메뉴 막대, 시험용 stdin 명령 |
| `app/src/input.rs` | 입력 필드와 한글 조합 |
| `app/src/extensions.rs` | 검색 조율, Lua 확장 로드와 재로드, 취소 |
| `app/src/apps.rs` | 앱 목록, 이름 점수, 사용 기록 |
| `app/src/icon.rs` | 앱 아이콘 |

검색 한 번은 이렇게 흘러가요.

1. 입력이 바뀌면 `Engine::search`가 검색 번호(`seq`)를 올리고 검색 스레드를 띄워요.
2. 검색 스레드가 `query` 훅을 이름 순서로 거쳐 검색어를 바꾸고, 첫 단어가 keyword인지 봐요.
3. 앱 결과를 먼저 보내고, 대상 확장마다 그 확장의 스레드에 검색을 맡겨요.
4. 결과는 확장이 답하는 대로 UI에 도착해요. UI는 현재 번호가 아닌 결과를 버려요.

## PoC에서 그대로인 것

- 640×420 제목 표시줄 없는 창, 메뉴 막대의 `NC`(Show/Hide, Quit), Control+Option+Space, 방향키 선택, Enter 실행(`url` 열기, `copy` 복사, 앱 실행), Esc 숨기기예요.
- 앱 검색 폴더, 이름 점수(100/80/60/50/40/20), 사용 보너스(열 때마다 10, 최대 30, 10일 반감기), 앱 결과 최대 8개, `~/.nativecast/usage.json` 형식이에요.
- 창을 열면 빈 검색으로 시작해서 자주 연 앱을 보여 줘요.
- keyword, `query` 훅, 저장하면 재로드하는 동작이에요.

## 바뀐 것

- **확장 언어:** TypeScript에서 Lua로 바꿨어요. Bun 호스트, loopback HTTP 프로토콜, 토큰, Worker가 모두 없어졌어요. `.app`은 약 92MB에서 12MB로, DMG는 약 45MB에서 5.3MB로 줄었어요.
- **확장 API:** `registerSource`와 `on("query")` 대신, 파일이 `keyword`, `search`, `query`를 가진 표를 돌려줘요. 확장 하나에 소스는 하나예요. HTTP, JSON, URL 인코딩, `sleep`은 앱이 `nativecast` 전역으로 줘요. npm 패키지는 쓸 수 없고, 폴더 안의 Lua 모듈은 `require`로 읽어요.
- **취소:** 검색마다 번호를 매기고, 확장 스레드가 이 번호를 봐요. 오래된 검색은 시작 전이면 건너뛰어요. 실행 중이면 `ctx.cancelled()`와 `nativecast.sleep`이 알려 주고, 1000 명령마다 도는 Lua 훅이 실행을 멈춰요. 그래서 무한 루프도 다음 입력에서 멈춰요. 취소로 생긴 오류는 표시하지 않아요.
- **창:** GPUI의 `WindowKind::PopUp`이에요. macOS에서 `.nonactivatingPanel` `NSPanel`이라서 앞 앱이 바뀌지 않은 채 런처가 키보드를 받아요. 닫으면 키보드가 원래 앱으로 돌아가요.
- **단축키:** 앱이 `global-hotkey`로 직접 등록해요. PoC의 Carbon 헬퍼는 `RunApplicationEventLoop`에서 실제 키 이벤트를 받지 못했어요.
- **아이콘:** 앱 아이콘은 `NSWorkspace iconForFile:`로 메인 스레드 밖에서 읽고 경로별로 한 번만 만들어요. 확장 결과는 `icon`에 이미지 파일을 적을 수 있어요.
- **한글:** CoreText 대체 글꼴로 그려서 Noto Sans KR을 내려받지 않아요. 입력 필드는 GPUI 예제 `examples/input.rs`를 옮겼고, 조합 중인 글자에 밑줄이 그어져요.
- **줄인 것:** 결과 50개 제한은 없앴어요. 목록이 보이는 행만 그려서 필요 없어요. 시간 제한은 로드, 검색, 훅 모두 5초 하나예요. 입력 필드는 커서 하나만 있고 선택, Home/End, Cmd+A, 복사와 잘라내기는 없어요. 글자 입력, Backspace, 좌우 이동, 붙여넣기, 한글 조합은 돼요.
- **빌드:** Metal 셰이더는 `runtime_shaders` 기능으로 실행 시 컴파일해요. 전체 Xcode의 `metal` 컴파일러 없이 빌드하기 위해서예요.
- **재로드:** 감시 스레드 하나가 50ms 동안 조용해지면 바뀐 확장을 하나씩 다시 로드해요. 겹친 재로드가 삭제 뒤에 확장을 되살리는 경쟁을 TypeScript 호스트 때 만났어서, 처음부터 순서대로 처리해요.

## 시험

`app/tests/e2e.rs`의 22개 시험은 실제 앱, 실제 확장 파일, 실제 시스템 앱으로 돌아가요. 시험마다 자기 폴더에서 앱을 새로 띄우고, 한 번에 하나씩 돌아요. 5회 연속 모두 통과했고 한 번에 약 12초예요. 앱은 `NATIVECAST_CONTROL`이 있을 때 stdin 명령(`type`, `compose`, `commit`, `next`, `enter`, `toggle`, `snapshot`)을 받아요. 명령은 키와 메뉴가 부르는 같은 코드를 불러요.

시험 밖에서 확인한 것이에요.

- System Events로 보낸 실제 키(Control+Option+Space, 글자, 방향키, Backspace, Esc)가 창을 열고, 검색하고, 선택하고, 닫았어요. 앞 앱은 계속 그대로였어요. 이 확인은 TypeScript 호스트 때 했고, 창 코드는 그 뒤 바뀌지 않았어요.
- 실제 마우스 클릭으로 메뉴 막대 `NC`의 Show, Hide, Quit이 동작했어요.
- 예제 `stock` 확장이 실제 네이버 증권 API로 결과를 냈어요.

확인하지 못한 것이에요.

- 실제 한글 입력기 입력이에요. 조합 경로는 `compose`와 `commit` 명령으로만 확인했어요. `scripts/verify-hotkey-focus.sh`를 사람이 돌려야 해요.
- `CGEventPost`로 HID 위치에 보낸 키는 어느 앱에도 도착하지 않았어요. 그래서 수동 확인 스크립트의 `--post`는 System Events를 써요.
- 다른 Space와 전체 화면 앱 위에서 띄우는 경우예요.
