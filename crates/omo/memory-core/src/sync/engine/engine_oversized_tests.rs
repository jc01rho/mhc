// Upstream: packages/memory-core/src/sync/engine/engine-oversized-item.test.ts.
use super::super::journal::{Paused, PendingOps, WireItem, to_base64};
use super::super::ports::RefusalCode;
use super::EngineStatus;
use super::test_support::{Fixture, TestResult};

#[tokio::test(flavor = "current_thread")]
async fn an_oversized_edit_is_held_while_other_items_sync() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            fixture.write_named_commit("x.md", "oversized\n")?;
            fixture.write_named_commit("other.md", "other\n")?;
            fixture.server.hold_key(Some("x.md"));

            let report = fixture.device.engine.run_cycle().await?;
            assert_eq!(report.held, vec!["x.md"]);
            assert!(report.pushed);
            let published = fixture.server.published();
            assert_eq!(published.len(), 1);
            let uploaded: Vec<(String, Vec<u8>)> = serde_json::from_slice(&published[0])?;
            assert_eq!(uploaded.len(), 1);
            assert_eq!(uploaded[0].0, "other.md");
            assert_eq!(fixture.read("x.md")?, "oversized\n");
            assert!(matches!(
                fixture.device.engine.status()?,
                EngineStatus::Held { at: Some(_), held }
                    if held.failure.keys == vec!["x.md".to_string()]
                        && held.failure.stuck.is_empty()
            ));

            fixture.server.hold_key(None);
            fixture.write_named_commit("x.md", "short\n")?;
            let recovered = fixture.device.engine.run_cycle().await?;
            assert!(recovered.held.is_empty());
            assert_eq!(fixture.server.published().len(), 2);
            assert!(matches!(
                fixture.device.engine.status()?,
                EngineStatus::Synced { .. }
            ));
            fixture.device.close().await?;
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn a_paused_entry_keeps_its_code_and_the_held_items() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            fixture.write_named_commit("x.md", "oversized\n")?;
            fixture.server.hold_key(Some("x.md"));
            fixture.device.engine.run_cycle().await?;
            fixture.device.engine.journal().update_state(|state| {
                state.paused = Some(Paused {
                    seq: 7,
                    code: RefusalCode::SequenceGap,
                });
            })?;
            assert!(matches!(
                fixture.device.engine.status()?,
                EngineStatus::Paused {
                    seq: 7,
                    code: RefusalCode::SequenceGap,
                    held: Some(held),
                } if held.failure.keys == vec!["x.md".to_string()]
            ));
            fixture.device.close().await?;
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn oversized_queued_ops_stay_pending_while_other_keys_are_pushed() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            let store = &fixture.device.engine.inner.deps.store;
            let blocked = store.capture("x.md", Some("blocked\n"))?.ok_or("x ops")?;
            let other = store
                .capture("other.md", Some("other\n"))?
                .ok_or("other ops")?;
            store.apply("x.md", &blocked)?;
            store.apply("other.md", &other)?;
            store.persist()?;
            fixture.device.engine.journal().set_pending(&PendingOps {
                items: vec![
                    WireItem {
                        key: "x.md".into(),
                        ops: to_base64(&blocked),
                    },
                    WireItem {
                        key: "other.md".into(),
                        ops: to_base64(&other),
                    },
                ],
                outgoing: None,
            })?;
            fixture.server.hold_key(Some("x.md"));
            let report = fixture.device.engine.run_cycle().await?;
            assert_eq!(report.held, vec!["x.md"]);
            assert!(report.pushed);
            let pending = fixture.device.engine.journal().pending()?;
            assert_eq!(pending.items.len(), 1);
            assert_eq!(pending.items[0].key, "x.md");
            assert!(matches!(
                fixture.device.engine.status()?,
                EngineStatus::Held { held, .. }
                    if held.failure.stuck == vec!["x.md".to_string()]
            ));
            fixture.device.close().await?;
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn a_held_local_edit_is_not_overwritten_by_a_remote_update() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let local = Fixture::new()?;
            let remote = local.peer()?;
            local.device.engine.run_cycle().await?;
            remote.device.engine.run_cycle().await?;
            local.write_named_commit("x.md", "seed\n")?;
            local.device.engine.run_cycle().await?;
            remote.device.engine.run_cycle().await?;
            assert_eq!(remote.read("x.md")?, "seed\n");

            remote.write_named_commit("x.md", "seed REMOTE\n")?;
            remote.device.engine.run_cycle().await?;
            local.write_named_commit("x.md", "seed LOCAL-LARGE\n")?;
            local.server.hold_key(Some("x.md"));
            let report = local.device.engine.run_cycle().await?;
            assert_eq!(report.held, vec!["x.md"]);
            assert_eq!(local.read("x.md")?, "seed LOCAL-LARGE\n");
            assert!(
                local
                    .device
                    .engine
                    .state()?
                    .owed
                    .iter()
                    .any(|item| item.key == "x.md")
            );

            local.server.hold_key(None);
            local.write_named_commit("x.md", "seed LOCAL\n")?;
            local.device.engine.run_cycle().await?;
            let merged = local.read("x.md")?;
            assert!(merged.contains("LOCAL"));
            assert!(merged.contains("REMOTE"));
            assert!(local.device.engine.state()?.owed.is_empty());
            assert!(matches!(
                local.device.engine.status()?,
                EngineStatus::Synced { .. }
            ));
            local.device.close().await?;
            remote.device.close().await?;
            Ok(())
        })
        .await
}
