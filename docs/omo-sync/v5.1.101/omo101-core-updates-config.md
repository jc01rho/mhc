# omo v5.1.90..v5.1.101 설정 코어 변경 원장

비교 대상은 `51654f5f7f2b1423634463eda90f451108337397` (`v5.1.90`)과
`f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e` (`v5.1.101`)의
`packages/omo-config-core`이다. 아래 경로는 해당 패키지 상대 경로이며,
러스트 경로는 저장소 루트 기준이다.

| 업스트림 변경 파일 | 판정 | 대응 경로 또는 적용 불필요 이유 |
|---|---|---|
| `package.json` | n/a | 진단 타입의 npm 서브경로 내보내기만 추가한다. 러스트 크레이트에는 npm 패키지 내보내기가 없다. |
| `src/loader/index.ts` | ported | `crates/omo/omo-config-core/src/loader/mod.rs`가 텔레메트리 스위치를 공개한다. |
| `src/loader/report-kinds.ts` | n/a | 타입 전용 파일 분리다. 진단 종류와 범위 문자열은 이미 `crates/omo/omo-config-core/src/loader/types.rs`에 공개되어 있다. |
| `src/loader/telemetry-switch-docs.test.ts` | n/a | 테스트 대상인 `docs/legal/privacy-policy.md`와 `docs/guide/telemetry.md`가 이 저장소에 없다. 실제 홈 설정 파일의 스위치 동작은 `crates/omo/omo-config-core/tests/telemetry_switch.rs`에서 검증한다. |
| `src/loader/telemetry-switch.test.ts` | ported | `crates/omo/omo-config-core/tests/telemetry_switch.rs`와 `tests/loader.rs`가 JSONC 우선순위, JSON 대체, 프로필, 오류, 읽기 실패를 다룬다. |
| `src/loader/telemetry-switch.ts` | ported | `crates/omo/omo-config-core/src/loader/telemetry_switch.rs`가 사용자 홈 루트의 명시적 `false`만 읽는다. |
| `src/loader/types.ts` | n/a | 타입 선언을 재내보내는 TS 전용 변경이다. 기존 러스트 진단·범위 상수는 `crates/omo/omo-config-core/src/loader/types.rs`에 남아 있다. |
| `src/migration/journal.ts` | test-only | 이 PR은 러스트 소스를 바꾸지 않고 `crates/omo/omo-config-core/tests/migration.rs`에 회귀 사례만 추가한다. 기존 `src/migration/journal.rs`는 손상된 저널에 입력값 없는 트랜잭션 오류를 반환하고 파일 읽기 오류를 전파한다. 러스트 저널 파서는 엄격한 JSON 대신 JSONC를 허용하는데, 이 저널은 이 도구만 쓰는 내부 상태 파일이라 관대한 파싱이 사용자에게 노출되는 계약이 아니다. |
| `src/migration/merge-commit.test.ts` | ported | `crates/omo/omo-config-core/tests/migration.rs`가 충돌 키와 유지된 값, 진단의 비밀값 비노출을 검증한다. |
| `src/migration/merge.ts` | ported | `crates/omo/omo-config-core/src/migration/merge.rs`는 충돌 진단에 설정값 대신 경로만 기록한다. |
| `src/schema/config.ts` | ported | `crates/omo/omo-config-core/src/schema/config.rs`의 루트, 레이어, 프로필, 타입 지정 하네스에 알림 설정을 추가했다. |
| `src/schema/github-cli-reminder.ts` | ported | `crates/omo/omo-config-core/src/schema/github_cli_reminder.rs`의 엄격한 스키마와 기본 활성화 판정, `tests/schema_5101.rs`가 대응한다. |
| `src/schema/index.ts` | ported | `crates/omo/omo-config-core/src/schema/mod.rs`가 알림 스키마와 판정 함수를 공개한다. |
| `src/schema/telemetry.ts` | ported | `crates/omo/omo-config-core/src/schema/telemetry.rs`의 `telemetry.enabled` 지원 목록을 native, opencode, codex로 확장했다. 기존 포크의 기본 비활성화 정책은 유지한다. |

## 범위 밖 연동

- 텔레메트리 수집 경로가 새 사용자 홈 스위치 API를 별도로 확인해야
  프로필이나 프로젝트 설정이 루트의 `false`를 되돌리지 못한다. 소비자
  크레이트는 이 작업의 수정 범위 밖이며 상위 트랙에 연동을 요청했다.
  **이 PR 단독으로는 스위치가 동작하지 않는다**: `is_telemetry_switched_off_in_user_config`와
  `is_github_cli_reminder_enabled`는 공개 API로만 추가되고, 워크스페이스에
  아직 소비자가 없다.
- 스위치는 파일을 읽지 못하거나 파싱에 실패해도 `false`(스위치 미설정)를
  반환한다. 업스트림과 같은 정책이지만, 사용자가 옵트아웃 파일의 쉼표 하나를
  잘못 넣으면 텔레메트리가 조용히 다시 켜진다. 해석 실패를 사용자에게
  알리는 일은 로더 진단·소비 트랙에 넘긴다.
- 배포에 포함되는 `assets/omo.schema.json`은 새 알림 설정을 반영해 재생성했다.
  `tests/schema_json.rs`의 바이트 동일성 검증이 이 자산이 v5.1.53-79 이식
  이후 드리프트 상태였음을 잡았다. 드리프트 항목 전체는 다음과 같다:
  `session_wake`, `device_service`, 하네스 `cloud` 블록,
  `computer.showCursor`/`run_sandbox`/`intervention`/`macos_key_priming`/`trace`,
  `parent_model_fallback`, `allow_edits`, `models_distribution` 누락,
  `operator_alerts` 임계값 제약(`minimum:1, maximum:2^53-1` → `exclusiveMinimum:0`),
  `keyword_detector` 하위 객체의 `additionalProperties: false` → `true`.
  마지막 항목은 검증 완화처럼 보이지만 업스트림
  `packages/omo-config-core/src/schema/keyword-detector.ts`의 zod 객체가
  `.strict()` 없이 기본 strip이므로 자산이 업스트림과 같아진 것이다.
  `computer.showCursor`의 camelCase도 업스트림 `src/schema/computer.ts`와 같다.
  이 자산 검증은 생성물을 `target/`에 두고 첫 불일치 줄만 보고한다.
