//! Integration tests for the offline benchmark harness and deterministic
//! baseline metrics of the real Brain controller.

#[path = "support/bench_harness.rs"]
mod harness;

use harness::{ModelRole, run_scenario};

#[test]
fn direct_native_action_baseline() {
    let r = run_scenario("direct_native_action").expect("scenario");
    assert!(r.passed, "failures: {:?}", r.failures);
    assert_eq!(r.outcome, "done");
    assert_eq!(r.actions, 1);
    assert_eq!(r.blocked, 0);
    assert_eq!(r.resumes, 0);
    assert_eq!(r.model_calls, 6);
    assert_eq!(r.continuations, 0);
    assert_eq!(r.model_calls_by_role.get("vision"), Some(&2));
    assert_eq!(r.model_calls_by_role.get("decision"), Some(&2));
    assert_eq!(r.model_calls_by_role.get("action"), Some(&1));
    assert_eq!(r.model_calls_by_role.get("remaining"), Some(&1));
}

#[test]
fn multi_step_continuation_baseline() {
    let r = run_scenario("multi_step_continuation").expect("scenario");
    assert!(r.passed, "failures: {:?}", r.failures);
    assert_eq!(r.outcome, "done");
    assert_eq!(r.actions, 2);
    assert_eq!(r.continuations, 1);
    assert_eq!(r.continuation_stopped, 0);
    assert_eq!(r.model_calls, 12);
}

#[test]
fn interruption_block_and_resume_baseline() {
    let r = run_scenario("interruption_block_resume").expect("scenario");
    assert!(r.passed, "failures: {:?}", r.failures);
    assert_eq!(r.outcome, "done");
    assert_eq!(r.actions, 2);
    assert_eq!(r.blocked, 1);
    assert_eq!(r.resumes, 1);
    assert_eq!(r.continuations, 1);
    assert_eq!(r.model_calls, 9);
    assert_eq!(r.model_calls_by_role.get("resume"), Some(&1));
}

#[test]
fn visual_grid_no_change_is_traced_and_bounded() {
    let r = run_scenario("visual_grid_no_change").expect("scenario");
    assert!(r.passed, "failures: {:?}", r.failures);
    assert!(r.grid_shots >= 1, "grid-annotated shot required");
    assert!(
        (1..=3).contains(&r.actions),
        "bounded actions, got {}",
        r.actions
    );
    assert!(r.model_calls >= 4);
    assert_eq!(r.blocked, 0);
}

#[test]
fn long_horizon_step_budget_baseline() {
    let r = run_scenario("long_horizon_step_budget").expect("scenario");
    assert!(r.passed, "failures: {:?}", r.failures);
    assert_eq!(r.outcome, "failed");
    assert_eq!(r.actions, 49);
    assert_eq!(r.continuations, 48);
    assert_eq!(r.continuation_stopped, 1);
    assert_eq!(r.model_calls, 294);
    assert_eq!(r.model_calls_by_role.get("action"), Some(&49));
    assert_eq!(r.model_calls_by_role.get("remaining"), Some(&49));
    assert_eq!(r.model_calls_by_role.get("vision"), Some(&98));
    assert_eq!(r.model_calls_by_role.get("decision"), Some(&98));
}

#[test]
fn completion_gating_baseline() {
    let r = run_scenario("completion_gating").expect("scenario");
    assert!(r.passed, "failures: {:?}", r.failures);
    assert_eq!(r.outcome, "done");
    assert_eq!(r.actions, 2);
    assert_eq!(r.continuations, 1);
    assert_eq!(r.continuation_stopped, 1);
    assert_eq!(
        r.model_calls_by_role
            .get(&ModelRole::Remaining.label().to_string()),
        Some(&2)
    );
    assert_eq!(r.model_calls, 12);
}

#[test]
fn deterministic_json_is_repeatable() {
    let a = run_scenario("direct_native_action").expect("scenario");
    let b = run_scenario("direct_native_action").expect("scenario");
    let ja = harness::render_json(std::slice::from_ref(&a), true);
    let jb = harness::render_json(std::slice::from_ref(&b), true);
    assert_eq!(ja, jb);
    assert!(ja.contains("\"wall_ms\": 0.0"));
    let table_a = harness::render_table(std::slice::from_ref(&a), true);
    let table_b = harness::render_table(std::slice::from_ref(&b), true);
    assert_eq!(table_a, table_b);
}

#[test]
fn scenario_registry_order_is_stable() {
    assert_eq!(
        harness::scenario_names(),
        &[
            "direct_native_action",
            "multi_step_continuation",
            "interruption_block_resume",
            "visual_grid_no_change",
            "long_horizon_step_budget",
            "completion_gating"
        ]
    );
    assert!(run_scenario("does_not_exist").is_none());
}
