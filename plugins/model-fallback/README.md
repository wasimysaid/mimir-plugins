# Mimir model fallback

A runtime-scoped virtual model provider for Mimir. Each virtual model owns an
explicit ordered list of qualified `provider/model` candidates. Retryable
provider failures advance to the next candidate; a successful candidate is
stored in global Plugin State and becomes the first candidate for later calls.

The plugin never mixes output from different providers. It buffers one candidate
response until that candidate reaches a terminal outcome, then either publishes
the successful response or discards it before trying the next candidate. The
buffer is bounded to 100,000 events and 16 MiB. This preserves complete tool-call
and response boundaries at the cost of delaying visible streaming until the
candidate completes.

## Configuration

Plugin configuration is supplied through the ordinary global Mimir
`settings.json` entry:

```json
{
  "plugins": {
    "dev.mimir.model-fallback": {
      "config": {
        "providerId": "fallback",
        "fallbackOnFatal": false,
        "models": {
          "glm-5.3": {
            "name": "GLM 5.3 (automatic fallback)",
            "candidates": [
              "custom-the-deep/glm-5.3",
              "custom-vu/z-ai/glm-5.3",
              "custom-vu/dashscope/glm-5.3",
              "alibaba/glm-5.3"
            ],
            "contextWindow": 1000000,
            "maxOutputTokens": 131072,
            "capabilities": {
              "streaming": true,
              "toolUse": true,
              "vision": false,
              "thinking": true,
              "systemPrompt": true,
              "caching": false
            }
          }
        }
      }
    }
  }
}
```

A model can also use the short array form when default capabilities and unknown
limits are acceptable:

```json
{"models":{"glm-5.3":["provider-a/glm-5.3","provider-b/glm-5.3"]}}
```

Candidate IDs must be qualified, unique, and outside the virtual provider itself.
At least two candidates are required.

### Failure policy

- `retryable`: try the next candidate when one remains;
- `context_overflow`: stop so Mimir can apply its normal context recovery;
- `fatal`: stop by default; `fallbackOnFatal: true` enables aggressive fallback;
- cancellation or deadline: stop immediately;
- success: publish the complete response and save that candidate globally.

Because Mimir intentionally sanitizes provider failures, fatal errors can combine
authentication, quota, invalid-request, and content-policy failures. Keep
`fallbackOnFatal` disabled unless routing all of those failures is intentional.

## Build and package

```sh
cargo test --locked
cargo build --locked --target wasm32-wasip2 --release
mkdir -p dist
cp mimir-plugin.toml dist/
cp target/wasm32-wasip2/release/mimir_model_fallback.wasm dist/plugin.wasm
mimir plugin check dist
mimir plugin install dist
```

After installation or configuration changes, start Mimir and run `/plugins reload`
while idle. Select `fallback/glm-5.3` in `/model`. The selected Mimir model remains
the virtual model; Plugin State records only its preferred backing candidate.

Reset all saved preferences with:

```sh
mimir plugin-state purge --scope global dev.mimir.model-fallback
```

## Host requirement

This plugin imports both the runtime Model Provider Catalog and invocation-scoped
Model Runtime. The host must support resolving nested model inference through the
exact session that invoked the provider callback. Older Mimir builds that do not
provide that bridge cannot activate this plugin.
