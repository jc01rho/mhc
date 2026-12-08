# omo v5.1.90..v5.1.101 메모리 동기화 이식

원본 두 태그의 `packages/memory-core` 변경 중 genesis, item, recovery, space와 요청 헤더 감사 테스트를 대조했다. 판정은 해당 원본 파일의 변경에 한정하며, 태그 이전부터 존재한 다른 미이식 기능 전체를 완료했다는 뜻은 아니다.

| 원본 TypeScript 파일 | 판정 및 Rust 대응 |
| --- | --- |
| `src/sync/genesis/phrase-gate.ts` | 기존 `crates/omo/memory-core/src/sync/genesis/phrase_gate.rs`의 시간 제한은 조회 future를 종료할 때 드롭한다. 원본의 차단 장치 목록은 Rust 계정 상태 API에 없어 별도 연결이 필요하다. |
| `src/sync/genesis/phrase-gate.test.ts` | `crates/omo/memory-core/src/sync/genesis/phrase_gate.rs` 테스트에서 정상 완료와 시간 초과의 future 해제를 확인한다. |
| `src/sync/item/line-update.ts` | 원본의 이번 변경은 복잡도 설명이다. 선행 줄 단위 갱신은 별도 [PR #168](https://github.com/jc01rho/mhc/pull/168)의 `crates/omo/memory-core/src/sync/item/line_update.rs`와 `capture.rs`, `field_delta.rs`, `three_way.rs`, `transplant.rs`에 이식 중이다. PR은 아직 열려 있다. |
| `src/sync/item/line-update.test.ts` | 별도 PR #168의 `crates/omo/memory-core/src/sync/item/line_update_tests.rs`와 `line_update_capture_tests.rs`에 2,000/2,001줄 경계, 두 장치 병합, 유니코드와 줄바꿈 없는 본문 테스트가 있다. CI와 병합은 확인 전이다. 담당자 보고상 원본의 200회 시드 속성 검사와 구버전 3조합 행렬은 미이식이다. |
| `src/sync/item/machine-id.ts` | `crates/omo/memory-core/src/sync/item/machine_id.rs`에서 Windows 시스템 레지스트리 명령을 절대 SystemRoot 아래에서만 찾고 상대 경로를 거부한다. 같은 파일에 경로 경계 테스트를 뒀다. |
| `src/sync/recovery/membership.ts` | `crates/omo/memory-core/src/sync/recovery/membership.rs`에서 핀 기준 회원 조회, 복구 수단 상태, 키 목록 단일 조회를 구현했다. 기존 회원은 `recover.rs`에서 재복구를 거부하며 자신의 홀드된 복구는 재개한다. |
| `src/sync/recovery/ports.ts` | `crates/omo/memory-core/src/sync/recovery/ports.rs`에 `unavailable`, `rp-mismatch`, `too-many-attempts` 거부를 추가하고 `recovery_guard_tests.rs`에서 직렬화 형식을 확인한다. |
| `src/sync/recovery/recover-membership.test.ts` | `crates/omo/memory-core/src/sync/recovery/membership_tests.rs`와 `recovery_guard_tests.rs`에서 회원·미회원·읽기 실패·핀 오류·키 목록 조회 횟수와 재복구 경계를 확인한다. |
| `src/sync/recovery/recover.ts` | `crates/omo/memory-core/src/sync/recovery/recover.rs`에서 시작과 완료의 자격증명이 다르면 홀드 기록과 가입 전에 거부한다. `recovery_guard_tests.rs`가 실제 브리지 결과를 변형해 확인한다. |
| `src/sync/space/space.ts` | `crates/omo/memory-core/src/sync/space/space.rs`에 `repo_has_commit`을 추가하고 `run_git`을 공용 동기 Git 실행기로 옮겼으며 `--git-dir=.git`으로 부모 저장소 탐색을 막는다. `git_resolution_tests.rs`의 `commit_detection_does_not_search_a_parent_repository`가 실제 저장소로 확인한다. 원본이 `spawnGitSync`로 얻는 Windows 절대 실행과 상속된 `GIT_*` 환경 정화는 `git/exec.rs` 공용 실행기 소유이며 이 범위 이전부터의 미이식이라 별도 작업에서 처리한다. |
| `src/sync/sync-request-headers.audit.test.ts` | 부분 미이식. 원본의 보안 계약은 모든 sync 요청이 인증, 서비스 버전, capability 헤더를 함께 보내도록 여러 클라이언트와 account-core를 정적 감사하는 것이다. Rust에는 같은 감사기가 없고 해당 클라이언트는 이 작업의 수정 경계 밖이다. 기존 `sync/engine/adapters/http_transport_tests.rs`는 엔진의 실제 전송 헤더를 검사하지만 전체 정적 감사의 대체 증거는 아니다. 계정 담당 확인상 원본 account-core의 HTTP 클라이언트 7개는 Rust에 아직 없어 해당 요청 검증 증거도 없다. memory-core의 계정 HTTP 요청 검증은 담당자와 별도로 조율한다. |

## 남은 연결과 검증

- 복구 상태를 사용자에게 노출하려면 담당 경계 밖 엔진 또는 설정 화면에서 `recovery::membership::read_recovery_status`를 호출하고 실제 계정 HTTP 전송을 연결해야 한다. `RecoveryTransport`의 일괄 `Send + Sync` 강제를 제거해 기존 `Rc` 기반 클라이언트를 구현체로 허용했다. 이 변경으로 `dyn RecoveryTransport`의 기존 자동 스레드 안전 보장은 약해지며 외부 git/path 소비자와 제품 연결은 아직 검증하지 않았다.
- 제네시스 차단 장치 목록은 계정 담당이 `account::http`에 공용 타입과 디코더를 추가한 뒤 제네시스에서 재사용하는 순서로 조율 중이다. 전체 클라이언트 헤더 감사는 별도 작업이 필요하다.
- 공용 Git 실행기와 줄 단위 갱신의 병합, 이 변경의 GitHub Actions 및 최종 검토 결과는 확인 전이다.
