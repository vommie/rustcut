//! The last call of a verified render's sync: RustView reads the rendered file again and makes its thumbnail anew
//! (`regenerate-thumbnail`, RustView 0.6.25), with RustView open or closed. It is asked once per render attempt (a
//! re-render over the same file is a new attempt and asks again; editing tags or rating does not), only after the record
//! was written for the target, and only while the file is there. RustCut sends the record's id from RustView's last answer
//! and the path; RustView decides by the path when the id is stale.
//!
//! A thumbnail that cannot be made never fails the job's sync: an old RustView, an undecodable file, a deleted entry or a
//! timeout end with a warning in the log and the attempt counts as done. Only a RustView that cannot be started at all is
//! tried again (the sync's back-off), because the call may work a moment later.

use super::{Outcome, Step, StepResult, WriteWork, file_exists, plan};
use crate::rustview::sync::{SyncPhase, SyncState};
use crate::rustview::{RustViewClient, RustViewError};

/// Whether the step that just wrote `record` for `work` should ask for the thumbnail.
fn due(work: &WriteWork, result: &StepResult) -> bool {
    work.phase == SyncPhase::Finished
        && result.outcome == Outcome::Done
        && result.record.state == SyncState::Synced
        && result.record.finished
        && plan::synced_at(&result.record, &work.target)
        && result.record.thumbnail_attempt != Some(work.attempt)
}

/// Asks RustView for the thumbnail of the rendered file when [`due`]; returns the step's result with what was learned.
pub(super) async fn refresh<C: RustViewClient>(client: &C, work: &WriteWork, result: StepResult) -> StepResult {
    if !due(work, &result) {
        return result;
    }
    let job = work.id.0;
    let target = work.target.as_path();
    let answered = result.answered;
    let mut step = Step::new(result.record);
    step.answered = answered;
    if !file_exists(target).await {
        tracing::warn!(job, target = %target.display(), "[RustView] The rendered file is gone; no thumbnail asked for");
        step.record.thumbnail_attempt = Some(work.attempt);
        return step.done();
    }
    match client.regenerate_thumbnail(target, step.record.media_id).await {
        Ok(answer) => {
            step.answered = true;
            if answer.media_id.is_some() {
                step.record.media_id = answer.media_id;
            }
            if answer.regenerated {
                tracing::info!(
                    job,
                    media = answer.media_id,
                    matched_by = answer.matched_by.as_deref(),
                    preview_frames = answer.preview_frames,
                    notified = answer.notified,
                    "[RustView] Thumbnail made anew"
                );
            } else {
                tracing::warn!(
                    job,
                    found = answer.found,
                    ready = answer.ready,
                    message = %answer.message,
                    "[RustView] No thumbnail was made"
                );
            }
        }
        Err(error @ RustViewError::Unavailable(_)) => return step.fail(error),
        Err(error) => {
            if !matches!(error, RustViewError::Timeout(_)) {
                step.answered = true;
            }
            tracing::warn!(job, error = %error, "[RustView] The thumbnail could not be made anew");
        }
    }
    step.record.thumbnail_attempt = Some(work.attempt);
    step.done()
}
