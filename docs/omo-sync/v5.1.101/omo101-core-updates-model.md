# omo v5.1.101 model-core 변경 대조

비교 범위는 `v5.1.90..v5.1.101`의 `packages/model-core` 변경 파일 13개다. 아래 Rust 경로는 저장소 루트 기준이다.

| 원본 변경 파일 (`packages/model-core/` 아래) | 판정과 Rust 경로 |
|---|---|
| `src/index.ts` | ported: `crates/omo/model-core/src/lib.rs`에서 모델 계열 선택 함수를 공개한다. |
| `src/model-capabilities-registry-source.test.ts` | ported: `crates/omo/model-core/tests/parity/model_capabilities_registry_source.rs`에서 registry 우선순위, 미지 모델과 snapshot 후퇴를 검사한다. |
| `src/model-capabilities-snapshot-merge.test.ts` | ported: `crates/omo/model-core/tests/parity/model_capabilities_snapshot_merge.rs`에서 항목 유지·교체·추가와 변경 목록을 검사한다. |
| `src/model-capabilities-snapshot-merge.ts` | ported: `crates/omo/model-core/src/model_capabilities_snapshot_merge.rs`가 snapshot 병합과 변경 목록을 반환한다. |
| `src/model-capabilities/get-model-capabilities.ts` | ported: `crates/omo/model-core/src/model_capabilities/get_model_capabilities.rs`가 context 한도와 registry 사실을 반영한다. |
| `src/model-capabilities/index.ts` | ported: `crates/omo/model-core/src/model_capabilities/mod.rs`와 `crates/omo/model-core/src/lib.rs`가 관련 타입을 공개한다. |
| `src/model-capabilities/registry-model-source.ts` | ported: `crates/omo/model-core/src/model_capabilities/registry_model_source.rs`가 각 registry 필드와 진단 출처를 우선 적용한다. 빈 thinking 목록은 기존 variants를 지운다. 소비자 연결: memory-core 트랙. |
| `src/model-capabilities/types.ts` | ported: `crates/omo/model-core/src/model_capabilities/types.rs`에 registry 입력, context 한도와 출처 타입을 추가한다. |
| `src/model-error-classifier.test.ts` | ported: `crates/omo/model-core/tests/parity/model_error_classifier.rs`에서 일반 API 오류의 인증 실패와 중단 오류 우선순위를 검사한다. |
| `src/model-error-classifier.ts` | ported: `crates/omo/model-core/src/model_error_classifier.rs`가 인증 실패와 만료된 OAuth 세션을 fallback 대상으로 분류한다. 단순 401은 그대로 제외한다. |
| `src/model-family-matchers.ts` | ported: `crates/omo/model-core/src/model_family_matchers.rs`가 제공자별 최신 GA 계열과 고정 모델의 기존 매칭을 처리한다. |
| `src/model-resolution-pipeline.ts` | ported: `crates/omo/model-core/src/model_resolution_pipeline.rs`가 fallback 단계에서 계열 선택을 사용한다. |
| `src/runtime-family-matchers.test.ts` | ported: `crates/omo/model-core/tests/parity/runtime_family_matchers.rs`가 최신 모델, 미리보기 제외, 구버전, 오프라인과 사용자 지정 모델을 검사한다. |

## 별도 트랙 경계

- registry 소비자 연결은 memory-core 트랙에서 담당한다. 이 크레이트는 `RegistryModelFacts`와 `GetModelCapabilitiesInput.registry_model`을 제공한다.
- delegate-core의 기본 모델 및 fallback 계열 선택과 사용자 고정 체인의 `literalRungs` 처리는 별도 이식 범위다. model-core는 이 연결에 필요한 계열 선택 함수를 공개한다.
- 상류 `script/build-model-capabilities.ts`의 실제 갱신 실행과 쓰기 생략은 이번 13개 model-core 파일 밖이다. Rust 병합 API는 제공하지만 기존 Rust 갱신 작성기는 없으며, 소비자 실행기의 이식 여부와 담당은 상위 트랙에서 별도 판단해야 한다.
- 추가 ID의 `localeCompare` 순서는 기존 저장소에서 사용하는 ICU 기본 collation으로 구현한다. 상류는 JavaScript 실행 환경의 기본 로캘을 쓰므로, 기본 로캘이 다른 환경의 비ASCII 정렬까지 동일한지는 확인하지 못했다. `changed`와 `keptWithoutUpstream`은 상류 기본 문자열 정렬에 맞춰 UTF-16 순서로 정렬한다.
- 상위 트랙의 예외 승인에 따라 `Cargo.lock`의 `maho-model-core` 의존 목록에 기존 `icu_collator` 항목만 추가한다.
- 항목 변경 여부는 Rust 구조체의 값으로 비교하므로 JavaScript 객체의 속성 순서 차이는 구별하지 않는다. `constructor`와 `toString`도 프로토타입 속성이 아닌 일반 모델 ID로 보존한다.
