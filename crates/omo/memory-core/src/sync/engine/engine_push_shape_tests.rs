// Upstream: packages/memory-core/src/sync/engine/engine-push-shape.test.ts.
use super::super::error::EngineError;
use super::test_support::{Fixture, TestResult};

#[tokio::test(flavor = "current_thread")]
async fn push_uses_the_sealers_limit_and_full_record_cost() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (limit, record) in [(Some(0), None), (None, Some(usize::MAX))] {
                let fixture = Fixture::new()?;
                fixture.device.engine.run_cycle().await?;
                fixture.write_commit()?;
                fixture.server.set_budget(limit, record);
                assert!(matches!(
                    fixture.device.engine.run_cycle().await,
                    Err(EngineError::Oversized(_))
                ));
                assert!(fixture.server.published().is_empty());
                let pending = fixture.device.engine.journal().pending()?;
                assert!(!pending.items.is_empty());
                assert!(pending.outgoing.is_none());
                fixture.device.close().await?;
            }
            Ok(())
        })
        .await
}
