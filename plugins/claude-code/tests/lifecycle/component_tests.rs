// Appended to component.rs by lifecycle.py, so tests exercise the production
// lifecycle methods with real host-owned processes and WIT streams.
use mimir_plugin_sdk::{
    exports::{frontend, service_handler},
    raw::{plugin_services, session_control},
};

struct LifecycleTests;

thread_local! {
    static TEST_PROVIDER: RefCell<Option<provider_catalog::Registration>> = const { RefCell::new(None) };
    static TEST_RUN: RefCell<Option<Rc<Run>>> = const { RefCell::new(None) };
}
impl mimir_plugin_sdk::exports::lifecycle::Guest for LifecycleTests {
    async fn activate(context: &CallContext) {
        regression_activate(context).await;
        let registration = provider_catalog::add(
            "claude-lifecycle-test".into(),
            vec![model_runtime::Model {
                id: "sink".into(),
                name: None,
                context_window: Some(32000),
                max_output_tokens: Some(100),
                capabilities: model_runtime::Capabilities {
                    streaming: true,
                    tool_use: false,
                    vision: false,
                    thinking: false,
                    system_prompt: false,
                    caching: false,
                },
            }],
        )
        .await
        .unwrap();
        TEST_PROVIDER.with(|slot| *slot.borrow_mut() = Some(registration));
    }
}

impl provider_handler::Guest for LifecycleTests {
    fn get_provider() -> mimir_plugin_sdk::raw::provider_handlers::Provider {
        mimir_plugin_sdk::raw::provider_handlers::Provider::new()
    }
    async fn infer(
        _: &mimir_plugin_sdk::raw::provider_handlers::Provider,
        _: &CallContext,
        _: provider_handler::Invocation,
        _: ai::ModelRequest,
    ) -> Result<provider_handler::Response, String> {
        let run = TEST_RUN.with(|slot| slot.borrow().as_ref().unwrap().clone());
        let handle = regression_open_sink(&run).await.unwrap();
        std::fs::write("sink-open", "ready").unwrap();
        let config: Value = serde_json::from_str(&plugin_runtime::configuration()).unwrap();
        if config["case"] == "suspended-sink" {
            // Keep the old reader in this callback until retirement begins.
            // Once returned across the host boundary, its outcome is consumed
            // and the suspended open_sink must reject the now-retired run.
            clock::wait_for(250_000_000).await;
        }
        Ok(handle.response())
    }
}

async fn hosted_sink(context: &CallContext, run: &Rc<Run>) -> (session_control::Session, String) {
    TEST_RUN.with(|slot| *slot.borrow_mut() = Some(run.clone()));
    let cwd = mimir_plugin_sdk::raw::host_paths::to_host(
        &std::env::current_dir().unwrap().to_string_lossy(),
    )
    .unwrap();
    let session = session_control::create(
        context,
        cwd,
        session_control::ConfigurationChange {
            provider: Some("claude-lifecycle-test".into()),
            model: Some("sink".into()),
            reasoning: None,
            mode: Some(session_control::Mode::Build),
        },
    )
    .await
    .unwrap();
    let request = session
        .prompt(
            context,
            session_control::Input {
                text: "offline stream regression".into(),
                images: Vec::new(),
                skills: Vec::new(),
            },
            session_control::Delivery::Start,
        )
        .await
        .unwrap();
    wait_for_marker(context, "sink-open").await;
    (session, request)
}
async fn slow_run(context: &CallContext, key: &str) -> Rc<Run> {
    async fn start(context: &CallContext) -> process::Running {
        process::start(context, &process::StartOptions {
            program: "python3".into(),
            arguments: vec!["-u".into(), "-c".into(),
                "import signal,time,sys\ndef stop(*_):\n time.sleep(0.6)\n sys.exit(0)\nsignal.signal(signal.SIGTERM,stop)\nprint('ready',flush=True)\nwhile True: time.sleep(1)".into()],
            working_directory: None,
            environment: Vec::new(),
        }, None).unwrap()
    }
    let first = start(context).await;
    let second = start(context).await;
    // Synchronize handler installation; cancellation must genuinely suspend.
    async fn ready(mut output: process::Output) {
        let (_, bytes) = output.data.read(Vec::with_capacity(32)).await;
        assert_eq!(bytes, b"ready\n");
    }
    futures::join!(ready(first.stdout), ready(second.stdout));
    let (first_stdin, _) = wit_stream::new();
    let (second_stdin, _) = wit_stream::new();
    Rc::new(Run::new(
        key.into(),
        first.child,
        second.child,
        first_stdin,
        second_stdin,
    ))
}

impl frontend::Guest for LifecycleTests {
    async fn run(context: &CallContext) -> Result<(), String> {
        let config: Value = serde_json::from_str(&plugin_runtime::configuration()).unwrap();
        match config["case"].as_str().unwrap() {
            "transitions" => {
                let engine = Rc::new(Engine::default());
                let old = slow_run(context, "same-key").await;
                let first = slow_run(context, "same-key").await;
                let second = slow_run(context, "same-key").await;
                engine.insert("same-key", old.clone());
                let replace_first = async {
                    let _transition = regression_transition(&engine, "same-key").await;
                    engine.retire("same-key").await;
                    clock::wait_for(150_000_000).await;
                    engine.insert("same-key", first.clone());
                };
                let replace_second = async {
                    clock::wait_for(50_000_000).await;
                    let _transition = regression_transition(&engine, "same-key").await;
                    engine.retire("same-key").await;
                    engine.insert("same-key", second.clone());
                };
                futures::join!(replace_first, replace_second);
                let current = engine.lookup("same-key").unwrap();
                let correct = Rc::ptr_eq(&current, &second) && first.retired();
                futures::join!(
                    old.retire("test over"),
                    first.retire("test over"),
                    second.retire("test over")
                );
                assert!(
                    correct,
                    "concurrent replacement overwrote a newer run without retiring it"
                );
            }
            "cancelled-retirement" => {
                let engine = Engine::default();
                let run = slow_run(context, "cancelled-retirement").await;
                engine.insert("cancelled-retirement", run.clone());
                assert!(
                    engine
                        .retire("cancelled-retirement")
                        .now_or_never()
                        .is_none()
                );
                let retained = engine.lookup("cancelled-retirement").is_some();
                // A new admission must still be able to join the shared cleanup
                // after the old waiter was dropped by callback cancellation.
                engine.retire("cancelled-retirement").await;
                run.retire("test over").await;
                assert!(
                    retained,
                    "cancelled retirement hid unfinished process cleanup"
                );
                assert!(engine.lookup("cancelled-retirement").is_none());
            }
            "retired-sink" => {
                let run = slow_run(context, "retired-sink").await;
                run.retire("already retired").await;
                assert!(
                    regression_open_sink(&run).await.is_none(),
                    "retired run accepted an orphaned sink"
                );
            }
            "suspended-sink" => {
                let run = slow_run(context, "suspended-sink").await;
                // Readers must cross the host boundary: Wasmtime does not
                // support intra-component reads of non-numeric WIT payloads.
                let first = hosted_sink(context, &run).await;
                let opening = regression_open_sink(&run);
                let retiring = run.retire("retired during superseded completion");
                let (opened, ()) = futures::join!(opening, retiring);
                let _ = first.0.cancel_request(context, first.1.clone()).await;
                drop(first);
                assert!(
                    opened.is_none(),
                    "sink admission survived retirement during suspension"
                );
                assert!(
                    run.state.borrow().sink.is_none(),
                    "retirement left a sink behind"
                );
            }
            "suspended-write" => {
                let run = slow_run(context, "suspended-write").await;
                let handle = hosted_sink(context, &run).await;
                let writing = async {
                    for _ in 0..256 {
                        run.write_event(ai::ModelStreamEvent::Ping).await;
                        if run.retired() {
                            break;
                        }
                    }
                };
                let retiring = run.retire("retired during stream write");
                futures::join!(writing, retiring);
                let _ = handle.0.cancel_request(context, handle.1.clone()).await;
                drop(handle);
                assert!(
                    run.state.borrow().sink.is_none(),
                    "suspended event write resurrected a retired sink"
                );
            }
            "native-cancel" => {
                let service =
                    plugin_services::start_service("native-cancel", &json::encode(Value::Null))?;
                wait_for_marker(context, "native-started").await;
                service.stop().await?;
            }
            case => panic!("unknown lifecycle case: {case}"),
        }
        context.emit_diagnostic(
            plugin_runtime::Severity::Info,
            "claude.lifecycle.regression",
            "passed",
        )?;
        Ok(())
    }
}

async fn wait_for_marker(_: &CallContext, marker: &str) {
    for _ in 0..100 {
        if std::fs::metadata(marker).is_ok() {
            return;
        }
        clock::wait_for(20_000_000).await;
    }
    panic!("marker did not appear: {marker}");
}

impl service_handler::Guest for LifecycleTests {
    async fn run(context: &CallContext, _: String, _: ai::JsonValue) -> Result<(), String> {
        regression_native(context).await;
        assert!(
            std::fs::metadata("native-cleaned").is_ok(),
            "native callback returned before cancelled process cleanup completed"
        );
        context.emit_diagnostic(
            plugin_runtime::Severity::Info,
            "claude.lifecycle.native-returned",
            "callback returned",
        )?;
        Ok(())
    }
}

mimir_plugin_sdk::export_raw!(LifecycleTests, frontend, service_handler, provider_handler);
