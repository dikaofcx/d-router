# Changelog

## v0.1.8

- Added an optional per-account runtime transport overlay: validated base URL and relative path overrides plus bounded, non-credential headers for chat, embeddings, Fusion, provider preflight, and model discovery.
- Kept existing endpoint safety checks and typed authentication precedence; account summaries reveal only whether an overlay is configured, and model-discovery caches are isolated by overlay.
- Verified offline with unit/mock integration tests. No provider-live request was made.
