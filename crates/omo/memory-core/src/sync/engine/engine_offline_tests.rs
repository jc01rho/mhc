// Upstream: packages/memory-core/src/sync/engine/engine-offline-count.test.ts.
use super::super::error::EngineError;
use super::test_support::{Fixture, TestResult};
use super::{EngineStatus, SyncFailureKind};

#[tokio::test(flavor = "current_thread")]
async fn offline_gap_records_zero_and_idle_cycles_preserve_it() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            assert!(matches!(
                fixture.device.engine.status()?,
                EngineStatus::Synced {
                    updated_while_offline: None,
                    ..
                }
            ));
            fixture.server.fail_next_pulls(3);
            for _ in 0..3 {
                assert!(matches!(
                    fixture.device.engine.run_cycle().await,
                    Err(EngineError::Network)
                ));
            }
            assert!(matches!(
                fixture.device.engine.status()?,
                EngineStatus::Failing { failure, .. } if failure.kind == SyncFailureKind::Offline
            ));
            fixture.device.engine.run_cycle().await?;
            for _ in 0..2 {
                assert!(matches!(
                    fixture.device.engine.status()?,
                    EngineStatus::Synced {
                        updated_while_offline: Some(0),
                        ..
                    }
                ));
                fixture.device.engine.run_cycle().await?;
            }
            fixture.device.close().await?;
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn catch_up_counts_remote_items_and_online_updates_clear_the_count() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let source = Fixture::new()?;
            let returning = source.peer()?;
            source.device.engine.run_cycle().await?;
            returning.device.engine.run_cycle().await?;
            returning.server.fail_next_pulls(3);
            for _ in 0..3 {
                assert!(matches!(
                    returning.device.engine.run_cycle().await,
                    Err(EngineError::Network)
                ));
            }
            source.write_named_commit("x.md", "offline update\n")?;
            source.device.engine.run_cycle().await?;
            returning.device.engine.run_cycle().await?;
            assert!(matches!(
                returning.device.engine.status()?,
                EngineStatus::Synced {
                    updated_while_offline: Some(1),
                    ..
                }
            ));
            returning.device.engine.run_cycle().await?;
            assert!(matches!(
                returning.device.engine.status()?,
                EngineStatus::Synced {
                    updated_while_offline: Some(1),
                    ..
                }
            ));
            source.write_named_commit("other.md", "online update\n")?;
            source.device.engine.run_cycle().await?;
            returning.device.engine.run_cycle().await?;
            assert!(matches!(
                returning.device.engine.status()?,
                EngineStatus::Synced {
                    updated_while_offline: None,
                    ..
                }
            ));
            source.device.close().await?;
            returning.device.close().await?;
            Ok(())
        })
        .await
}
