//! Regression coverage for model-visible helper/remote completion separation.
#[test]
fn component_does_not_label_helper_exit_as_workload_success() {
    let source = include_str!("../src/component.rs");
    assert!(!source.contains("if status.success { \"passed\" }"));
    assert!(!source.contains("format!(\"succeeded (exit"));
    assert!(source.contains("evidence.render()"));
}
