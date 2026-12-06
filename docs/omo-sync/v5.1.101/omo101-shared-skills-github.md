# omo v5.1.90..v5.1.101 GitHub shared skill

범위: `packages/shared-skills/skills/github/`, `51654f5f7f2b1423634463eda90f451108337397` → `f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e`.

출하 파일은 MIT `code-yeongyu/lazycodex` `7f3ef9e32e4476f5b24bb4d7d8e3618efed181ee`의 `plugins/omo/skills/github/`에서 가져왔다. 두 원본의 공통 파일 120개는 모두 바이트가 같으며, 이 중 변경 범위 77개를 포함한다. 이식 시 `scripts/src/deployments.ts`, `issue-structure.ts`, `refs.ts`, `security-alerts.ts` 네 파일의 마지막 빈 줄만 제거했다. 기존 스킬 필터는 중첩 `scripts/tests/`를 출하하지 않는다. 따라서 해당 경로 41개는 n/a이며 테스트 자체가 이식되었다는 뜻은 아니다. 나머지 기존 43개 출하 파일은 실행에 필요하므로 함께 포함했다.

| 업스트림 경로 | 판정 | 근거 |
| --- | --- | --- |
| `packages/shared-skills/skills/github/SKILL.md` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/references/waiting.md` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/references/workflows.md` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/account.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/actions.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/attestations.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/caches.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/checks.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/codespaces.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/comments.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/commits.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/deployments.ts` | ported | MIT 원본에서 마지막 빈 줄만 제거, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/discussion-extras.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/discussion-list.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/env.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/errors.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/files-write.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/gists.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/graphql.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/http.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/issue-activity.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/issue-develop.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/issue-structure.ts` | ported | MIT 원본에서 마지막 빈 줄만 제거, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/issues-extra.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/issues.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/keys.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/labels.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/merge-queue.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/merge.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/notifications.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/pr-list.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/pr-view.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/project-fields.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/project-items.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/project-ref.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/projects.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/pulls-extra.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/pulls-read.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/pulls-review.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/pulls-write.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/raw.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/refs.ts` | ported | MIT 원본에서 마지막 빈 줄만 제거, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/release-extras.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/release-write.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/repo-content.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/repo-extras.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/repo-list.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/repo-people.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/repo-tree.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/repos.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/review-comments.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/rulesets.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/run-download.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/run-extras.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/run-log-jobs.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/run-logs.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/search-commits.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/search-page.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/search.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/secrets.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/security-alerts.ts` | ported | MIT 원본에서 마지막 빈 줄만 제거, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/status-search.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/types.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/users.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/variables.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/wait.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/webhooks.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/wire.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/src/workflows.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/surface.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/tests/account.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/api-version.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/artifacts-diff.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/attestations.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/caches.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/cli-exit.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/codespaces.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/commits.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/discussion-list.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/escape-hatch.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/gists.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/input-errors.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/issues-extra.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/keys.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/list-pagination.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/list-shape.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/merge-facts.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/ops.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/p1-reads.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/p1-security-deploy.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/p1-writes.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/project-fields.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/project-items.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/projects.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/pulls-extra.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/pulls-review.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/reads-complete.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/refs.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/release-view-token.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/release-write.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/repo-content.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/repo-extras.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/rulesets.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/run-logs.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/search-commits.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/secrets.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/transport-resilience.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/transport.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/variables.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/wait-settle.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/tests/workflows.test.ts` | n/a | 중첩 scripts/tests: 기존 출하 필터 제외, MIT 사본 없음 |
| `packages/shared-skills/skills/github/scripts/vendor/surface/SOURCE.json` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/vendor/surface/cli.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/vendor/surface/flags.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/vendor/surface/help.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/vendor/surface/pick.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/vendor/surface/schema.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
| `packages/shared-skills/skills/github/scripts/vendor/surface/surface.ts` | ported | MIT 원본과 바이트 일치, 스킬에 포함 |
