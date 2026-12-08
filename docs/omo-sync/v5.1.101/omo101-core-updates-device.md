# omo v5.1.101 기기 서비스 변경 판정

원본은 `packages/device-service-core`의 `v5.1.90..v5.1.101` 변경 48개다.
이 선행 변경은 계정 보호 관련 7개 파일만 다룬다. 나머지 41개 판정은 후속 변경에 추가한다.
`ported`는 대응 구현을 뜻하며 플랫폼별 실행 성공을 뜻하지 않는다.

| 원본 경로 | 판정 | 근거와 남은 차이 |
|---|---|---|
| `src/owner-only.ts` | ported | `crates/omo/device-service-core/src/owner_only.rs`; POSIX 소유자·권한 확인과 Windows PowerShell 일괄 보호·읽기 검증. Windows는 재분석 지점·종류 불일치와 현재 사용자 또는 기본 Administrators 외 소유자를 거부한다. 소비자: account-core 트랙. |
| `src/release/owner-only-sddl.ts` | ported | `crates/omo/device-service-core/src/owner_only.rs`; 디렉터리와 파일의 보호된 단일 ACE를 생성하고 검증한다. |
| `src/release/windows-dacl.ts` | ported | `crates/omo/device-service-core/src/owner_only.rs`; 입력 순서와 정확한 소유자·DACL을 확인하며 실패 시 거부한다. 실제 Windows 실행 검증은 별도 확인이 필요하다. |
| `src/release/windows-dacl-ffi.ts` | n/a | Bun 전용 FFI 구현이며 네이티브 Rust는 동일한 안전 계약의 PowerShell 경로를 사용한다. 프로세스 내 고속 경로는 제공하지 않는다. |
| `test/owner-only-selection.test.ts` | ported | `crates/omo/device-service-core/src/owner_only_tests.rs`의 단위 테스트가 소유자 별칭·순서·누락·추가 ACE 거부를 확인한다. Bun FFI 경로 선택 테스트는 해당하지 않는다. |
| `test/local-api/la17-exact-windows-dacl.test.ts` | ported | `crates/omo/device-service-core/src/owner_only_tests.rs`의 Windows 테스트가 외부 권한을 추가한 파일과 디렉터리의 일괄 보호·읽기 검증을 수행한다. |
| `test/local-api/la17d-owner-only-in-process.test.ts` | n/a | Bun FFI 전용 실행·성능·두 경로 비교 테스트다. PowerShell 경로의 실제 Windows 테스트는 위 행에 기록했다. |
