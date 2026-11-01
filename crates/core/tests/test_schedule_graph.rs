use std::collections::HashMap;

use inox_core::{JobPriority, PhaseWaitPolicy, Phases, ScheduleGraph};

fn policies(wait_policy: PhaseWaitPolicy) -> HashMap<Phases, PhaseWaitPolicy> {
    Phases::iterator()
        .map(|phase| (phase, wait_policy.clone()))
        .collect()
}

#[test]
fn fixed_phase_edges_keep_later_phases_unready() {
    let mut graph = ScheduleGraph::default();
    graph
        .begin_frame(&policies(PhaseWaitPolicy::WaitAll))
        .unwrap();

    assert!(graph.begin_phase(Phases::Update).is_err());
    graph.begin_phase(Phases::StartFrame).unwrap();
    graph.complete_phase(Phases::StartFrame).unwrap();
    assert!(graph.begin_phase(Phases::PlatformUpdate).is_ok());
    assert!(graph.begin_phase(Phases::Update).is_err());
}

#[test]
fn wait_all_phase_barrier_waits_for_low_priority_jobs() {
    let mut graph = ScheduleGraph::default();
    graph
        .begin_frame(&policies(PhaseWaitPolicy::WaitAll))
        .unwrap();
    graph.begin_phase(Phases::StartFrame).unwrap();
    graph.complete_phase(Phases::StartFrame).unwrap();
    graph.begin_phase(Phases::PlatformUpdate).unwrap();
    graph.complete_phase(Phases::PlatformUpdate).unwrap();
    graph.begin_phase(Phases::PreUpdate).unwrap();
    graph.complete_phase(Phases::PreUpdate).unwrap();
    graph.begin_phase(Phases::Update).unwrap();
    let low = graph
        .register_job(Some(Phases::Update), JobPriority::Low, &[])
        .unwrap();

    assert!(!graph.phase_ready_to_complete(Phases::Update));
    graph.complete_job(low).unwrap();
    assert!(graph.phase_ready_to_complete(Phases::Update));
}

#[test]
fn selected_priority_wait_allows_excluded_job_to_overlap_but_keeps_edges() {
    let mut phase_policies = policies(PhaseWaitPolicy::WaitAll);
    phase_policies.insert(
        Phases::Update,
        PhaseWaitPolicy::WaitForPriorities(vec![JobPriority::High, JobPriority::Medium]),
    );
    let mut graph = ScheduleGraph::default();
    graph.begin_frame(&phase_policies).unwrap();
    graph.begin_phase(Phases::StartFrame).unwrap();
    graph.complete_phase(Phases::StartFrame).unwrap();
    graph.begin_phase(Phases::PlatformUpdate).unwrap();
    graph.complete_phase(Phases::PlatformUpdate).unwrap();
    graph.begin_phase(Phases::PreUpdate).unwrap();
    graph.complete_phase(Phases::PreUpdate).unwrap();
    graph.begin_phase(Phases::Update).unwrap();

    let background = graph
        .register_job(Some(Phases::Update), JobPriority::Low, &[])
        .unwrap();
    let dependent = graph
        .register_job(Some(Phases::PostUpdate), JobPriority::High, &[background])
        .unwrap();

    assert!(graph.phase_ready_to_complete(Phases::Update));
    graph.complete_phase(Phases::Update).unwrap();
    graph.begin_phase(Phases::PostUpdate).unwrap();
    assert!(!graph.ready_jobs().contains(&dependent));
    assert!(graph.ready_jobs().contains(&background));
    graph.complete_job(background).unwrap();
    assert!(graph.ready_jobs().contains(&dependent));
}

#[test]
fn graph_ready_jobs_obey_priority_only_after_dependencies() {
    let mut graph = ScheduleGraph::default();
    graph
        .begin_frame(&policies(PhaseWaitPolicy::WaitAll))
        .unwrap();
    graph.begin_phase(Phases::StartFrame).unwrap();
    graph.complete_phase(Phases::StartFrame).unwrap();
    graph.begin_phase(Phases::PlatformUpdate).unwrap();
    graph.complete_phase(Phases::PlatformUpdate).unwrap();
    graph.begin_phase(Phases::PreUpdate).unwrap();
    graph.complete_phase(Phases::PreUpdate).unwrap();
    graph.begin_phase(Phases::Update).unwrap();

    let low = graph
        .register_job(Some(Phases::Update), JobPriority::Low, &[])
        .unwrap();
    let high = graph
        .register_job(Some(Phases::Update), JobPriority::High, &[low])
        .unwrap();

    assert_eq!(graph.ready_jobs(), [low]);
    graph.complete_job(low).unwrap();
    assert_eq!(graph.ready_jobs(), [high]);
}

#[test]
fn ready_jobs_order_high_priority_first_with_stable_ties() {
    let mut graph = ScheduleGraph::default();
    graph
        .begin_frame(&policies(PhaseWaitPolicy::WaitAll))
        .unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }
    graph.begin_phase(Phases::Update).unwrap();

    let low = graph
        .register_job(Some(Phases::Update), JobPriority::Low, &[])
        .unwrap();
    let high_first = graph
        .register_job(Some(Phases::Update), JobPriority::High, &[])
        .unwrap();
    let high_second = graph
        .register_job(Some(Phases::Update), JobPriority::High, &[])
        .unwrap();

    assert_eq!(graph.ready_jobs(), [high_first, high_second, low]);
}

#[test]
fn taking_ready_jobs_orders_candidates_and_marks_them_queued_as_a_batch() {
    let mut graph = ScheduleGraph::default();
    graph
        .begin_frame(&policies(PhaseWaitPolicy::WaitAll))
        .unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }
    graph.begin_phase(Phases::Update).unwrap();

    let low = graph
        .register_job(Some(Phases::Update), JobPriority::Low, &[])
        .unwrap();
    let high_first = graph
        .register_job(Some(Phases::Update), JobPriority::High, &[])
        .unwrap();
    let high_second = graph
        .register_job(Some(Phases::Update), JobPriority::High, &[])
        .unwrap();

    assert_eq!(
        graph
            .take_ready_jobs(&[low, high_first, high_second])
            .unwrap(),
        [high_first, high_second, low]
    );
    assert!(graph.ready_jobs().is_empty());
}

#[test]
fn omitted_phase_policy_waits_for_every_job_by_default() {
    let mut graph = ScheduleGraph::default();
    graph.begin_frame(&HashMap::new()).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }
    graph.begin_phase(Phases::Update).unwrap();
    let job = graph
        .register_job(Some(Phases::Update), JobPriority::Low, &[])
        .unwrap();

    assert!(!graph.phase_ready_to_complete(Phases::Update));
    graph.complete_job(job).unwrap();
    assert!(graph.phase_ready_to_complete(Phases::Update));
}

#[test]
fn outstanding_jobs_and_dependencies_survive_frame_refresh() {
    let mut phase_policies = policies(PhaseWaitPolicy::WaitAll);
    phase_policies.insert(
        Phases::Update,
        PhaseWaitPolicy::WaitForPriorities(vec![JobPriority::High, JobPriority::Medium]),
    );
    let mut graph = ScheduleGraph::default();
    graph.begin_frame(&phase_policies).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }
    graph.begin_phase(Phases::Update).unwrap();
    let outstanding = graph
        .register_job(Some(Phases::Update), JobPriority::Low, &[])
        .unwrap();
    graph.complete_phase(Phases::Update).unwrap();
    for phase in [
        Phases::PostUpdate,
        Phases::PreRender,
        Phases::Render,
        Phases::PostRender,
        Phases::EndFrame,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }

    graph
        .begin_frame(&policies(PhaseWaitPolicy::WaitAll))
        .unwrap();
    let dependent = graph
        .register_job(Some(Phases::Update), JobPriority::High, &[outstanding])
        .unwrap();
    assert_eq!(graph.ready_jobs(), [outstanding]);

    graph.complete_job(outstanding).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }
    graph.begin_phase(Phases::Update).unwrap();
    assert_eq!(graph.ready_jobs(), [dependent]);
}

#[test]
fn rejected_registration_does_not_commit_a_node_or_consume_a_handle() {
    let mut graph = ScheduleGraph::default();
    graph
        .begin_frame(&policies(PhaseWaitPolicy::WaitAll))
        .unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }
    graph.begin_phase(Phases::Update).unwrap();
    let completed = graph
        .register_job(Some(Phases::Update), JobPriority::High, &[])
        .unwrap();
    graph.complete_job(completed).unwrap();
    graph.complete_phase(Phases::Update).unwrap();
    for phase in [
        Phases::PostUpdate,
        Phases::PreRender,
        Phases::Render,
        Phases::PostRender,
        Phases::EndFrame,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }

    graph
        .begin_frame(&policies(PhaseWaitPolicy::WaitAll))
        .unwrap();
    assert!(graph
        .register_job(Some(Phases::Update), JobPriority::High, &[completed])
        .is_err());
    let next = graph.register_job(None, JobPriority::High, &[]).unwrap();

    assert_eq!(next.get(), completed.get() + 1);
    assert_eq!(graph.ready_jobs(), [next]);
}
