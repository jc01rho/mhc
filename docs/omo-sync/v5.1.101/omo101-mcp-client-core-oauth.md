# omo v5.1.101 MCP OAuth 이식

이 커밋은 탐색과 저장 기능만 포함한다. 아래 표의 인증·콜백·갱신 구현과
해당 테스트는 후속 커밋 범위이며 이 커밋에서 완료된 것으로 보지 않는다.

원본은 `packages/mcp-client-core/src/mcp-oauth`이며 기준 태그는
`v5.1.101` (`f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e`)이다.
대상 패키지는 `maho-mcp-client-core`, Rust 라이브러리는 `mcp_client_core`다.
공개 경로는 `mcp_client_core::mcp_oauth`이고 `oauth`는 같은 모듈의 별칭이다.
기존 스킬 관리자와 다른 크레이트의 소스는 변경하지 않는다.

## 파일별 판정

| 원본 파일 | 대상 및 판정 |
| --- | --- |
| `authorization-server-metadata.ts` | `oauth/discovery.rs`: OAuth와 OIDC 메타데이터 후보, 발급자 및 엔드포인트 검증 |
| `callback-readiness.ts` | 별도 모듈 불필요: `oauth/callback.rs`는 반환 전에 TCP 리스너를 바인딩한다. |
| `callback-server.ts` | `oauth/callback.rs`: 루프백 콜백, 포트 선택, 발급자 및 상태 검사, 종료 |
| `dcr.ts` | `oauth/dcr.rs`: 설정된 클라이언트, 메타데이터 문서, 저장 등록, 동적 등록 순서 |
| `discovery.ts` | `oauth/discovery.rs`: challenge, 경로 삽입, 루트 탐색 및 캐시 |
| `index.ts` | `oauth/mod.rs`: 공개 모듈과 주요 API 재내보내기 |
| `oauth-authorization-flow.ts` | `oauth/authorization.rs`: PKCE 및 인증 URL, 콜백과 토큰 교환. 브라우저 열기는 호출자가 수행한다. |
| `oauth-flow-fixture.ts` | 테스트 전용 원본이므로 제품 코드 이식 대상 아님. 대응 HTTP 픽스처는 `tests/support.rs`에 있다. |
| `oauth-url.ts` | `oauth/url.rs`: HTTPS 검증과 명시적으로 허용한 루프백 HTTP |
| `provider.ts` | `oauth/authorization.rs`, `oauth/refresh.rs`, 기존 `oauth_provider`: 인증·저장·갱신 API로 분리 |
| `refresh-lock.ts` | `oauth/refresh.rs`에서 기존 `McpTokenStore::with_lock` 재사용. 원본의 `proper-lockfile` 디렉터리 잠금과 상호 운용되지는 않는다. |
| `refresh-mutex.ts` | `oauth/refresh_mutex.rs`: 저장 경로별 프로세스 내 갱신 공유 |
| `resource-indicator.ts` | `oauth/resource_indicator.rs`: 리소스 정규화와 동일 출처·경로 경계 검증 |
| `schema.ts` | `oauth/schema.rs`: `clientId`, `scopes` 직렬화 스키마 |
| `scope.ts` | `oauth/scope.rs`: 단계 상승, challenge, 설정, 리소스 범위 및 `offline_access` 선택 |
| `step-up.ts` | `oauth/step_up.rs`: 기존 Bearer challenge 파서 재사용과 403 범위 검사 |
| `storage-index.ts` | `oauth/storage_index.rs`: 원본 해시 인덱스 읽기·쓰기 |
| `storage.ts` | `oauth/storage.rs`: 원본 파일·레거시 형식과 기존 `McpTokenStore`로의 명시적 가져오기 |
| `token-exchange.ts` | `oauth/token_exchange.rs`: 토큰 요청, 15초 제한, 응답 변환 및 만료 판정 |

## 기존 스킬 관리자 연결

1. 기존처럼 `McpTokenStore::new(agent_dir, server_name, server_url)`과
   `McpOAuthProvider::new(store)`를 만든다. 필요하면 이전에 omo가 사용한 설정
   디렉터리를 `OmoTokenStore::new(config_dir, server_url, server_url)`로 열어
   `import_omo_token`을 명시적으로 호출한다. 이미 mhc 자격 증명이 있으면 덮어쓰지 않는다.
2. `OAuthDiscoveryOptions::new(http_client)`와 `AuthorizationRequest`를 만들고
   `begin_authorization(&mut provider, &options, &request)`를 호출한다.
   호출자가 반환된 `authorization_url`을 열고
   `finish_authorization(&mut provider, &http_client, pending)`을 기다린다.
3. 인증된 provider를 `Arc`로 감싼 뒤
   `create_refresh_manager(provider, &options).await`로 기존 전송이 요구하는
   `Arc<maho_ext_mcp::auth::oauth_refresh::McpRefreshManager>`를 얻어
   `McpClient::set_auth(manager).await`에 전달할 수 있다.
   독립 갱신은 `refresh(provider, &options, RefreshRequest { ... })`를 사용한다.

## 보안 및 남은 위험

- 기본 provider의 HTTPS 강제를 유지한다. 루프백 HTTP는 테스트 또는 명시적으로
  완화한 provider에서만 허용한다. 다른 발급자에 묶였거나 발급자를 모르는 갱신
  토큰은 새 서버에 보내지 않는다.
- 원본 저장소는 초 단위 만료와 `clientInfo.clientId`를 사용하고 기존 mhc 저장소는
  밀리초 단위 만료와 `client_info`의 `client_id`를 사용한다. 가져오기는 이 차이를
  변환하고 원본 파일을 삭제하지 않는다. 손상된 저장 JSON은 원본의 무시 동작과 달리
  오류로 반환한다.
- **잠금 호환성 미해결:** 원본 omo와 이 구현의 저장 파일 및 갱신 잠금이 서로 달라,
  같은 갱신 토큰을 가져온 뒤 두 프로그램이 동시에 갱신하면 하나만 사용된다는
  보장이 없다. 원본 사용자 토큰과 병행 사용 시 이 위험을 해결하기 전에는 안전한
  자동 전환으로 간주하지 않는다.
- 기존 구체 `McpRefreshManager`는 동일 URL의 서로 다른 서버 이름을 같은 진행 중
  갱신으로 합칠 수 있고, 강제 갱신의 프로세스 간 중복 방지도 원본과 다르다.
  이 변경 범위 밖의 전송 코드가 해당 구체 타입을 직접 요구하므로
  `create_refresh_manager`만으로 이 기존 제약이 사라지지 않는다.
  신규 `refresh` API는 저장 경로별 동시 실행을 합치고 파일 잠금 안에서
  갱신 토큰을 다시 확인하지만, 기존 전송이 이를 자동으로 호출하지는 않는다.
- `create_refresh_manager`는 토큰 요청에 15초 제한과 리다이렉트 금지를 적용한
  별도 HTTP 클라이언트를 만든다. 호출자가 제공한 커스텀 인증서나 클라이언트별
  전송 설정은 이 별도 클라이언트에 전달되지 않는다.

## 테스트와 검증 상태

`tests/discovery.rs`는 메타데이터 탐색과 리소스·발급자 경계를,
`tests/authorization.rs`는 공개 인증 API·콜백·등록·토큰 요청 제한시간을,
`tests/storage.rs`는 저장 형식·이전·파일 권한을,
`tests/refresh.rs`는 기존 관리자 연결·발급자 보호·별도 프로세스 간 갱신을 다룬다.
이 테스트와 제품 코드는 로컬에서 컴파일하거나 실행하지 않았다.
상위 담당자가 최종 변경을 합친 후 GitHub Actions의 실제 테스트 및 리뷰 결과로
판정해야 한다.
