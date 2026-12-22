//! 关闭作用域、阶段转换与结果代次测试。

use crate::close::{
    CloseAttempt, CloseCoordinator, CloseDecision, CloseEffect, CloseError, CloseIntent,
    CloseObject, CloseOutcome, ClosePhase, CloseScope, CloseStage,
};

fn object(id: u32, decision: CloseDecision) -> CloseObject<u32> {
    CloseObject {
        id,
        generation: 100 + u64::from(id),
        decision,
    }
}

fn intent(decisions: &[CloseDecision]) -> CloseIntent<u32> {
    let objects = decisions
        .iter()
        .enumerate()
        .map(|(index, decision)| object(index as u32 + 1, *decision))
        .collect();
    CloseIntent::new(objects, [7; 32]).unwrap()
}

fn current(coordinator: &CloseCoordinator<u32>) -> CloseAttempt {
    coordinator.current_attempt().unwrap()
}

fn effect_attempt(effect: &CloseEffect<u32>) -> CloseAttempt {
    effect.attempt().unwrap()
}

fn begin(scope: CloseScope) -> CloseCoordinator<u32> {
    let mut coordinator = CloseCoordinator::new();
    let effect = coordinator.begin(scope).unwrap();
    let attempt = effect_attempt(&effect);
    assert_eq!(effect, CloseEffect::Collect { attempt });
    coordinator
}

fn collect_current(
    coordinator: &mut CloseCoordinator<u32>,
    intent: CloseIntent<u32>,
) -> CloseEffect<u32> {
    let attempt = current(coordinator);
    coordinator.collected(attempt, intent).unwrap()
}

fn drive_to_stage(scope: CloseScope, stage: CloseStage) -> CloseCoordinator<u32> {
    let mut coordinator = begin(scope);
    if stage == CloseStage::Collect {
        return coordinator;
    }
    collect_current(&mut coordinator, intent(&[CloseDecision::Save]));
    if stage == CloseStage::Save {
        return coordinator;
    }
    coordinator.save_succeeded(current(&coordinator)).unwrap();
    if stage == CloseStage::CommitState {
        return coordinator;
    }
    coordinator.state_committed(current(&coordinator)).unwrap();
    if stage == CloseStage::StopPty {
        return coordinator;
    }
    coordinator.pty_stopped(current(&coordinator)).unwrap();
    if stage == CloseStage::Cleanup {
        return coordinator;
    }
    coordinator.recovery_cleaned(current(&coordinator)).unwrap();
    if stage == CloseStage::StopServices {
        return coordinator;
    }
    coordinator.services_stopped(current(&coordinator)).unwrap();
    if stage == CloseStage::CommitCleanShutdown {
        return coordinator;
    }
    panic!("unsupported close stage: {stage:?}");
}

#[test]
fn close_intent_rejects_duplicate_objects() {
    let error = CloseIntent::new(
        vec![
            object(1, CloseDecision::Save),
            object(1, CloseDecision::Discard),
        ],
        [9; 32],
    )
    .unwrap_err();

    assert_eq!(error, CloseError::DuplicateObject);
}

#[test]
fn application_close_rejects_abandon_before_final_commit_failure() {
    for stage in [
        CloseStage::Collect,
        CloseStage::Save,
        CloseStage::CommitState,
        CloseStage::StopPty,
        CloseStage::Cleanup,
        CloseStage::StopServices,
    ] {
        let mut coordinator = drive_to_stage(CloseScope::ApplicationExit, stage);
        coordinator.fail(current(&coordinator)).unwrap();
        assert_eq!(coordinator.abandon_warning(), None);
        assert_eq!(coordinator.abandon(), Err(CloseError::InvalidTransition));
        assert_eq!(coordinator.phase(), ClosePhase::Failed(stage));
    }
}

#[test]
fn close_cancel_covers_failure_stage_matrix() {
    for stage in [
        CloseStage::Collect,
        CloseStage::Save,
        CloseStage::CommitState,
    ] {
        let mut coordinator = drive_to_stage(CloseScope::ApplicationExit, stage);
        coordinator.fail(current(&coordinator)).unwrap();
        assert_eq!(
            coordinator.cancel(),
            Ok(CloseEffect::Finish(CloseOutcome::Cancelled))
        );
        assert_eq!(coordinator.outcome(), Some(CloseOutcome::Cancelled));
    }

    for stage in [
        CloseStage::StopPty,
        CloseStage::Cleanup,
        CloseStage::StopServices,
        CloseStage::CommitCleanShutdown,
    ] {
        let mut coordinator = drive_to_stage(CloseScope::ApplicationExit, stage);
        coordinator.fail(current(&coordinator)).unwrap();
        assert_eq!(coordinator.cancel(), Err(CloseError::InvalidTransition));
        assert_eq!(coordinator.phase(), ClosePhase::Failed(stage));
        assert_eq!(coordinator.outcome(), None);
    }
}

#[test]
fn stale_save_failure_does_not_fail_commit_stage() {
    let mut coordinator = begin(CloseScope::ApplicationExit);
    let save = collect_current(&mut coordinator, intent(&[CloseDecision::Save]));
    let save_attempt = effect_attempt(&save);
    coordinator.save_succeeded(save_attempt).unwrap();

    assert_eq!(
        coordinator.fail(save_attempt),
        Err(CloseError::StaleAttempt)
    );
    assert_eq!(
        coordinator.phase(),
        ClosePhase::Running(CloseStage::CommitState)
    );
    assert_eq!(coordinator.outcome(), None);
    assert_eq!(coordinator.cancel(), Err(CloseError::InvalidTransition));
}
