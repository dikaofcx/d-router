# D-router follow-up brainstorm

This is a working list of possible next features. None of these are implemented yet.

## Feature follow-ups

1. Provider health checks on demand (manual probe, not routing).
2. Model aliases with tags/groups for large catalogs.
3. Import/export config as a redacted bundle.
4. Per-provider request timeout override.
5. Retry policy tuning in the dashboard.
6. Combo fusion (merge multiple answers) as an explicit opt-in.
7. Smart routing based on latency history.
8. Provider cost alerts by individual lane.
9. Saved playground requests and history.
10. Keyboard-first navigation and command palette.
11. Search across providers, models, and logs.
12. Request replay for debugging (metadata only).
13. Export logs in JSON as well as CSV.
14. Multi-user read-only viewer mode.
15. Webhook event filters and templates.
16. Theme presets and density controls.
17. Mobile-friendly provider editing.
18. Inline model discovery progress.
19. Provider notes and ownership labels.
20. Scheduled config backups.

## UI/UX improvements

1. Consistent loading skeletons for tables.
2. Empty states with one clear next action.
3. Command palette for fast navigation.
4. Keyboard shortcuts help dialog.
5. Better focus order in dialogs.
6. Toasts with undo for destructive actions.
7. Sticky table headers on long lists.
8. Collapsible sidebar sections.
9. Provider cards with status badges.
10. Inline validation with field-level errors.
11. Responsive command palette.
12. Dark/light theme toggle.
13. Reduced-motion support.
14. High-contrast mode.
15. Screen-reader labels for charts.
16. Drag-and-drop combo target ordering.
17. Bulk enable/disable providers.
18. Quick filter chips in logs.
19. Saved view presets for analytics.
20. Offline/limited mode banner.

## Harness improvements

1. One npm test command for all web tests.
2. Shared test fixtures for dashboards.
3. DOM smoke tests for index.html.
4. Rust integration tests for admin endpoints.
5. Golden files for generated snippets.
6. Lint for CSS and HTML.
7. CI matrix for Rust and Node.
8. Snapshot tests for SVG icons.
9. Performance budget for bundle size.
10. Accessibility audit in CI.