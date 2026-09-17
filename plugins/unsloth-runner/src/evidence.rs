//! Model-visible evidence boundaries: local helper exit is not a remote verdict.
use crate::plan::Request;

pub const CONTRACT: &str = "Helper completion is not remote workload success. Auth checks, GPU listing and dry runs are preflight only; if live work was requested, run it within authorized safety/budget limits and collect current-run evidence. After staging, inspect runs with the same pr/repo/staging/topic and collect terminal conclusions and logs before normal close. Intentional abandonment for safety, budget, user cancellation or external blockers permits cleanup with incomplete checks recorded, available evidence preserved, and remote cancellation explicitly verified (or inability to verify reported). Do not wait or spend indefinitely. Local cancellation does not confirm remote cancellation.";

const CLEANUP: &str = "Do not close during normal validation while runs are queued/in_progress or evidence is missing. For intentional abandonment due to safety, budget, user cancellation or external blockers, record incomplete checks and the reason, preserve available evidence, cancel active remote work and explicitly verify remote cancellation (or report inability to verify and any remaining active/billable resources), then clean up without claiming success. Do not wait or spend indefinitely.";

#[derive(Debug, Clone)]
pub struct Evidence {
    state: &'static str,
    next: String,
}

impl Evidence {
    pub fn for_request(request: &Request) -> Self {
        let (state, next) = match request.route.as_str() {
            "github" => match request.action.as_deref() {
                Some("stage" | "cross-platform") if request.dry_run == Some(true) => (
                    "preflight_only",
                    "No remote execution is proved by this dry run. If live CI was requested, repeat without dry_run, then inspect runs.".into(),
                ),
                Some("stage" | "cross-platform" | "runs") => {
                    let mut followup = serde_json::json!({
                        "route": "github", "action": "runs", "pr": request.pr,
                        "background": false
                    });
                    for (key, value) in [
                        ("repo", request.repo.as_deref()),
                        ("staging", request.staging.as_deref()),
                        ("topic", request.topic.as_deref()),
                    ] {
                        if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
                            followup[key] = value.into();
                        }
                    }
                    ("unverified", format!("Inspect {followup}; collect exact run URLs/IDs, tested revision, terminal conclusions and relevant logs/artifacts. A staging helper exit or runs query exit is not a CI verdict. {CLEANUP}"))
                }
                Some("close") => ("cleanup_only", format!("Closing staging is cleanup, not validation; missing evidence remains unverified. {CLEANUP}")),
                _ => ("preflight_only", "Planning/load output is not CI execution. Launch requested live work and collect terminal remote evidence.".into()),
            },
            "notebook" if request.dry_run == Some(true)
                || request.check_auth == Some(true)
                || request.list_gpus == Some(true) => (
                    "preflight_only",
                    "Auth/list-GPU/dry-run output is not GPU execution. If live validation was requested, run notebooks without these flags, use a fresh absolute outdir, then inspect current-run report.json and logs.".into(),
                ),
            "notebook" => ("unverified", format!(
                "Inspect current-run report.json and logs at {}; verify backend run ID, requested notebooks, revision, GPU execution and per-notebook verdicts. TIMEOUT/NO_RESULT are infrastructure outcomes, not passes or notebook failures. Do not reuse saved losses or an old report as evidence.",
                request.outdir.as_deref().filter(|path| !path.trim().is_empty()).unwrap_or("the helper-reported output directory (not supplied; use a fresh absolute outdir next time)")
            )),
            _ => ("unverified", "Generic helper exit is not a workload verdict. Inspect the helper-specific current-run remote results and artifacts; preflight output does not establish live execution.".into()),
        };
        Self { state, next }
    }

    pub fn render(&self) -> String {
        format!(
            "remote_evidence: {} (not automatically certified by this plugin)\nnext_action: {}\n",
            self.state, self.next
        )
    }
}

/// The success bit describes only the process, including for read-only helpers.
pub fn helper_exit(success: bool, code: Option<i32>) -> String {
    format!(
        "helper {} (exit {})",
        if success { "completed" } else { "failed" },
        code.unwrap_or(-1)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn evidence(value: Value) -> String {
        Evidence::for_request(&serde_json::from_value(value).unwrap()).render()
    }

    fn followup(value: Value) -> Value {
        let text = evidence(value);
        let json = text
            .split("Inspect ")
            .nth(1)
            .unwrap()
            .split("; collect")
            .next()
            .unwrap();
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn followup_omits_absent_or_blank_optional_strings() {
        for options in [json!({}), json!({"repo":"", "staging":"  ", "topic":"\t"})] {
            let mut request = json!({"route":"github", "action":"stage", "pr":9872});
            request
                .as_object_mut()
                .unwrap()
                .extend(options.as_object().unwrap().clone());
            let generated = followup(request);
            assert_eq!(
                generated,
                json!({"route":"github", "action":"runs", "pr":9872, "background":false})
            );
            let decoded: Request = serde_json::from_value(generated).unwrap();
            crate::plan::build(&crate::plan::Config::default(), &decoded).unwrap();
        }
    }

    #[test]
    fn followup_provided_targets_are_schema_strings_and_deserialize() {
        let generated = followup(json!({"route":"github", "action":"stage", "pr":9872,
            "repo":"owner/source", "staging":"owner/staging-2", "topic":"xplat"}));
        for (key, expected) in [
            ("repo", "owner/source"),
            ("staging", "owner/staging-2"),
            ("topic", "xplat"),
        ] {
            assert_eq!(generated[key].as_str(), Some(expected));
        }
        let decoded: Request = serde_json::from_value(generated).unwrap();
        crate::plan::build(&crate::plan::Config::default(), &decoded).unwrap();
    }

    #[test]
    fn auth_listing_and_dry_run_never_prove_gpu_work_even_with_notebooks() {
        for flag in ["check_auth", "list_gpus", "dry_run"] {
            let mut request = json!({"route":"notebook", "notebooks":["train.ipynb"]});
            request[flag] = json!(true);
            let text = evidence(request);
            assert!(text.contains("preflight_only"));
            assert!(text.contains("run notebooks without these flags"));
        }
    }

    #[test]
    fn github_followup_preserves_target_and_requires_results_before_cleanup() {
        for action in ["stage", "cross-platform", "runs"] {
            let text = evidence(json!({"route":"github", "action":action, "pr":9872,
                "repo":"owner/source", "staging":"owner/staging-2", "topic":"xplat"}));
            for expected in [
                "unverified",
                "9872",
                "owner/source",
                "owner/staging-2",
                "xplat",
                "terminal conclusions",
                "Do not close",
            ] {
                assert!(text.contains(expected), "{text}");
            }
        }
    }

    #[test]
    fn dry_ci_and_cleanup_are_not_validation() {
        assert!(
            evidence(json!({"route":"github","action":"stage","dry_run":true}))
                .contains("preflight_only")
        );
        assert!(evidence(json!({"route":"github","action":"close"})).contains("cleanup_only"));
    }

    #[test]
    fn live_notebook_and_generic_scripts_require_current_evidence() {
        let text = evidence(json!({"route":"notebook","outdir":"/tmp/fresh", "check_auth":false}));
        for expected in [
            "unverified",
            "/tmp/fresh",
            "TIMEOUT/NO_RESULT",
            "old report",
        ] {
            assert!(text.contains(expected));
        }
        assert!(
            evidence(
                json!({"route":"script","path":"notebook_cloud_run.py","args":["--check-auth"]})
            )
            .contains("preflight output does not establish live execution")
        );
    }

    #[test]
    fn abandonment_is_bounded_and_never_claims_success() {
        for action in ["stage", "runs", "close"] {
            let text = evidence(json!({"route":"github", "action":action, "pr":9872}));
            for required in [
                "intentional abandonment",
                "safety, budget, user cancellation or external blockers",
                "record incomplete checks",
                "preserve available evidence",
                "explicitly verify remote cancellation",
                "report inability to verify",
                "without claiming success",
                "Do not wait or spend indefinitely",
            ] {
                assert!(text.contains(required), "{text}");
            }
        }
        assert!(!CONTRACT.contains("Never close"));
        assert!(CONTRACT.contains("Intentional abandonment"));
    }

    #[test]
    fn zero_exit_is_only_helper_completion() {
        assert_eq!(helper_exit(true, Some(0)), "helper completed (exit 0)");
        assert_eq!(helper_exit(false, Some(2)), "helper failed (exit 2)");
        assert_eq!(helper_exit(false, None), "helper failed (exit -1)");
    }
}
