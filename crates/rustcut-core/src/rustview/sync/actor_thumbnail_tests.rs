//! The thumbnail a verified render asks RustView for (`regenerate-thumbnail`): once per render attempt, with the id
//! RustView gave, never for a failed or canceled job, and never at the cost of the job's sync.

use super::*;

fn thumbnail_calls(h: &Harness) -> Vec<String> {
    h.fake
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("regenerate-thumbnail"))
        .collect()
}

#[tokio::test]
async fn a_verified_render_asks_once_per_attempt_with_the_id_rustview_gave() {
    let mut h = start(RustViewSettings::default());
    h.job(1, "a.mkv", metadata(&[1], Some(2)), SyncPhase::Enqueued);
    let stub = h.synced(1).await;
    let id = h.fake.media(&h.text("a.mkv")).unwrap().id;
    assert_eq!(stub.media_id, Some(id), "set-media's answer is kept");
    assert!(thumbnail_calls(&h).is_empty(), "nothing before the render");

    h.touch("a.mkv");
    h.job(1, "a.mkv", metadata(&[1], Some(2)), SyncPhase::Finished);
    let done = h.until(1, |r| r.thumbnail_attempt == Some(0)).await;
    assert_eq!(
        (done.state, done.finished, done.media_id),
        (SyncState::Synced, true, Some(id))
    );
    assert_eq!(
        thumbnail_calls(&h),
        [format!("regenerate-thumbnail {} id={id}", h.text("a.mkv"))]
    );

    // Tags changed on the finished job: the same file, no new thumbnail.
    h.job(1, "a.mkv", metadata(&[1, 3], Some(2)), SyncPhase::Edited);
    h.until(1, |r| r.synced.as_ref().is_some_and(|s| s.tags == [1, 3]))
        .await;
    h.barrier().await;
    assert_eq!(h.fake.thumbnails(&h.text("a.mkv")), 1);

    // A restart renders over the same file: a new attempt asks again.
    h.job_at(1, "a.mkv", metadata(&[1, 3], Some(2)), SyncPhase::Enqueued, 1);
    h.job_at(1, "a.mkv", metadata(&[1, 3], Some(2)), SyncPhase::Finished, 1);
    h.until(1, |r| r.thumbnail_attempt == Some(1)).await;
    assert_eq!(h.fake.thumbnails(&h.text("a.mkv")), 2);
}

#[tokio::test]
async fn after_render_the_first_write_asks_for_the_thumbnail() {
    let mut h = start(RustViewSettings {
        write_timing: WriteTiming::AfterRender,
        ..RustViewSettings::default()
    });
    h.touch("b.mkv");
    h.job(1, "b.mkv", metadata(&[], Some(4)), SyncPhase::Finished);
    let done = h.until(1, |r| r.thumbnail_attempt == Some(0)).await;
    assert_eq!(done.media_id, Some(h.fake.media(&h.text("b.mkv")).unwrap().id));
    assert_eq!(h.fake.thumbnails(&h.text("b.mkv")), 1);
}

#[tokio::test]
async fn a_failed_or_canceled_job_asks_for_nothing() {
    // Jobs "without RustView" never reach the actor (the queue sends nothing for them, `queue/actor/sync.rs`).
    let mut h = start(RustViewSettings::default());
    h.job(1, "failed.mkv", metadata(&[1], None), SyncPhase::Enqueued);
    h.synced(1).await;
    h.cleanup(1);
    h.until(1, |r| r.state == SyncState::CleanedUp).await;
    h.barrier().await;
    let calls = thumbnail_calls(&h);
    assert!(calls.iter().all(|c| !c.contains("failed.mkv")), "{calls:?}");
    assert_eq!(calls.len(), 1, "only the barrier's render asked: {calls:?}");
}

#[tokio::test]
async fn a_rustview_without_the_command_does_not_fail_the_sync() {
    let mut h = start(RustViewSettings::default());
    h.fake.fail_thumbnails(Some(RustViewError::Api(
        "this RustView version cannot make thumbnails on request yet".into(),
    )));
    h.touch("old.mkv");
    h.job(1, "old.mkv", metadata(&[2], Some(1)), SyncPhase::Finished);
    let done = h.until(1, |r| r.thumbnail_attempt == Some(0)).await;
    assert_eq!((done.state, done.attempts), (SyncState::Synced, 0));
    h.barrier().await;
    assert_eq!(
        thumbnail_calls(&h).iter().filter(|c| c.contains("old.mkv")).count(),
        1,
        "not asked again"
    );
    assert_eq!(h.fake.media(&h.text("old.mkv")).unwrap().tags, vec![2]);
}

#[tokio::test]
async fn a_file_still_being_written_or_a_timeout_ends_the_attempt() {
    let mut h = start(RustViewSettings::default());
    h.fake.set_not_ready(true);
    h.touch("slow.mkv");
    h.job(1, "slow.mkv", JobMetadata::default(), SyncPhase::Finished);
    assert_eq!(
        h.until(1, |r| r.thumbnail_attempt == Some(0)).await.state,
        SyncState::Synced
    );
    assert_eq!(h.fake.thumbnails(&h.text("slow.mkv")), 0);

    h.fake.set_not_ready(false);
    h.fake.fail_thumbnails(Some(RustViewError::Timeout(90)));
    h.job_at(1, "slow.mkv", JobMetadata::default(), SyncPhase::Finished, 1);
    let done = h.until(1, |r| r.thumbnail_attempt == Some(1)).await;
    assert_eq!(done.state, SyncState::Synced, "a slow thumbnail never fails the job");
}

#[tokio::test(start_paused = true)]
async fn an_unreachable_rustview_is_asked_again_later() {
    let mut h = start(RustViewSettings::default());
    h.fake
        .fail_thumbnails(Some(RustViewError::Unavailable("rustview is not installed".into())));
    h.touch("c.mkv");
    h.job(1, "c.mkv", JobMetadata::default(), SyncPhase::Finished);
    let waiting = h.until(1, |r| r.state == SyncState::Pending && r.finished).await;
    assert_eq!(waiting.thumbnail_attempt, None);
    h.fake.fail_thumbnails(None);
    let done = h.until(1, |r| r.thumbnail_attempt == Some(0)).await;
    assert_eq!(done.state, SyncState::Synced);
    assert_eq!(h.fake.thumbnails(&h.text("c.mkv")), 1);
}

#[tokio::test]
async fn an_entry_made_anew_in_rustview_is_found_by_the_path() {
    let mut h = start(RustViewSettings::default());
    h.touch("d.mkv");
    h.job(1, "d.mkv", JobMetadata::default(), SyncPhase::Finished);
    let first = h.until(1, |r| r.thumbnail_attempt == Some(0)).await;
    let old_id = first.media_id.unwrap();

    // The user deleted the entry; RustView scanned the file again under a new id.
    h.fake.forget(&h.text("d.mkv"));
    h.fake.put(&h.text("d.mkv"), &[], 0, None);
    let new_id = h.fake.media(&h.text("d.mkv")).unwrap().id;
    assert_ne!(old_id, new_id);

    h.job_at(1, "d.mkv", JobMetadata::default(), SyncPhase::Finished, 1);
    let second = h.until(1, |r| r.thumbnail_attempt == Some(1)).await;
    assert_eq!(second.media_id, Some(new_id), "RustView's answer replaces the stale id");
    assert!(thumbnail_calls(&h).last().unwrap().ends_with(&format!("id={old_id}")));
    assert_eq!(h.fake.thumbnails(&h.text("d.mkv")), 2);
}

#[tokio::test]
async fn a_rendered_file_that_vanished_asks_for_nothing() {
    let mut h = start(RustViewSettings::default());
    h.touch("e.mkv");
    h.job(1, "e.mkv", JobMetadata::default(), SyncPhase::Finished);
    h.until(1, |r| r.thumbnail_attempt == Some(0)).await;
    std::fs::remove_file(h.path("e.mkv")).unwrap();
    h.job_at(1, "e.mkv", JobMetadata::default(), SyncPhase::Finished, 1);
    h.barrier().await;
    assert_eq!(h.fake.thumbnails(&h.text("e.mkv")), 1);
}
