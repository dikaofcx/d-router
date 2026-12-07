D-router 0.1.0 — Linux x86_64

Quick start
1. Extract the archive.
2. Run: ./run.sh
3. Open http://127.0.0.1:20128 on the same machine.
4. In the dashboard, add a provider, its model mapping, and valid credentials.

The dashboard and static assets are embedded in the executable; no Rust toolchain,
separate web files, or network download is required to start the local dashboard.
The gateway starts with no provider configured, so real AI requests will not work
until you add a provider and credentials in the dashboard.

Client Setup
The dashboard provides model-aware cURL and OpenAI Python SDK examples for the
OpenAI-compatible Chat Completions endpoint. It does not configure CLI apps
automatically; client API keys are never embedded in the generated snippets.

Quota & availability
The dashboard reads generic rate-limit and Retry-After headers from routed responses.
It does not probe vendor quota APIs or infer account-level limits. A missing snapshot
means no supported quota headers have been observed since the last process start.

Cost & Budget
Set an optional monthly USD limit and view estimated spend since the start of the
UTC calendar month. Set input/output rates per public model alias under Analytics.
Costs are unavailable if any included usage or rate is missing. Current rates also
recalculate historical estimates; this is not a provider invoice. The global budget
is a visual warning only and never blocks routing. Provider spending caps, configured
separately in the dashboard, skip a lane for new requests at or above its estimated
monthly cap and fall through to other eligible providers. A cap fails closed when
spend is unknown, but requests already in flight can still overshoot it.

Latency Insights
The dashboard summarizes persisted upstream attempts by provider and model with
p50/p95 latency and success rate. Streaming duration stops when response headers
arrive, not when the stream finishes. It reads local history only and sends no
provider requests; legacy zero-duration attempts count toward success rate but not
latency samples.

Alerts & Webhooks
The Alerts panel shows locally observed quota, provider/account cooldowns, and
complete estimated budget warnings. Cost-spike alerts compare today's complete
estimate with the average of at least three prior usage days in the last six UTC
days; choose a 2x, 3x, or 5x threshold, or turn the alert off. Incomplete cost
data suppresses the alert. Thresholds and acknowledgements are saved in this
browser. Alerts do not probe vendor APIs or block routing.

The Webhooks panel can store an HTTPS destination for manual delivery. Nothing
is sent automatically: Send test sends a synthetic event, and Send active alerts
sends up to 25 active alerts (critical first) with category, severity, title,
detail, and observation time. Provider/account names may appear in alert details.
The URL is stored in the local config file, never returned by the API, and may
contain a secret token; protect that file. Remote destinations require HTTPS,
redirects are not followed, and non-public IPs are rejected at delivery. HTTP is
accepted only for loopback testing.

Defaults and data
- Binds only to 127.0.0.1 (local machine).
- Port: 20128. Override with: D_ROUTER_PORT=20129 ./run.sh
- Config: ~/.config/d-router/config.json
- Usage database: ~/.config/d-router/usage.sqlite
- D-router creates directories as needed and restricts persisted file permissions.

To require an API key even for local clients, set it before launch:
  D_ROUTER_API_KEY='use-a-long-random-key' ./run.sh

Do not bind to a non-loopback address unless you understand the exposure and set
both D_ROUTER_API_KEY and a different D_ROUTER_ADMIN_TOKEN. The application
refuses non-loopback startup without both secrets. Use TLS/reverse proxy for any
network exposure; the built-in server does not provide TLS.

Target requirements
- Linux x86_64, GNU libc (glibc) environment.
- Uses only standard runtime libraries (glibc, libm, libgcc_s); SQLite is bundled.

This archive contains no provider credentials. See LICENSE for licensing.
