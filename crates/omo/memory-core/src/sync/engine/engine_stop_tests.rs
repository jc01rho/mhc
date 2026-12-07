// Upstream: packages/memory-core/src/sync/engine/engine-stop-flush.test.ts and engine-harness-dispose.test.ts.
use std::future::{Future, poll_fn};
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use super::super::error::EngineError;
use super::test_support::{Fixture, TestResult};

#[tokio::test(flavor = "current_thread")]
async fn final_flush_uploads_a_debounced_or_unreported_commit() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            for notify in [false, true] {
                let fixture = Fixture::new()?;
                fixture.device.engine.run_cycle().await?;
                fixture.write_commit()?;
                if notify {
                    fixture.device.notify_local_commit();
                }
                fixture.device.close_with_flush(true).await?;
                let published = fixture.server.published();
                assert_eq!(published.len(), 1);
                assert!(published[0].windows(4).any(|part| part == b"x.md"));
            }
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn final_flush_does_not_run_an_extra_cycle_without_local_work() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            let before = fixture.device.engine.cycles_run();
            fixture.device.close_with_flush(true).await?;
            assert_eq!(fixture.device.engine.cycles_run(), before);
            assert!(fixture.server.published().is_empty());
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn stopping_without_flush_leaves_the_commit_for_the_next_start() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            fixture.write_commit()?;
            fixture.device.notify_local_commit();
            fixture.device.close().await?;
            assert!(fixture.server.published().is_empty());
            let reopened = fixture.reopen()?;
            reopened.engine.run_cycle().await?;
            assert_eq!(fixture.server.published().len(), 1);
            reopened.close().await?;
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn final_flush_retries_a_journaled_failed_push() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            fixture.write_commit()?;
            fixture.server.fail_next_append();
            assert!(matches!(
                fixture.device.engine.run_cycle().await,
                Err(EngineError::Network)
            ));
            assert!(
                fixture
                    .device
                    .engine
                    .journal()
                    .pending()?
                    .outgoing
                    .is_some()
            );
            fixture.device.close_with_flush(true).await?;
            assert_eq!(fixture.server.published().len(), 1);
            assert!(fixture.device.engine.journal().pending()?.items.is_empty());
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_final_flush_keeps_pending_work_for_the_next_start() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            fixture.write_commit()?;
            fixture.server.fail_next_append();
            fixture.device.close_with_flush(true).await?;
            assert!(fixture.server.published().is_empty());
            assert!(
                fixture
                    .device
                    .engine
                    .journal()
                    .pending()?
                    .outgoing
                    .is_some()
            );
            let reopened = fixture.reopen()?;
            reopened.engine.run_cycle().await?;
            assert_eq!(fixture.server.published().len(), 1);
            reopened.close().await?;
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn stop_waits_for_a_cycle_admitted_before_stopping() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            let (started, release) = fixture.server.gate_next_pull();
            let device = Rc::clone(&fixture.device);
            let first = tokio::task::spawn_local(async move { device.engine.run_cycle().await });
            tokio::time::timeout(Duration::from_secs(10), started).await??;
            let mut second = Box::pin(fixture.device.engine.run_cycle());
            poll_fn(|cx| {
                assert!(second.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            let mut stopping = Box::pin(fixture.device.engine.stop());
            poll_fn(|cx| {
                assert!(stopping.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            release.send(()).map_err(|_| "pull release dropped")?;
            let (first_result, second_result, ()) =
                tokio::time::timeout(Duration::from_secs(10), async {
                    tokio::join!(first, second, stopping)
                })
                .await?;
            first_result??;
            second_result?;
            assert!(matches!(
                fixture.device.engine.run_cycle().await,
                Err(EngineError::Stopped)
            ));
            fixture.device.close().await?;
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn cancelling_a_queued_cycle_does_not_block_stop() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            let (started, release) = fixture.server.gate_next_pull();
            let device = Rc::clone(&fixture.device);
            let first = tokio::task::spawn_local(async move { device.engine.run_cycle().await });
            tokio::time::timeout(Duration::from_secs(10), started).await??;
            let mut queued = Box::pin(fixture.device.engine.run_cycle());
            poll_fn(|cx| {
                assert!(queued.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            drop(queued);
            release.send(()).map_err(|_| "pull release dropped")?;
            tokio::time::timeout(Duration::from_secs(10), fixture.device.engine.stop()).await?;
            first.await??;
            fixture.device.close().await?;
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn cancelling_a_running_cycle_releases_the_stop_waiter() -> TestResult {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new()?;
            fixture.device.engine.run_cycle().await?;
            let (started, release) = fixture.server.gate_next_pull();
            let device = Rc::clone(&fixture.device);
            let first = tokio::task::spawn_local(async move { device.engine.run_cycle().await });
            tokio::time::timeout(Duration::from_secs(10), started).await??;
            first.abort();
            assert!(first.await.is_err());
            drop(release);
            tokio::time::timeout(Duration::from_secs(10), fixture.device.engine.stop()).await?;
            assert!(matches!(
                fixture.device.engine.run_cycle().await,
                Err(EngineError::Stopped)
            ));
            fixture.device.close().await?;
            Ok(())
        })
        .await
}
