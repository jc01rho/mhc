# 메모리 코어 반성 보관 영역 이식 판정

## 범위와 비교

omo `v5.1.90`과 `v5.1.101`의 담당 파일을 각 태그의 원본 내용으로 가져와
`git diff --no-index`로 비교했다. 이 문서는 저장소 전체의 비교 결과가 아니라
`reflection/reservation.ts`의 `deferPending` 변경과 그 선행 보관 계약을 다룬다.
`park.ts`, `park-file.ts` 및 아래 테스트 파일은 두 태그 사이에 내용 변경이 없지만
이전 보관 기능이 Rust에 없으므로 함께 검토했다.

## 파일별 판정

| 원본 파일 | Rust 대응 | 판정과 근거 |
| --- | --- | --- |
| `packages/memory-core/src/reflection/reservation.ts` | `crates/omo/memory-core/src/reflection/reservation.rs` | 부분 구현. 성공을 포함한 연기 완료는 활성 예약만 지우고 기존 보관 결과를 반환하는 `defer_completion`으로 구현했다. 기존 승격 억제 옵션은 정상 완료 처리를 유지한다. 기존 컴포넌트는 새 결과형과 연기 경로를 아직 사용하지 않아 전체 경로는 미완료다. |
| `packages/memory-core/src/reflection/park.ts` | `crates/omo/memory-core/src/reflection/park.rs` | 부분 구현. 실패 임계치, 수동 예외, 6시간 탐침과 상태 검증을 구현했다. 아래 날짜 파싱과 UTF-16 절단 차이가 남는다. |
| `packages/memory-core/src/reflection/park-file.ts` | `crates/omo/memory-core/src/reflection/park_file.rs` | 구현 및 원격 검증 대기. 손상된 상태 복구, 입출력 오류 전파, 비공개 원자적 기록, 성공 시 제거와 보관 전이를 포함한다. |
| `packages/memory-core/src/reflection/index.ts` | `crates/omo/memory-core/src/reflection/mod.rs` | 보관 모듈과 새 결과형을 공개한다. 기존 결과형의 외부 구조체 리터럴은 바꾸지 않았다. |
| `packages/memory-core/src/reflection/reservation-files.ts` | `crates/omo/memory-core/src/reflection/reservation.rs`, `park_file.rs` | 보관에 필요한 `park.json` 임시 파일 정리와 보관 파일의 원자적 기록만 포함한다. 다른 예약 파일의 임시 파일 정리와 기존 공통 기록 함수의 권한 차이는 이 할당 범위에서 이식했다고 주장하지 않는다. |
| `packages/memory-core/src/reflection/park.test.ts` | `crates/omo/memory-core/src/reflection/park_tests.rs`, `park_file_tests.rs` | 임계치, 수동 예외, 탐침, 기록 형식, 손상 상태와 실패 후 정리 사례를 옮겼다. 실행 결과는 원격 지속 통합에서 확인해야 한다. |
| `packages/memory-core/src/reflection/reservation-park.test.ts` | `crates/omo/memory-core/src/reflection/reservation_park_tests.rs`, `reservation_park_policy_tests.rs`, `reservation_park_edge_tests.rs`, `reservation_options_tests.rs`, `park_file_tests.rs` | 실제 파일 기반 예약 저장소에서 보관·연기·실패·대기 승격·동시 탐침과 기존 옵션 호환성을 검사한다. 실행 결과는 원격 지속 통합에서 확인해야 한다. |
| `packages/memory-core/src/reflection/reservation.test.ts` | `crates/omo/memory-core/src/reflection/reservation_tests.rs`, `reservation_park_tests.rs` | 두 태그 사이 변경 없음. 기존 테스트 파일은 상위 작업 소유라 수정하지 않았고 새 연기 회귀는 별도 파일에 추가했다. 기존 파일의 모든 사례를 이번 작업에서 재이식했다고 주장하지 않는다. |

## 남은 경계와 검증

- 기존 `ReservationResult`는 `run`이 필수이고 기존 `CompletionResult`에는 보관
  필드가 없다. 기존 직접 예약 메서드는 호환을 위해 보관 문을 적용하지 않는다.
  `dream_trigger_fire.rs`, `wiring_runtime.rs` 및 완료 처리의 실패 분류·알림은
  상위 작업에서 보관 인지 메서드에 연결해야 전체 동작이 완성된다.
- 원본은 저널 실패 집계에서 `parent_dirty`를 포함하고 모든 꿈 실행을 제외하지만,
  보관 집계에서는 `parent_dirty`를 제외하고 자동 꿈 실행은 포함한다. 서로 다른
  두 기준을 그대로 유지하며 회귀 테스트로 확인한다.
- 원본의 날짜 검사는 JavaScript `Date.parse`를 사용한다. Rust의 기존 시간 파서는
  ISO 계열을 대상으로 하므로 그 외에도 JavaScript가 수용하는 날짜 문자열은
  손상된 보관 상태로 처리될 수 있다.
- 원본의 상세 메시지 512 UTF-16 코드 단위 절단이 서로게이트 쌍 중간에 걸리면
  JavaScript는 단독 서로게이트를 보존한다. Rust 문자열은 이를 담을 수 없어
  현재 구현은 그 문자 전체를 제외한다.
- 원본과 같은 순서로 저널을 갱신한 뒤 보관 파일을 기록한다. 보관 기록이
  입출력 오류로 실패하면 활성 예약은 남고, 재시도 시 실패가 중복 집계될 수 있다.
- 로컬 cargo 빌드·검사·테스트·clippy는 실행하지 않는다. 형식 검사와 해당 PR
  머리 커밋의 GitHub Actions 결과가 확보되기 전까지 테스트 통과로 판정하지 않는다.
