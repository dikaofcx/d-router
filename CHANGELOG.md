# Changelog

## Unreleased

- Rebuilt the dashboard shell around a blue Liquid Glass design inspired by 9Router: glass sidebar with window dots, grouped pill navigation, page header, command palette, responsive mobile drawer, and a light/dark theme toggle persisted in the browser. The Rust binary serves the new `blue-theme.css` asset; all state and actions still use the existing Rust admin API.
- Replaced the raw provider model-mapping textarea with a structured custom-model editor. Each row edits a public alias, upstream model ID, optional max output tokens, and capability pills (`tools`, `streaming`, `structured_output`, `embeddings`, `images`, `reasoning_continuity`, `text_to_speech`, `speech_to_text`). An `Unknown` pill preserves legacy fallback mappings, unchecking every pill writes `| -`, and rows can be added or removed without remembering the text syntax. Provider rows expose a `+ Model` shortcut that opens the builder and adds a row.
- Added native Rust model-management endpoints: `POST /api/providers/{id}/models` (add/upsert/rename one mapping), `DELETE /api/providers/{id}/models?alias=...`, and `POST /api/providers/{id}/models/test` (one bounded OpenAI-compatible chat request with `max_tokens: 5`). The dashboard custom-model dialog uses these endpoints instead of rewriting the whole provider payload. Combo references block rename/delete, duplicate aliases are rejected, and per-provider mappings are capped at 512.
- Verified UI: all 65 Node tests, JavaScript syntax, and HTML ID parsing passed. A headless Chromium audit covered all 16 dashboard routes, provider/account/combo/client-key dialogs, light/dark theme switching, mobile drawer and scrim, and no page-level horizontal overflow. The custom-model add, rename, and remove flow was exercised end-to-end through the new Rust endpoints; live model testing is covered by a local mock only.
- Added native OpenAI-compatible `POST /v1/audio/transcriptions`, gated by explicit `speech_to_text` mapping capability and managed-key `audio_transcription` scope. Accepts bounded `multipart/form-data` uploads, validates known transcription fields, remaps the public model alias to the upstream model, and passes the provider response through with its safe content type.
- Bounds: 25 MiB audio file, 16 MiB upstream response, 4,000-character prompt, 32 multipart fields, `temperature` 0–1, and up to two `timestamp_granularities[]` for `verbose_json`. Unsupported fields and formats are rejected before network access. Only OpenAI-compatible providers are eligible; Fusion is rejected. Endpoint/account/provider fallback only advances on HTTP 401/403/404/429; transport errors, HTTP 5xx, empty responses, and oversized responses are not retried to avoid duplicate transcription.
- Verified offline/mock: 104 library tests, 437 binary tests, and 65 frontend tests; Rust formatting, strict all-target Clippy, JavaScript syntax, HTML parsing, and `git diff --check` passed. Mock coverage includes multipart field mapping, content-type preservation, capability and managed-key gating, invalid-input rejection, 429 fallback, non-retry of ambiguous 5xx, and oversized responses. No live speech-to-text provider request has been made.

## v0.1.23

- Added native OpenAI-compatible `POST /v1/audio/speech`, gated by explicit `text_to_speech` mapping capability and managed-key `audio_speech` scope. Supports bounded raw audio or JSON/base64 output, request validation, model/account routing, endpoint fallback only on 401/403/404/429, a 50 MiB response cap, and no-store responses.
- Verified offline/mock: 102 library tests, 429 binary tests, and 65 frontend tests; Rust formatting, strict all-target Clippy, JavaScript syntax, HTML parsing, and `git diff --check` passed. Route mocks cover request mapping, raw/JSON responses, capability and managed-key gating, safe fallback, non-retry of ambiguous 5xx, and oversized upstream output. No live TTS provider request has been verified.
- Separate live smoke through the v0.1.23 binary sent one minimal request to Gemini 3.5 Flash Lite and received HTTP 200 with `OK`; this confirms general provider routing only, not `/v1/audio/speech`, which remains mock-tested.
- Published [GitHub Release v0.1.23](https://github.com/dikaofcx/d-router/releases/tag/v0.1.23) from commit `b683273d35945aeb5ca89efd3c835adfd263a36f`; [tag workflow 48673912244](https://github.com/dikaofcx/d-router/actions/runs/48673912244) succeeded. Six native targets passed CI tests, builds, and executable smoke; Linux x86_64 also passed strict Clippy and frontend tests. Termux ARM64 was cross-built and packaged, not tested on a physical device. All seven archives and seven `.sha256` sidecars matched, and all 14 GitHub asset SHA-256 digests were verified.

## v0.1.22

- Added native per-target enabled/paused controls for named combo models. Legacy configuration and API payloads that omit `enabled` default to `true`; paused entries remain visible in their configured order but are omitted from routing.
- Strict continues to use only the first configured target and never promotes a later target. Fusion uses the last enabled target as judge and requires at least two enabled, routable panels plus an enabled, routable judge. Model discovery, access-scoped catalogs, overview counts, diagnostics, and the dashboard editor reflect that routeability.
- Verified offline/mock: 102 library tests, 425 binary tests, and 65 frontend tests; Rust formatting, strict all-target Clippy, JavaScript syntax, HTML parsing, and `git diff --check` passed. The pause behavior itself has not been provider-live tested.
- Separate live-routing smoke through the local v0.1.22 release binary sent one minimal OpenAI-compatible request to Gemini and received HTTP 200 with assistant text `OK`; this confirms general provider routing only, not per-target pause behavior.
- Published [GitHub Release v0.1.22](https://github.com/dikaofcx/d-router/releases/tag/v0.1.22) from commit `4a26e727dc4c5be47a228b0957043c3bde387189`; [tag workflow 48667364248](https://github.com/dikaofcx/d-router/actions/runs/48667364248) succeeded. Six native targets passed CI format/tests and executable smoke; Linux x86_64 also passed strict Clippy and all 65 frontend tests. Termux ARM64 was cross-built and packaged, not run on-device. All seven archives and seven `.sha256` sidecars matched, and all 14 GitHub asset SHA-256 digests were verified.

## v0.1.21

- Added native Rust round-robin combo `sticky_limit`: each capability-ranked target can be the starting target for 1–1,000 consecutive requests (default 1), then rotation advances. Ordinary fallback within each request is unchanged; the feature adds no provider calls.
- Old config files default to 1. New API writes validate the inclusive 1–1,000 range, and updates from older clients that omit the field preserve an existing round-robin value. Rotation cursors are in-memory, independent per combo/capability rank, and reset on combo edit/delete or process restart. The dashboard exposes the control only for round-robin and previews the fallback behavior.
- Verified offline/mock: 102 library tests, 421 binary tests, 63 frontend tests, Rust formatting, strict all-target Clippy, JavaScript syntax, and `git diff --check` passed. Sticky-limit behavior is mock-tested; no live provider request exercised this feature.
- Separate live-routing smoke through the local v0.1.21 release binary sent one minimal Gemini request and received HTTP 200 with `OK`; this confirms general routing only, not `sticky_limit`. The Linux x86_64 archive checksum passed, and the extracted package passed health checks and all 16 dashboard-route smoke tests.
- Published [GitHub Release v0.1.21](https://github.com/dikaofcx/d-router/releases/tag/v0.1.21) from commit `8366fbb056ec918718a933f9fd4e645d0f26c913`; [tag workflow 48659466379](https://github.com/dikaofcx/d-router/actions/runs/48659466379) succeeded after rerunning a cancelled macOS ARM64 job. All six native targets passed CI tests and executable smoke; Linux x86_64 also passed strict Clippy and frontend tests. Termux ARM64 was cross-built and packaged, not run on-device. All seven archives and seven `.sha256` sidecars matched, and all 14 GitHub asset SHA-256 digests were verified.

## v0.1.20

- Added opt-in `session_sticky` combo routing. Chat Completions, legacy Completions, Responses, and Anthropic Messages can pass `X-D-Router-Session-ID`; when the combo uses this strategy, D-router prefers that session's last successful eligible member. Without a valid header, configured order and ordinary fallback are preserved. Clients must send the header themselves.
- Session state stores only a process-keyed hash, is isolated by managed API key, and is kept in memory with a 2-hour idle TTL and 5,000-entry cap. Failed provider attempts clear the remembered target before normal fallback; combo replacement/deletion invalidates related state. State resets on process restart. Concurrent requests are not serialized, so whichever successful request finishes last can update the remembered member. If a client disconnects before a stream emits an error item, the remembered target may remain until TTL.
- This is a bounded native subset, not 9Router System One confidence selection, Strict Lock, or Per-Turn policy parity. The sticky routing and fallback lifecycle were tested with local mocks; no live provider request exercised this feature.
- Separate live-routing smoke with the locally built v0.1.20 release-mode binary: one minimal OpenAI-compatible request to Gemini 3.5 Flash Lite received HTTP 200 with `OK`; this confirms general provider routing only, not `session_sticky`.
- Verified offline/mock: 102 library tests, 416 binary tests, all 63 frontend tests, formatting, strict all-target Clippy, JavaScript and Python syntax checks, and `git diff --check` passed.
- Published [GitHub Release v0.1.20](https://github.com/dikaofcx/d-router/releases/tag/v0.1.20) from commit `895caea6b01e1e7ba1737cdf51102da778e9944e`; [tag workflow 48655094669](https://github.com/dikaofcx/d-router/actions/runs/48655094669) succeeded. Six native targets passed CI build/test/executable smoke; Termux ARM64 was cross-built and packaged, not run on-device. All seven archives and seven `.sha256` sidecars matched their contents, and all 14 GitHub asset SHA-256 digests were verified.

## v0.1.19

- Added combo-only fallback for successful `application/json` Chat responses with no usable completion. OpenAI content/tool/reasoning results and `stop`, `length`, `tool_calls`, or `function_call` finish reasons remain intact; Anthropic uses its text/tool-use and incomplete-stop rules, while Ollama is checked after normalization.
- Continue only to a distinct, unblocked target when `max_attempts` leaves a slot and a read-only local-admission preview says the next lane is eligible. Otherwise, return the empty success unchanged. Discarded attempts record `empty_response` and reported usage without applying provider/account cooldown; SSE remains on the existing streaming fallback path.
- Verified offline/mock: 102 library tests, 411 binary tests, 63 frontend tests, formatting, strict all-target Clippy, Python syntax, and `git diff --check` passed. The Linux release binary and extracted prebuilt package passed local startup, health, and dashboard-route smoke tests. The new fallback was tested only with local mocks. A separate live Gemini 3.5 Flash Lite request through the v0.1.19 binary returned HTTP 200 (`OK`), confirming general routing only—not f122.
- Published [GitHub Release v0.1.19](https://github.com/dikaofcx/d-router/releases/tag/v0.1.19) from commit `37a1689f513e606783960d2ba1d32fb8e05b37da`; [tag workflow 48647721357](https://github.com/dikaofcx/d-router/actions/runs/48647721357) succeeded. Six native targets passed CI build/test/executable smoke checks; Termux ARM64 was cross-built, not run on-device. All seven archives and seven `.sha256` sidecars matched their contents, and all 14 GitHub asset SHA-256 digests were verified.

## v0.1.18

- Added bounded OpenAI Chat/Responses reasoning normalization for Anthropic Messages. Explicit `reasoning_effort` / `reasoning.effort` maps to adaptive thinking and Anthropic effort; `minimal` maps to `low`, `auto` selects adaptive mode, and `none`/`off` request disabled thinking. Explicit Anthropic `thinking` and `output_config.effort` are validated before forwarding; omitted intent leaves requests unchanged.
- Reject malformed, conflicting, or unsupported options before upstream dispatch. Legacy `thinking.type="enabled"` is accepted only with integer `budget_tokens >= 1024` and below `max_tokens` (default 4096); this legacy mode is rejected by Claude 4.7+ and model-specific support for effort/adaptive/disabled varies. D-router does not infer model capability, so compatible-looking settings may still be rejected by the upstream model. Ollama continues to reject these unsupported controls.
- Verified offline/mock: 102 library tests, 408 binary tests, 63 frontend tests, formatting, strict all-target Clippy, JavaScript syntax and Python script syntax checks. No Anthropic live request was made; the adapter is covered by local translator and mock-route tests.
- A separate live smoke test through the v0.1.18 binary to Gemini 3.5 Flash Lite returned HTTP 200 with `OK`; this confirms general provider routing only, not Anthropic adapter compatibility.
- Published [GitHub Release v0.1.18](https://github.com/dikaofcx/d-router/releases/tag/v0.1.18) from commit `ca46ad46b44b907222dcf1a4a8389379ddac3505`; [tag workflow 48639870181](https://github.com/dikaofcx/d-router/actions/runs/48639870181) succeeded. All six native targets passed CI executable smoke tests; Termux ARM64 was cross-built, not run on-device. All seven archives, seven `.sha256` sidecars, and all 14 GitHub asset digests were verified.

## v0.1.17

- Added OpenAI-compatible function-tool mapping to native Ollama `/api/chat`: tool definitions, `tool_choice: auto/none`, assistant-call history and tool results, JSON responses, and streamed tool-call deltas. D-router forwards tool requests but does not execute functions; unsupported semantics are rejected.
- Bounded tool inputs and histories (128 tools/calls, 1 MiB aggregate definition/history arguments, indexes 0–127, identifiers up to 256 bytes) and validated returned calls and stream deduplication; Ollama feature tests remain offline/mock.
- Verified offline/mock: 102 library tests, 404 binary tests, 63 frontend tests, formatting, strict all-target Clippy, JavaScript syntax, diff checks, and inherited `dist/` checksums. The v0.1.17 binary also completed a separate live Gemini 3.5 Flash Lite request through D-router with HTTP 200 and assistant text `OK`; this confirms live provider routing only. Ollama itself remains mock-tested because no local Ollama server is available.
- Published [GitHub Release v0.1.17](https://github.com/dikaofcx/d-router/releases/tag/v0.1.17) from commit `f9b0b75beb6a9d6e9392456b506b33d2ddbc8ed4`; [tag workflow 48633347144](https://github.com/dikaofcx/d-router/actions/runs/48633347144) succeeded. Six native targets passed executable smoke tests; Termux ARM64 was cross-built, not run on-device. All seven archives, seven `.sha256` sidecars, and all 14 GitHub asset digests were verified.

## v0.1.16

- Added a bounded, text-only native Ollama `/api/chat` provider format with `/api/tags` connection preflight, explicit rejection of unsupported request/response semantics, NDJSON-to-OpenAI-SSE streaming, and preserved terminal-record text. Maps `max_completion_tokens` and Ollama prompt/completion/cached-token usage; absent counts stay unknown.
- Ollama stream usage is committed only after a valid `done:true` record; malformed or truncated streams are reclassified as failed attempts without fabricating usage.
- Verified offline/mock: 102 library tests, 392 binary tests (including Ollama route/adapter coverage), 63 frontend tests, formatting, locked all-target check, strict Clippy, JavaScript syntax, diff checks, and all inherited `dist/` hashes. The built v0.1.16 binary completed a live Gemini 3.5 Flash Lite request with HTTP 200 and assistant text `OK`; this verifies live provider routing, not Ollama compatibility. No Ollama binary/server was available, so Ollama remains mock-tested only.
- Published at [GitHub Release v0.1.16](https://github.com/dikaofcx/d-router/releases/tag/v0.1.16); [tag workflow 48625701720](https://github.com/dikaofcx/d-router/actions/runs/48625701720) succeeded. Six native targets passed executable smoke tests; Termux ARM64 was cross-built, not run on-device. All seven package archives and seven `.sha256` sidecars were verified against their file contents and all 14 GitHub asset SHA-256 digests.

## v0.1.15

- For non-streaming Chat Completions requests, aggregate forced OpenAI-compatible SSE (`Content-Type: text/event-stream`) into one JSON response while retaining choices, text/reasoning, fragmented tool calls and IDs, finish reasons, and usage.
- Bound response aggregation to 16 MiB while honoring stricter existing route limits; reject empty, malformed, and provider-error streams. Normal JSON responses, client-requested streaming, and Anthropic-format provider handling keep their existing paths.
- Verified offline/mock: 101 library tests, 375 binary tests (including a local mock-provider request with `stream:false`), 63 frontend tests, formatting, strict Clippy, JavaScript syntax, and diff checks. A separate live Gemini 3.5 Flash Lite non-stream request through D-router v0.1.15 returned HTTP 200 and assistant text `OK`; this verifies basic provider routing, not forced-SSE aggregation, which remains mock-tested.
- Published at [GitHub Release v0.1.15](https://github.com/dikaofcx/d-router/releases/tag/v0.1.15); [tag workflow 48615542463](https://github.com/dikaofcx/d-router/actions/runs/48615542463) succeeded. Six native platform builds passed executable smoke tests; Termux ARM64 was cross-built, not run on a physical device. All seven package archives and seven SHA-256 sidecars were verified against their file contents and all 14 GitHub asset digests.

## v0.1.14

- Hardened OpenAI→Anthropic tool-call translation: sanitize or deterministically generate collision-free Anthropic-compatible IDs, remap raw or uniquely sanitized result IDs, and reject orphan or ambiguous results.
- Normalize function arguments to JSON objects (malformed or non-object input becomes `{}`); batch consecutive tool results into one Anthropic user turn in input order, then append empty results for unmatched calls only when later conversation context exists. The translator behavior is covered by offline tests. A separate live inference smoke through D-router's OpenAI-compatible route to Gemini 3.5 Flash Lite returned non-empty assistant text; this does not test OpenAI→Anthropic translation live, and no Anthropic live request was run.
- Published at [GitHub Release v0.1.14](https://github.com/dikaofcx/d-router/releases/tag/v0.1.14); [tag workflow 48607827263](https://github.com/dikaofcx/d-router/actions/runs/48607827263) succeeded. All seven platform archives and seven SHA-256 sidecars were downloaded and verified against their file digests and all 14 GitHub asset digests. Termux ARM64 was cross-built, not run on a physical device.

## v0.1.13

- Coalesce adjacent same-role user/assistant turns into ordered Anthropic content blocks during OpenAI→Anthropic request translation.
- Preserve `tool_use` and `tool_result` message boundaries; verified with offline translator unit tests. No provider-live request was made.
- Published at [GitHub Release v0.1.13](https://github.com/dikaofcx/d-router/releases/tag/v0.1.13); [tag workflow](https://github.com/dikaofcx/d-router/actions/runs/48597035824) succeeded. All seven platform archives and seven SHA-256 sidecars were verified against each other and the GitHub asset digests; Termux ARM64 was cross-built, not run on a physical device.

## v0.1.12

- Added strict OpenAI Chat/Responses `tool_choice` translation to Anthropic Messages: `auto`, `none`, `required`, and named function choices map to Anthropic equivalents; allowlisted Anthropic-native choices pass through.
- Unknown or malformed choices are rejected before upstream dispatch rather than being silently dropped or weakened. Verified with offline translator tests; no provider-live request was made.

## v0.1.11

- Added bounded native Rust URL path placeholders to per-account runtime transport overlays. Placeholder values are percent-encoded as single path segments; malformed/missing/unused parameters and credential-like names are rejected before network access. Host and query selection remain unavailable.
- Applied template resolution to account-scoped chat, embeddings, preflight, and model-discovery URLs; verified through offline/unit/mock tests. No provider-live request was made.

## v0.1.10

- Added up to four per-account inference endpoint candidates, tagged by `api_key` or `oauth` mode, tried in declared order before the account/provider base URL.
- Applied candidate fallback to Chat Completions, embeddings, and Fusion only for HTTP 401/403/404/429; HTTP 400 and network-policy failures do not advance the endpoint list. Every candidate keeps the existing DNS/SSRF checks and request deadline.
- Verified with offline/unit/mock tests and strict Clippy; no provider-live request was made.
- Published as [GitHub Release v0.1.10](https://github.com/dikaofcx/d-router/releases/tag/v0.1.10). The tag workflow passed, and all seven platform archives plus their seven `.sha256` files were verified; Termux ARM64 was cross-built, not run on a target device.

## v0.1.9

- Protect file-reader tool results from all tool-output cleanup when their `tool_call_id` matches a known `read`/`view` function call, preserving bytes exactly in both cleanup modes.
- Verified with offline unit tests for every supported reader alias and case-insensitive matching; no provider-live request was made.

## v0.1.8

- Added an optional per-account runtime transport overlay: validated base URL and relative path overrides plus bounded, non-credential headers for chat, embeddings, Fusion, provider preflight, and model discovery.
- Kept existing endpoint safety checks and typed authentication precedence; account summaries reveal only whether an overlay is configured, and model-discovery caches are isolated by overlay.
- Verified offline with unit/mock integration tests. No provider-live request was made.
