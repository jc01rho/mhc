# omo v5.1.90 → v5.1.101: memory-core 계정·암호화 대조

원본은 `51654f5f7f2b1423634463eda90f451108337397`과
`f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e`의 차이다.
아래 원본 경로는 `packages/memory-core/src/sync/` 기준이고 Rust 경로는
`crates/omo/memory-core/src/sync/` 기준이다.
`구현`은 코드와 테스트 작성 여부이며 CI 통과나 실제 사용자 경로의 연결을 뜻하지 않는다.
`부분`과 `미이식`은 후속 작업이 필요한 항목이다.

| 원본 변경 파일 | Rust 대응 및 판정 |
| --- | --- |
| `account/account-chain.ts` | 구현: `account/account_chain.rs`에 보류 사유, 불일치 재시도 간격, 시각 주입을 추가했다. |
| `account/account-chain.test.ts` | 구현: `account/account_chain_tests.rs`, `account/account_engine_tests.rs`, `account/tests.rs`에서 공백과 불일치 구분, 재시도 간격 및 상한, 변경된 응답, 읽을 수 없는 행과 실제 엔진이 `server_inconsistent`로 멈추는 사례를 검증한다. |
| `account/account-ports-runtime.ts` | 미이식: 복구 거절 코드 재수출은 담당 밖 `recovery/ports.rs`와 데스크톱 복구 브리지에 의존한다. 현 Rust 열거형에는 `unavailable`, `rp-mismatch`, `too-many-attempts`가 없다. |
| `account/batch-bound.test.ts` | 부분: `crypto/build.rs`의 테스트가 실제 프레이밍과 UTF-8 크기 계산을 비교하고 `account/batch_bound_tests.rs`가 실 봉인기·복호화 수신기의 정확한 한도와 초과 거절을 검사한다. 담당 밖 `engine/batches.rs`의 기존 분할은 키와 프레임을 누락한다. 예를 들어 본문 8,190바이트·키 40바이트인 1,024개 항목은 추정 8,386,560바이트지만 실제 프레임은 8,451,072바이트로 8 MiB를 넘는다. 이는 코드와 산술 대조이며 실제 엔진 실행 검증은 아니다. |
| `account/cross-os-names.test.ts` | 미이식: 양쪽 기기의 NFD→NFC 파일 전송과 대소문자 구별 시나리오에 해당하는 두 기기 전체 경로 테스트가 없다. `item/key.rs`의 정규화만으로 파일 보존 동작을 입증할 수 없다. |
| `account/device-switch.ts` | 구현: `account/device_switch.rs`가 서비스 기기 ID를 마커에 저장하고 빈 구버전 마커를 보존한다. 기존 두 인자 함수는 외부 소비자의 호환을 위해 유지한다. |
| `account/device-switch.test.ts` | 구현: `account/device_switch_tests.rs`가 동일·새 서비스 기기, 구버전 빈 마커, 세션 진입 시의 마커 판정을 검증한다. 실제 제품 세션·상태 소비자는 별도 연결이 필요하다. |
| `account/enable-switches.test.ts` | 구현: `account/device_switch_tests.rs`의 마커 쓰기 실패 후 재시도 테스트가 서비스와 로컬 상태의 수렴을 검증한다. |
| `account/engine-roundtrip.test.ts` | 부분: 원본 변경은 두 기기 공통 픽스처로 옮긴 것이다. `account/tests.rs`에는 실 봉인·검증 왕복이 있으나 원본과 같은 두 기기 전체 왕복은 아직 없다. |
| `account/genesis-replication.test.ts` | n/a: 기존 TypeScript 세션 픽스처에 서비스 기기 ID를 추가한 변경이다. Rust 세션 옵션과 계정 세션 테스트에서 해당 필드를 다룬다. |
| `account/memory-sync-dod.test.ts` | 부분: `account/account_engine_tests.rs`가 실제 엔진이 거절된 항목에서 멈추는 사례를 검증한다. 이벤트로 깨워 두 기기가 가상 시간 5초 이내에 적용하는 전체 시나리오는 미이식이다. |
| `account/pairing-flows.test.ts` | n/a: 두 TypeScript 세션 픽스처에 서비스 기기 ID를 추가한 변경이다. Rust의 기존 페어링 테스트는 `account/pairing_flows_tests.rs`에 있다. |
| `account/sealer.ts` | 부분: `account/sealer.rs`가 프레임 크기와 8 MiB 제한을 제공한다. 엔진 포트 계약은 선행 PR #150이며 실제 배치 계획과 제품 세션 봉인기 연결은 별도 확인이 필요하다. Rust는 원래 digest를 base64url로 계산하므로 원본의 변환 헬퍼 추출은 n/a다. |
| `account/session-ports.test.ts` | n/a: TypeScript 세션 픽스처의 필수 서비스 기기 ID 추가다. Rust의 해당 옵션은 `account/session.rs`에 추가했다. |
| `account/session-write-hold.test.ts` | n/a: TypeScript 세션 픽스처의 필수 서비스 기기 ID 추가다. 복구 후 쓰기 보류의 전체 경로는 이 변경만으로 검증하지 않았다. |
| `account/session.test.ts` | 부분: TypeScript 픽스처 두 곳의 서비스 기기 ID 추가에 대응해 `account/tests.rs` 및 `account/device_switch_tests.rs`에서 Rust 세션 옵션과 기기별 중단을 검증한다. |
| `account/session.ts` | 부분: `account/session.rs`가 서비스 기기 ID를 마커 확인에 전달하고 체인에 시각을 주입한다. 실제 제품 세션은 담당 밖 `components/maho-omo-memory/src/device_session/account_session.rs`의 별도 구현을 사용한다. |
| `account/signout-cycles.test.ts` | 미이식: 두 차례 재로그인과 이전 기기의 최신 epoch 키 접근 거부를 함께 검증하는 전체 시나리오가 없다. `account/freeze_settler_tests.rs`의 단일 회전 테스트만으로 대체할 수 없다. |
| `account/source-types.ts` | 미이식: 보호된 복구 창의 `phraseRecover`, `ceremonyIntent`, 세션 복구 브리지 타입은 담당 밖 데스크톱·복구 계층 연동이 필요하다. |
| `account/testing/chain-wire-server.test-support.ts` | 부분: TypeScript 전용 서버 픽스처다. Rust `account/http_tests.rs`는 실제 계정 GET·POST 요청과 인증·계약 버전·기능 헤더 누락 시 426을 검사한다. 다른 서비스 픽스처도 일부 사례를 제공하지만 동의 게이트와 복구 경로 전체를 재현하지 않는다. |
| `account/testing/genesis-enable.test-support.ts` | n/a: TypeScript 전용 픽스처에 확인 옵션을 전달한다. 마커 실패 후 재시도는 `account/device_switch_tests.rs`에서 별도 서비스 픽스처로 다룬다. |
| `account/testing/push-batch.test-support.ts` | n/a: TypeScript 테스트용 다중 항목 전송 헬퍼로 제품 코드가 아니다. 다중 항목 배치 계획의 미검증 범위는 `batch-bound.test.ts` 행에 기록했다. |
| `account/testing/revoke-world.test-support.ts` | n/a: TypeScript 테스트 픽스처의 서비스 기기 ID 추가다. 로그아웃 반복 시나리오의 미이식은 `signout-cycles.test.ts` 행에 기록했다. |
| `account/testing/two-members.test-support.ts` | n/a: TypeScript 테스트 전용 두 기기 픽스처다. 이 픽스처를 쓰는 전체 시나리오들의 미이식은 각 테스트 행에 기록했다. |
| `account/verifier.ts` | 부분: `account/verifier.rs`가 서버 불일치와 순서 누락을 구분한다. 새 거절 코드는 담당 밖 엔진 선행 PR #150에 의존한다. |
| `crypto/build.ts` | 구현: `crypto/build.rs`의 `framed_record_bytes`가 타입·공간 ID·길이 필드·UTF-8 키·본문의 크기를 계산하며 넘침은 포화한다. 원래 인코딩 형식은 변경하지 않았다. |
| `crypto/trust-pin-read.ts` | n/a: TypeScript 읽기 전용 재수출이다. Rust에서는 `memory_core::sync::crypto::trust_pin::{load_trust_anchor, PinLoad}`를 이미 공개하고 실제 상태 조회도 사용한다. 별도의 읽기 전용 Rust 모듈은 없으며 기존 `trust_pin` 모듈은 쓰기 API도 공개한다. |

| 추가로 배정된 원본 설정 파일 | Rust 대응 및 판정 |
| --- | --- |
| `packages/memory-core/package.json` | n/a: `./sync-trust-pin-read`는 JavaScript 패키지의 가져오기 경로다. Rust는 npm 내보내기 설정 대신 위 공개 모듈 경로를 사용하므로 이 설정을 복사하거나 TypeScript 파일을 수정하지 않는다. 별도 읽기 전용 모듈이 없는 차이는 위 행에 기록했다. |
| `packages/memory-core/src/sync/account/http.ts` | 부분: 추가 조율 범위로 `account/http.rs`가 정제한 `phrase_key_blockers`를 노출하고 `account/recovery_http.rs`가 스레드 안전한 복구 전송을 제공한다. `account/http_tests.rs`, `account/recovery_http_tests.rs`가 응답 정제·요청·오류를 검사한다. 실제 제품의 공유 HTTP 클라이언트와 토큰·종료 알림 연결은 별도 제품 작업이 필요하다. |

## 공유 경계

- 엔진 담당자와 `RefusalCode::ServerInconsistent`, `Sealer::limit_bytes`,
  `Sealer::record_bytes`를 조율했다. 독립 계정 PR의 CI는 엔진 PR #150을 기준 브랜치에 반영한 뒤 진행한다.
- 실제 제품 세션은 계정 크레이트와 별도의 체인·봉인기·검증기를 사용하며, 제품 상태 조회도 구형 마커 함수를 호출한다.
  `is_device_sync_off_for_device` 사용과 실제 체인·봉인기 연동은 담당 밖이므로 상위 작업에 전달했다.
- 복구 전송의 `AccountRecoveryHttp`는 공유 가능한 HTTP 클라이언트와 토큰 공급자를 받는다.
  실제 제품의 토큰 갱신·로그아웃 알림은 이 어댑터에 아직 연결되지 않았다.
- 새 `server_inconsistent` 거절이 저널의 `paused.code`에 기록된 뒤 구버전 `51ab111c6`을 실행하면,
  구버전에는 해당 열거형이 없고 저널 JSON 오류도 전파하므로 상태를 읽지 못할 위험이 있다.
  혼합 버전·다운그레이드 호환은 엔진 및 릴리스 소유 경계에 전달했으며 아직 실행 검증하지 않았다.
- 표의 미이식·부분 항목은 완료로 간주하지 않는다.
