//! Request decoding and argv construction over the existing helper CLIs.
//!
//! Pure logic, shared by the WASM component and host tests. The builders pass
//! options straight through to `staging_ci.py` and `notebook_cloud_run.py`;
//! they only reject malformed requests, not workloads.

use serde::Deserialize;

/// Non-secret plugin configuration. Credentials stay in the host environment;
/// the child inherits whatever manual commands already use.
#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub scripts_root: Option<String>,
    pub python: Option<String>,
    pub max_jobs: Option<u32>,
    pub workbench_root: Option<String>,
    pub max_tasks: Option<u32>,
    pub gpu_headroom_mib: Option<u64>,
    pub gpu_workload_headroom_percent: Option<u32>,
}

impl Config {
    pub fn scripts_root(&self) -> &str {
        self.scripts_root
            .as_deref()
            .unwrap_or("/home/ms02/code/scripts/scripts")
    }

    pub fn python(&self) -> &str {
        self.python.as_deref().unwrap_or("python3")
    }

    pub fn max_jobs(&self) -> u32 {
        self.max_jobs.unwrap_or(32)
    }
}

/// One tagged `UnslothRun` request.
#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub route: String,
    pub task_id: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub pr: Option<u64>,
    #[serde(default)]
    pub staging: Option<String>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub playwright: Option<bool>,
    #[serde(default)]
    pub extra_deps: Option<String>,
    #[serde(default)]
    pub soft_deps: Option<String>,
    #[serde(default)]
    pub pw_script: Option<String>,
    #[serde(default)]
    pub oses: Option<Vec<String>>,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub prs: Option<Vec<String>>,
    #[serde(default)]
    pub dry_run: Option<bool>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub gpu: Option<String>,
    #[serde(default)]
    pub notebooks: Option<Vec<String>>,
    #[serde(default)]
    pub max_steps: Option<u32>,
    #[serde(default)]
    pub grpo_max_steps: Option<u32>,
    #[serde(default)]
    pub per_cell_timeout: Option<u64>,
    #[serde(default)]
    pub wall_timeout: Option<u64>,
    #[serde(default)]
    pub outdir: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub reuse_session: Option<bool>,
    #[serde(default)]
    pub keep_session: Option<bool>,
    #[serde(default)]
    pub non_interactive: Option<bool>,
    #[serde(default)]
    pub quiet: Option<bool>,
    #[serde(default)]
    pub no_smoke_patch: Option<bool>,
    #[serde(default)]
    pub check_auth: Option<bool>,
    #[serde(default)]
    pub list_gpus: Option<bool>,
    #[serde(default)]
    pub env: Option<Vec<String>>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    /// Background jobs (the default) return a job id immediately and keep
    /// running through a retained plugin service.
    #[serde(default)]
    pub background: Option<bool>,
}

/// A resolved child command, ready for `process::start`.
#[derive(Debug)]
pub struct Launch {
    pub program: String,
    pub argv: Vec<String>,
    pub label: String,
    /// Notebook output directory, when the caller supplied one.
    pub outdir: Option<String>,
}

fn option(argv: &mut Vec<String>, flag: &str, value: Option<&str>) {
    if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
        argv.push(flag.to_string());
        argv.push(value.to_string());
    }
}

fn flag(argv: &mut Vec<String>, flag: &str, enabled: Option<bool>) {
    if enabled.unwrap_or(false) {
        argv.push(flag.to_string());
    }
}

fn number(argv: &mut Vec<String>, flag: &str, value: Option<u64>) {
    // Zero means "not provided": the helpers reject step caps below 1, and a
    // zero timeout is never meaningful.
    if let Some(value) = value.filter(|value| *value > 0) {
        argv.push(flag.to_string());
        argv.push(value.to_string());
    }
}

/// Builds the child command for the requested route.
pub fn build(config: &Config, request: &Request) -> Result<Launch, String> {
    match request.route.as_str() {
        "github" => github(config, request),
        "notebook" => notebook(config, request),
        "script" => script(config, request),
        other => Err(format!(
            "route must be github, notebook, or script; got {other:?}"
        )),
    }
}

fn pr_number(request: &Request) -> Result<u64, String> {
    request
        .pr
        .filter(|pr| *pr > 0)
        .ok_or("github actions require a positive pr number".to_string())
}

fn github_label(action: &str, pr: Option<u64>, prs: Option<&Vec<String>>) -> String {
    match action {
        "stage" | "cross-platform" | "runs" | "close" => pr.filter(|pr| *pr > 0).map_or_else(
            || format!("staging {action}"),
            |pr| format!("staging {action} PR {pr}"),
        ),
        "plan" => prs.filter(|prs| !prs.is_empty()).map_or_else(
            || "staging plan".to_string(),
            |prs| format!("staging plan {}", prs.join(",")),
        ),
        _ => format!("staging {action}"),
    }
}

fn github(config: &Config, request: &Request) -> Result<Launch, String> {
    let action = request
        .action
        .as_deref()
        .ok_or("github route requires action: stage, cross-platform, runs, close, plan, or load")?;
    let mut argv = vec![
        format!("{}/pr_review/staging_ci.py", config.scripts_root()),
        action.to_string(),
    ];
    option(&mut argv, "--repo", request.repo.as_deref());
    match action {
        "stage" => {
            argv.push(pr_number(request)?.to_string());
            option(&mut argv, "--staging", request.staging.as_deref());
            option(&mut argv, "--topic", request.topic.as_deref());
            flag(&mut argv, "--dry-run", request.dry_run);
        }
        "cross-platform" => {
            argv.push(pr_number(request)?.to_string());

            option(&mut argv, "--staging", request.staging.as_deref());
            option(&mut argv, "--topic", request.topic.as_deref());
            flag(&mut argv, "--playwright", request.playwright);
            option(&mut argv, "--extra-deps", request.extra_deps.as_deref());
            option(&mut argv, "--soft-deps", request.soft_deps.as_deref());
            option(&mut argv, "--pw-script", request.pw_script.as_deref());
            if let Some(oses) = request.oses.as_ref().filter(|oses| !oses.is_empty()) {
                argv.push("--oses".to_string());
                argv.push(oses.join(","));
            }
            flag(&mut argv, "--dry-run", request.dry_run);
        }
        "runs" | "close" => {
            argv.push(pr_number(request)?.to_string());
            // These resolve their target from the same staging/topic the stage
            // run used; dropping them would query the wrong repo or branch.
            option(&mut argv, "--staging", request.staging.as_deref());
            option(&mut argv, "--topic", request.topic.as_deref());
        }
        "plan" => {
            let prs = request
                .prs
                .as_ref()
                .filter(|prs| !prs.is_empty())
                .ok_or("github plan requires prs (list of PR numbers)")?;
            option(&mut argv, "--prs", Some(&prs.join(",")));
            option(&mut argv, "--staging", request.staging.as_deref());
        }
        "load" => {
            option(&mut argv, "--staging", request.staging.as_deref());
        }
        other => {
            return Err(format!(
                "github action must be stage, cross-platform, runs, close, plan, or load; got {other:?}"
            ));
        }
    }
    Ok(Launch {
        program: config.python().to_string(),
        argv,
        label: github_label(action, request.pr, request.prs.as_ref()),
        outdir: None,
    })
}

fn notebook(config: &Config, request: &Request) -> Result<Launch, String> {
    let backend = request
        .backend
        .as_deref()
        .filter(|backend| !backend.trim().is_empty())
        .unwrap_or("kaggle");
    if !matches!(backend, "kaggle" | "colab") {
        return Err(format!("backend must be kaggle or colab; got {backend:?}"));
    }
    let mut argv = vec![
        format!("{}/notebook_cloud_run.py", config.scripts_root()),
        "--backend".to_string(),
        backend.to_string(),
    ];
    option(&mut argv, "--gpu", request.gpu.as_deref());
    for notebook in request.notebooks.iter().flatten() {
        argv.push(notebook.clone());
    }
    number(&mut argv, "--max-steps", request.max_steps.map(u64::from));
    number(
        &mut argv,
        "--grpo-max-steps",
        request.grpo_max_steps.map(u64::from),
    );
    number(&mut argv, "--per-cell-timeout", request.per_cell_timeout);
    number(&mut argv, "--wall-timeout", request.wall_timeout);
    option(&mut argv, "--outdir", request.outdir.as_deref());
    if backend == "colab" {
        option(&mut argv, "--session", request.session.as_deref());
        flag(&mut argv, "--reuse-session", request.reuse_session);
        flag(&mut argv, "--keep-session", request.keep_session);
    }
    flag(&mut argv, "--non-interactive", request.non_interactive);
    flag(&mut argv, "--quiet", request.quiet);
    flag(&mut argv, "--no-smoke-patch", request.no_smoke_patch);
    flag(&mut argv, "--dry-run", request.dry_run);
    flag(&mut argv, "--check-auth", request.check_auth);
    flag(&mut argv, "--list-gpus", request.list_gpus);
    for pair in request.env.iter().flatten() {
        option(&mut argv, "--env", Some(pair));
    }
    let special = request.check_auth.unwrap_or(false) || request.list_gpus.unwrap_or(false);
    if request.notebooks.as_ref().is_none_or(Vec::is_empty) && !special {
        return Err("notebook route requires notebooks, or check_auth/list_gpus".to_string());
    }
    let label = match (
        request.check_auth.unwrap_or(false),
        request.notebooks.as_deref(),
    ) {
        (true, _) => format!("{backend} auth check"),
        (_, Some([first, ..])) => format!("{backend} notebook {first}"),
        _ => format!("{backend} notebooks"),
    };
    Ok(Launch {
        program: config.python().to_string(),
        argv,
        label,
        outdir: request
            .outdir
            .as_ref()
            .filter(|outdir| !outdir.trim().is_empty())
            .cloned(),
    })
}

fn script(config: &Config, request: &Request) -> Result<Launch, String> {
    let path = request
        .path
        .as_deref()
        .ok_or("script route requires path")?;
    if path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return Err(
            "script path must stay relative to the configured scripts root without '..'"
                .to_string(),
        );
    }
    let file = format!("{}/{path}", config.scripts_root());
    let program = if path.ends_with(".py") {
        config.python().to_string()
    } else {
        file.clone()
    };
    let mut argv = vec![file];
    argv.extend(request.args.iter().flatten().cloned());
    Ok(Launch {
        program,
        argv,
        label: format!("script {path}"),
        outdir: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(json: serde_json::Value) -> Request {
        serde_json::from_value(json).expect("valid request")
    }

    #[test]
    fn runs_and_close_target_the_same_staging_and_topic() {
        let config = Config::default();
        let launch = build(
            &config,
            &request(serde_json::json!({
                "route": "github", "action": "runs", "pr": 6807,
                "staging": "danielhanchen/unsloth-staging-2", "topic": "xplat"
            })),
        )
        .expect("launch");
        assert!(
            launch
                .argv
                .windows(2)
                .any(|pair| pair[0] == "--staging" && pair[1] == "danielhanchen/unsloth-staging-2")
        );
        assert!(
            launch
                .argv
                .windows(2)
                .any(|pair| pair[0] == "--topic" && pair[1] == "xplat")
        );
        let launch = build(
            &config,
            &request(serde_json::json!({
                "route": "github", "action": "close", "pr": 6807, "staging": "danielhanchen/unsloth-staging-2"
            })),
        )
        .expect("launch");
        assert!(
            launch
                .argv
                .windows(2)
                .any(|pair| pair[0] == "--staging" && pair[1] == "danielhanchen/unsloth-staging-2")
        );
    }

    #[test]
    fn labels_cover_prless_actions() {
        let launch = build(
            &Config::default(),
            &request(serde_json::json!({
                "route": "github", "action": "load", "pr": 10999,
                "prs": ["6807"], "topic": "ignored", "dry_run": true
            })),
        )
        .expect("launch");
        assert_eq!(launch.label, "staging load");
        let launch = build(
            &Config::default(),
            &request(serde_json::json!({
                "route": "github", "action": "plan", "prs": ["6807", "6870"]
            })),
        )
        .expect("launch");
        assert_eq!(launch.label, "staging plan 6807,6870");

        let error = build(
            &Config::default(),
            &request(serde_json::json!({
                "route": "github", "action": "stage", "pr": 0
            })),
        )
        .expect_err("zero PR number");
        assert!(error.contains("positive pr"));
    }

    #[test]
    fn cross_platform_supports_os_matrix_and_source_repo() {
        let config = Config::default();
        let launch = build(
            &config,
            &request(serde_json::json!({
                "route": "github", "action": "cross-platform", "pr": 6870,
                "oses": ["ubuntu-24.04-arm", "macos-26"], "repo": "unslothai/unsloth_zoo"
            })),
        )
        .expect("launch");
        assert!(
            launch
                .argv
                .windows(2)
                .any(|pair| pair[0] == "--oses" && pair[1] == "ubuntu-24.04-arm,macos-26")
        );
        assert!(
            launch
                .argv
                .windows(2)
                .any(|pair| pair[0] == "--repo" && pair[1] == "unslothai/unsloth_zoo")
        );
    }

    #[test]
    fn cross_platform_preserves_staging_and_topic() {
        let launch = build(
            &Config::default(),
            &request(serde_json::json!({
                "route": "github", "action": "cross-platform", "pr": 6870,
                "staging": "wasimysaid/unsloth", "topic": "ui-check"
            })),
        )
        .expect("launch");
        assert!(
            launch
                .argv
                .windows(2)
                .any(|pair| { pair[0] == "--staging" && pair[1] == "wasimysaid/unsloth" })
        );
        assert!(
            launch
                .argv
                .windows(2)
                .any(|pair| pair[0] == "--topic" && pair[1] == "ui-check")
        );
    }

    #[test]
    fn plan_requires_prs_and_load_needs_nothing() {
        let error = build(
            &Config::default(),
            &request(serde_json::json!({"route": "github", "action": "plan"})),
        )
        .expect_err("plan without prs");
        assert!(error.contains("prs"));
        let launch = build(
            &Config::default(),
            &request(serde_json::json!({
                "route": "github", "action": "plan", "prs": ["6807", "6870"]
            })),
        )
        .expect("plan");
        assert!(
            launch
                .argv
                .windows(2)
                .any(|pair| pair[0] == "--prs" && pair[1] == "6807,6870")
        );
        build(
            &Config::default(),
            &request(serde_json::json!({"route": "github", "action": "load"})),
        )
        .expect("load");
    }

    #[test]
    fn github_stage_builds_staging_argv() {
        let config = Config::default();
        let launch = build(
            &config,
            &request(serde_json::json!({
                "route": "github", "action": "stage", "pr": 6807,
                "staging": "danielhanchen/unsloth-staging-2", "dry_run": true
            })),
        )
        .expect("launch");
        assert_eq!(launch.program, "python3");
        assert_eq!(
            launch.argv,
            vec![
                "/home/ms02/code/scripts/scripts/pr_review/staging_ci.py",
                "stage",
                "6807",
                "--staging",
                "danielhanchen/unsloth-staging-2",
                "--dry-run",
            ]
        );
    }

    #[test]
    fn cross_platform_passes_playwright_and_deps() {
        let config = Config::default();
        let launch = build(
            &config,
            &request(serde_json::json!({
                "route": "github", "action": "cross-platform", "pr": 6870,
                "playwright": true, "pw_script": "tests/studio/playwright_ui_font_scale.py"
            })),
        )
        .expect("launch");
        assert!(launch.argv.contains(&"--playwright".to_string()));
        assert!(launch.argv.windows(2).any(|pair| pair[0] == "--pw-script"
            && pair[1] == "tests/studio/playwright_ui_font_scale.py"));
    }

    #[test]
    fn github_requires_pr_number() {
        let error = build(
            &Config::default(),
            &request(serde_json::json!({"route": "github", "action": "runs"})),
        )
        .expect_err("missing pr");
        assert!(error.contains("pr"));
    }

    #[test]
    fn notebook_kaggle_defaults_and_report() {
        let config = Config::default();
        let launch = build(
            &config,
            &request(serde_json::json!({
                "route": "notebook", "backend": "kaggle", "gpu": "T4x2",
                "notebooks": ["Llama3.1_(8B)-Alpaca.ipynb"],
                "max_steps": 5, "wall_timeout": 1800, "outdir": "/tmp/runs"
            })),
        )
        .expect("launch");
        assert_eq!(
            launch.argv[0],
            "/home/ms02/code/scripts/scripts/notebook_cloud_run.py"
        );
        assert!(launch.argv.contains(&"--backend".to_string()));
        assert!(launch.argv.contains(&"kaggle".to_string()));
        assert!(launch.argv.contains(&"T4x2".to_string()));
        assert!(
            launch
                .argv
                .contains(&"Llama3.1_(8B)-Alpaca.ipynb".to_string())
        );
        assert!(launch.argv.windows(2).any(|pair| pair[0] == "--max-steps"));
        assert_eq!(launch.outdir.as_deref(), Some("/tmp/runs"));
    }

    #[test]
    fn empty_defaults_and_kaggle_colab_fields_are_omitted() {
        let launch = build(
            &Config::default(),
            &request(serde_json::json!({
                "route": "notebook", "backend": "", "gpu": "",
                "notebooks": ["Llama3.1_(8B)-Alpaca.ipynb"],
                "outdir": "", "session": "", "reuse_session": true,
                "keep_session": true, "env": [""]
            })),
        )
        .expect("launch");
        assert_eq!(
            launch.argv,
            vec![
                "/home/ms02/code/scripts/scripts/notebook_cloud_run.py",
                "--backend",
                "kaggle",
                "Llama3.1_(8B)-Alpaca.ipynb"
            ]
        );
        assert_eq!(launch.outdir, None);
    }

    #[test]
    fn colab_session_fields_remain_explicitly_available() {
        let launch = build(
            &Config::default(),
            &request(serde_json::json!({
                "route": "notebook", "backend": "colab", "gpu": "T4",
                "notebooks": ["smoke.ipynb"], "session": "review-vm",
                "reuse_session": true, "keep_session": true
            })),
        )
        .expect("launch");
        assert!(
            launch
                .argv
                .windows(2)
                .any(|pair| pair[0] == "--session" && pair[1] == "review-vm")
        );
        assert!(launch.argv.contains(&"--reuse-session".to_string()));
        assert!(launch.argv.contains(&"--keep-session".to_string()));
    }

    #[test]
    fn notebook_requires_notebooks_or_special() {
        let error = build(
            &Config::default(),
            &request(serde_json::json!({"route": "notebook"})),
        )
        .expect_err("missing notebooks");
        assert!(error.contains("notebooks"));
        build(
            &Config::default(),
            &request(serde_json::json!({"route": "notebook", "check_auth": true})),
        )
        .expect("auth check alone is valid");
    }

    #[test]
    fn notebook_rejects_unknown_backend() {
        let error = build(
            &Config::default(),
            &request(serde_json::json!({
                "route": "notebook", "backend": "lambda", "notebooks": ["x.ipynb"]
            })),
        )
        .expect_err("bad backend");
        assert!(error.contains("kaggle or colab"));
    }

    #[test]
    fn script_builds_relative_python_command() {
        let config = Config::default();
        let launch = build(
            &config,
            &request(serde_json::json!({
                "route": "script", "path": "github_review/some_helper.py", "args": ["--fast"]
            })),
        )
        .expect("launch");
        assert_eq!(launch.program, "python3");
        assert_eq!(
            launch.argv[0],
            "/home/ms02/code/scripts/scripts/github_review/some_helper.py"
        );
        assert_eq!(launch.argv[1], "--fast");
    }

    #[test]
    fn script_rejects_escape_and_absolute_paths() {
        for path in ["/etc/passwd", "../outside.py", "a/../../b.sh"] {
            let error = build(
                &Config::default(),
                &request(serde_json::json!({"route": "script", "path": path})),
            )
            .expect_err(path);
            assert!(error.contains("relative"), "{path}: {error}");
        }
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let error = serde_json::from_str::<Request>(
            r#"{"route": "script", "path": "x.sh", "shell": true}"#,
        )
        .expect_err("unknown field");
        let error = format!("{error}");
        assert!(error.contains("unknown field"), "{error}");
    }

    #[test]
    fn config_defaults() {
        let config = Config::default();
        assert_eq!(config.scripts_root(), "/home/ms02/code/scripts/scripts");
        assert_eq!(config.python(), "python3");
        assert_eq!(config.max_jobs(), 32);
    }
}
