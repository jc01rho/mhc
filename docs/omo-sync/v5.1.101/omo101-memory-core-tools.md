# omo v5.1.90..v5.1.101 메모리 도구 이식

원본 범위: `51654f5f7f2b1423634463eda90f451108337397` (`v5.1.90`)부터
`f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e` (`v5.1.101`)까지의
`packages/memory-core/src/tools/**` 변경이다. Rust 경로는 모두
`crates/omo/memory-core/src/tools/` 아래에 있다.

| 원본 파일 | 판정 | Rust 대응 또는 사유 |
|---|---|---|
| `claim-frontmatter.ts` | 대기 | `provenance` 키를 memfs 공용 모듈에서 가져와 다시 내보내는 단일 출처 변경이다. 공용 모듈 `memfs::frontmatter_keys`는 memfs 담당 PR이 만들며 아직 main에 없다. 병합 뒤 `claim_frontmatter.rs`가 그 상수를 `pub use`하는 후속 PR로 닫는다. |
| `commit-write.ts` | 이식 | `memory.rs`, `memory_apply_patch.rs`, `tool_errors.rs`: memory 도구의 무변경 성공과 훅 거절 분류 및 복구. |
| `index.ts` | 이식 | `mod.rs`: 관찰 버전 타입과 해시 함수를 공개한다. |
| `memory-apply-patch.ts` | 이식 | `memory_apply_patch.rs`: 잠금 안에서 패치 대상 버전을 검사한다. |
| `memory-cas.test.ts` | 이식 | `memory_cas_tests.rs`: 세 호출 경로에서 선행 커밋 뒤 충돌과 다른 파일 보존을 검증한다. |
| `memory-claim-receipts.test.ts` | 이식 | `claim_frontmatter_tests.rs`: 위조된 출처만 바꾸는 패치를 커밋 없는 성공으로 처리하고 원본을 보존한다. |
| `memory-stale-hook.test.ts` | 부분 | `memory_write_outcome_tests.rs`: 외부 훅 거절 시 복구와 후속 쓰기를 검증한다. 구형 omo 훅 마이그레이션은 소유 경계 밖인 `git`과 `memfs` 담당이다. |
| `memory-validation.test.ts` | 이식 | `memory_validation_tests.rs`, `memory_write_outcome_tests.rs`: 무변경 memory 편집과 빈 디렉터리 삭제는 성공하고 human-command의 거절은 유지한다. |
| `memory.ts` | 이식 | `memory.rs`, `observed_versions.rs`, `memory_cas_directory_tests.rs`, `memory_review_fix_tests.rs`, `memory_review_followup_tests.rs`: 관찰 버전 검사, 디렉터리 삭제와 이름 변경, 경로 별칭 확인, 중복 삽입 및 무변경 결과. |
| `observed-versions.ts` | 이식 | `observed_versions.rs`: SHA-256, 경로별 버전과 별칭, 패치와 디렉터리 삭제 검사. |
| `patch-apply.ts` | 이식 | `memory_apply_patch.rs`: memory 명령의 패치와 독립 패치가 같은 잠금 내부 사전 검사를 쓴다. |
| `tool-errors.ts` | 이식 | `tool_errors.rs`: 충돌의 경로와 예상·실제 버전, 커밋 훅 거절을 구분한다. |

## 연결과 남은 위험

- 관찰 버전은 모델이 작성하는 도구 인자가 아니라 신뢰된 읽기 측이
  `MemoryReadObservations`에 기록해 전달해야 한다. 현재 이 트랙의 소유 범위 밖인
  `crates/omo/components/maho-omo-memory` 읽기·도구 연결은 상위 트랙에 요청했다.
  그 연결이 없으면 기존 호출은 관찰하지 않은 파일처럼 동작한다.
- 구형 omo 훅의 마이그레이션은 `git`과 `memfs` 담당의 구현 및 통합 검증이 필요하다.
- Rust 테스트와 컴파일은 로컬에서 실행하지 않는다. PR의 GitHub Actions 결과가 검증 증거다.

## 원본보다 강한 부분

교차 리뷰 지적을 반영해 원본에 없는 검사를 더했다. 디렉터리 `rename`은 `delete`와 같이 내부 관찰 파일을 검사하고(memory 도구 경로는 `.md`로 정규화되므로 이 분기는 이름이 `.md`로 끝나는 디렉터리에서만 닿는다), `create` 대상과 `rename` 목적지도 관찰 버전을 확인한다. 단일 파일 편집은 관찰한 심볼릭 링크의 대상이 바뀔 때 같은 바이트라도 거절하고, 별칭으로 읽은 파일의 실제 대상을 직접 고칠 때도 관찰 버전을 찾는다. 저장소 밖을 가리키는 관찰 별칭이 있는 디렉터리는 삭제·이동하지 않는다. 독립 `memory_apply_patch` 경로도 커밋 훅 거절을 구분하고, Git 인자의 경로가 아닌 실제 하위 명령으로 `commit`을 판별한다. human-command의 중복 삽입은 원본처럼 계속 커밋한다.
