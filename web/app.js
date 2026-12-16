(() => {
  const $ = (selector) => document.querySelector(selector);
  const dialog = $('#provider-dialog');
  const form = $('#provider-form');
  const deviceOAuthDialog = $('#oauth-device-dialog');
  const modelDialog = $('#model-dialog');
  const modelForm = $('#model-form');
  const comboDialog = $('#combo-dialog');
  const comboForm = $('#combo-form');
  const comboTargetEditor = $('#combo-target-editor');
  const accountDialog = $('#account-dialog');
  const accountForm = $('#account-form');
  let activeDeviceOAuthFlow = null;
  const toastEl = $('#toast');
  let toastTimer;
  let adminTokenPrompt = null;
  let editingProviderId = null;
  let customModelProviderId = null;
  let customModelOriginalAlias = null;
  let providersCache = [];
  let combosCache = [];
  let editingComboId = null;
  let importingProviderId = null;
  let managingProviderId = null;
  let editingAccountId = null;
  let managedAccounts = [];
  let modelPricesCache = [];
  let editingModelPrice = null;
  let analyticsData = null;
  let latencyData = null;
  let budgetData = null;
  let budgetDraftVersion = 0;
  let budgetDraftDirty = false;
  const providerCapDrafts = new Map();
  const providerCapDraftDirty = new Set();
  let logsCache = [];
  let filteredLogsCache = [];
  const expandedTraceIds = new Set();
  const clientKeyDialog = $('#client-key-dialog');
  const clientKeyForm = $('#client-key-form');
  const clientKeyModelsDialog = $('#client-key-models-dialog');
  const customModelDialog = $('#custom-model-dialog');
  const customModelForm = $('#custom-model-form');
  const clientKeyModelsForm = $('#client-key-models-form');
  let clientKeysCache = [];
  let createdClientKeyId = null;
  let editingClientKeyId = null;
  let playgroundRequestInFlight = false;
  const alertPreferencesKey = 'd-router-alert-preferences-v1';
  const alertAcknowledgementsKey = 'd-router-alert-acknowledgements-v1';
  const defaultAlertPreferences = { quotaRemainingPercent: 20, budgetWarningPercent: 80, costSpikeMultiplier: 2 };
  const clientApiEndpoints = [
    { value: 'models_read', label: 'Model catalog · GET /v1/models' },
    { value: 'chat_completions', label: 'Chat Completions · POST /v1/chat/completions' },
    { value: 'legacy_completions', label: 'Legacy Completions · POST /v1/completions' },
    { value: 'responses', label: 'Responses · POST /v1/responses' },
    { value: 'anthropic_messages', label: 'Anthropic Messages · POST /v1/messages' },
    { value: 'embeddings', label: 'Embeddings · POST /v1/embeddings' },
    { value: 'audio_speech', label: 'Text-to-speech · POST /v1/audio/speech' },
    { value: 'audio_transcription', label: 'Speech-to-text · POST /v1/audio/transcriptions' },
    { value: 'web_search', label: 'Web Search · POST /v1/search' },
    { value: 'web_fetch', label: 'Web Fetch · POST /v1/web/fetch' },
  ];

  function readAlertPreferences() {
    try {
      const saved = JSON.parse(localStorage.getItem(alertPreferencesKey) || '{}');
      const quota = Number(saved.quotaRemainingPercent);
      const budget = Number(saved.budgetWarningPercent);
      return {
        quotaRemainingPercent: [5, 10, 20, 30].includes(quota) ? quota : defaultAlertPreferences.quotaRemainingPercent,
        budgetWarningPercent: [50, 70, 80, 90].includes(budget) ? budget : defaultAlertPreferences.budgetWarningPercent,
        costSpikeMultiplier: [0, 2, 3, 5].includes(Number(saved.costSpikeMultiplier)) ? Number(saved.costSpikeMultiplier) : defaultAlertPreferences.costSpikeMultiplier,
      };
    } catch { return { ...defaultAlertPreferences }; }
  }

  function readAlertAcknowledgements() {
    try {
      const saved = JSON.parse(localStorage.getItem(alertAcknowledgementsKey) || '[]');
      return Array.isArray(saved) ? [...new Set(saved.filter((id) => typeof id === 'string'))].slice(0, 200) : [];
    } catch { return []; }
  }

  let alertPreferences = readAlertPreferences();
  let acknowledgedAlertIds = readAlertAcknowledgements();
  let providersReady = false;
  let budgetReady = false;
  let providerAlertSourceFailed = false;
  let budgetAlertSourceFailed = false;
  let activeAlertsCache = [];
  let alertWebhookConfigured = false;
  let alertWebhookBusy = false;

  function escapeHtml(value) {
    return String(value ?? '').replace(/[&<>"']/g, (c) => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
  }
  function formatCount(value) { return Number(value || 0).toLocaleString(); }
  function formatCost(value) {
    if (value == null || !Number.isFinite(Number(value))) return 'Unavailable';
    return new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 6 }).format(Number(value));
  }
  function formatUptime(seconds) {
    const s = Number(seconds || 0);
    if (s < 60) return `${s}s`;
    if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
    return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
  }
  function quotaMarkup(status) {
    if (!status) return '<small class="quota-status muted">quota headers not reported</small>';
    const details = [];
    if (status.remaining != null || status.limit != null) {
      details.push(`remaining ${status.remaining == null ? '—' : formatCount(status.remaining)} / ${status.limit == null ? '—' : formatCount(status.limit)}`);
    }
    const deadline = (value) => {
      const timestamp = Date.parse(value);
      if (!Number.isFinite(timestamp)) return null;
      const seconds = Math.ceil((timestamp - Date.now()) / 1000);
      return seconds <= 0 ? 'window ended' : formatUptime(seconds);
    };
    const reset = status.reset_at && deadline(status.reset_at);
    const retry = status.retry_after_at && deadline(status.retry_after_at);
    if (reset) details.push(`reset ${reset}`);
    if (retry) details.push(`retry after ${retry}`);
    if (!details.length) return '<small class="quota-status muted">quota headers not reported</small>';
    const observed = status.updated_at ? new Date(status.updated_at).toLocaleString() : 'unknown time';
    return `<small class="quota-status" title="Last valid quota headers observed ${escapeHtml(observed)}">${escapeHtml(details.join(' · '))}</small>`;
  }
  function toast(message) {
    toastEl.textContent = message;
    toastEl.classList.add('show');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove('show'), 2600);
  }

  const shell = $('.shell');
  const themeToggle = $('#theme-toggle');
  function applyTheme(theme, persist = false) {
    document.documentElement.dataset.theme = theme;
    if (themeToggle) {
      const next = theme === 'dark' ? 'light' : 'dark';
      themeToggle.setAttribute('aria-label', `Switch to ${next} mode`);
      themeToggle.title = `Switch to ${next} mode`;
    }
    if (persist) {
      try { localStorage.setItem('d-router-theme', theme); } catch {}
    }
  }
  applyTheme(document.documentElement.dataset.theme === 'light' ? 'light' : 'dark');
  themeToggle?.addEventListener('click', () => {
    applyTheme(document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark', true);
  });
  const sidebarToggle = $('#sidebar-toggle');
  const navLinks = [...document.querySelectorAll('.nav-link')];
  const routeNavigation = window.DRouterNavigation;
  const pageSections = [...document.querySelectorAll('[data-page]')];
  const sidebarStorageKey = 'd-router-sidebar-collapsed';
  const commandPalette = $('#command-palette');
  const commandPaletteInput = $('#command-palette-input');
  const commandPaletteList = $('#command-palette-list');
  const commandPaletteTrigger = $('#command-palette-trigger');
  let currentPage = 'overview';
  const pageMeta = {
    overview: { title: 'Overview', description: 'Gateway health, endpoint, and routing at a glance.' },
    models: { title: 'Model catalog', description: 'Every public model route and the upstream path behind it.' },
    connect: { title: 'Client setup', description: 'Copy a ready-to-use endpoint and starter request.' },
    playground: { title: 'Playground', description: 'Send one request through an active route.' },
    analytics: { title: 'Usage & analytics', description: 'Persistent local request, token, and cost history.' },
    latency: { title: 'Latency insights', description: 'Observed provider speed and success rate.' },
    budget: { title: 'Cost & budget', description: 'Estimated monthly spend against your local limit.' },
    'provider-caps': { title: 'Provider caps', description: 'Monthly spending guardrails per provider lane.' },
    alerts: { title: 'Alerts', description: 'Quota, budget, and availability signals from local data.' },
    'alert-delivery': { title: 'Webhook delivery', description: 'Send alert batches to a destination you control.' },
    combos: { title: 'Model combos', description: 'Named routes with fallback, rotation, strict, or Fusion.' },
    providers: { title: 'Providers', description: 'Connect upstream APIs and map their models.' },
    quota: { title: 'Quota tracker', description: 'Observed routing windows and temporary cooldowns.' },
    'api-keys': { title: 'API keys', description: 'Client credentials with model, account, endpoint, and rate scopes.' },
    traffic: { title: 'Request log', description: 'Metadata-only traces for recent gateway traffic.' },
    settings: { title: 'Settings', description: 'Routing, cleanup, timeout, and request limits.' },
  };

  const commandPaletteActions = [
    { label: 'Add provider', hint: 'Providers', run: () => $('#add-provider-top')?.click() || $('#add-provider-inline')?.click() },
    { label: 'Refresh dashboard', hint: 'Overview', run: () => $('#refresh-btn')?.click() },
    { label: 'Copy endpoint', hint: 'Overview', run: () => $('#copy-endpoint')?.click() },
    { label: 'Toggle sidebar', hint: 'Workspace', run: () => sidebarToggle?.click() },
    { label: 'New combo', hint: 'Combos', run: () => $('#add-combo')?.click() || $('#add-combo-empty')?.click() },
    { label: 'New client key', hint: 'API Keys', run: () => $('#add-client-key')?.click() || $('#add-client-key-empty')?.click() },
  ];
  const commandPaletteItems = [
    ...navLinks.map((link) => ({
      label: link.querySelector('.nav-text')?.textContent?.trim() || link.getAttribute('aria-label') || 'Section',
      hint: 'Section',
      run: () => link.click(),
    })),
    ...commandPaletteActions,
  ];
  let commandPaletteActiveIndex = 0;
  let commandPaletteFiltered = [...commandPaletteItems];

  function renderCommandPalette(query = '') {
    const needle = query.trim().toLowerCase();
    commandPaletteFiltered = commandPaletteItems.filter((item) =>
      !needle || item.label.toLowerCase().includes(needle) || item.hint.toLowerCase().includes(needle),
    );
    if (commandPaletteActiveIndex >= commandPaletteFiltered.length) commandPaletteActiveIndex = 0;
    commandPaletteList.innerHTML = commandPaletteFiltered.length
      ? commandPaletteFiltered.map((item, index) => `
        <li role="option" class="command-palette-item${index === commandPaletteActiveIndex ? ' active' : ''}" data-index="${index}">
          <span>${escapeHtml(item.label)}</span>
          <small>${escapeHtml(item.hint)}</small>
        </li>`).join('')
      : '<li class="command-palette-empty">No matching commands.</li>';
  }

  function openCommandPalette() {
    if (!commandPalette) return;
    commandPaletteActiveIndex = 0;
    commandPaletteInput.value = '';
    renderCommandPalette('');
    try { commandPalette.showModal(); } catch { commandPalette.setAttribute('open', ''); }
    commandPaletteInput.focus();
  }

  function closeCommandPalette() {
    if (!commandPalette) return;
    try { commandPalette.close(); } catch { commandPalette.removeAttribute('open'); }
  }

  function runCommandPaletteItem(index) {
    const item = commandPaletteFiltered[index];
    if (!item) return;
    closeCommandPalette();
    item.run();
  }

  commandPaletteTrigger?.addEventListener('click', openCommandPalette);
  commandPaletteInput?.addEventListener('input', (event) => {
    commandPaletteActiveIndex = 0;
    renderCommandPalette(event.target.value);
  });
  commandPaletteInput?.addEventListener('keydown', (event) => {
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      commandPaletteActiveIndex = Math.min(commandPaletteActiveIndex + 1, commandPaletteFiltered.length - 1);
      renderCommandPalette(commandPaletteInput.value);
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      commandPaletteActiveIndex = Math.max(commandPaletteActiveIndex - 1, 0);
      renderCommandPalette(commandPaletteInput.value);
    } else if (event.key === 'Enter') {
      event.preventDefault();
      runCommandPaletteItem(commandPaletteActiveIndex);
    }
  });
  commandPaletteList?.addEventListener('click', (event) => {
    const item = event.target.closest('.command-palette-item');
    if (!item) return;
    runCommandPaletteItem(Number(item.dataset.index));
  });
  commandPalette?.addEventListener('click', (event) => {
    if (event.target === commandPalette) closeCommandPalette();
  });
  window.addEventListener('keydown', (event) => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
      event.preventDefault();
      if (commandPalette?.open) closeCommandPalette(); else openCommandPalette();
    } else if (event.key === 'Escape' && commandPalette?.open) {
      closeCommandPalette();
    }
  });

  function setSidebarCollapsed(collapsed, persist = false) {
    shell.classList.toggle('sidebar-collapsed', collapsed);
    sidebarToggle.setAttribute('aria-expanded', String(!collapsed));
    sidebarToggle.setAttribute('aria-label', collapsed ? 'Expand sidebar' : 'Collapse sidebar');
    sidebarToggle.title = collapsed ? 'Expand sidebar' : 'Collapse sidebar';
    if (persist) {
      try { localStorage.setItem(sidebarStorageKey, String(collapsed)); } catch {}
    }
  }

  $('#nav-scrim')?.addEventListener('click', () => setSidebarCollapsed(true, true));
  window.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && window.matchMedia('(max-width: 820px)').matches && !shell.classList.contains('sidebar-collapsed')) {
      setSidebarCollapsed(true, true);
    }
  });

  let sidebarInitiallyCollapsed = window.matchMedia('(max-width: 820px)').matches;
  try {
    const storedSidebarState = localStorage.getItem(sidebarStorageKey);
    if (storedSidebarState !== null) sidebarInitiallyCollapsed = storedSidebarState === 'true';
  } catch {}
  setSidebarCollapsed(sidebarInitiallyCollapsed);

  function setActiveNav(link) {
    if (!link) return;
    navLinks.forEach((item) => {
      const active = item === link;
      item.classList.toggle('active', active);
      if (active) item.setAttribute('aria-current', 'page');
      else item.removeAttribute('aria-current');
    });
    const label = link.querySelector('.nav-text')?.textContent;
    if (label) {
      const crumb = $('.crumb strong');
      if (crumb) crumb.textContent = label;
    }
    const path = new URL(link.href, location.origin).pathname;
    const page = routeNavigation.pageForPath(path);
    const meta = pageMeta[page] || { title: label || 'D-router', description: '' };
    const pageTitle = $('#page-title');
    if (pageTitle) pageTitle.textContent = meta.title;
    const pageDescription = $('#page-description');
    if (pageDescription) pageDescription.textContent = meta.description;
    const pageIcon = $('#page-icon');
    const icon = link.querySelector('.nav-icon');
    if (pageIcon && icon) pageIcon.innerHTML = icon.outerHTML;
  }

  function renderRoute(pathname, { push = false, focus = false } = {}) {
    const page = routeNavigation.pageForPath(pathname);
    if (!page) return false;
    const path = routeNavigation.pathForPage(page);
    if (push && location.pathname !== path) history.pushState({ page }, '', path);
    currentPage = page;
    pageSections.forEach((section) => { section.hidden = section.dataset.page !== page; });
    setActiveNav(navLinks.find((link) => new URL(link.href, location.origin).pathname === path));
    document.title = `${$('#page-title')?.textContent || $('.crumb strong')?.textContent || 'D-router'} · D-router`;
    if (focus) {
      window.scrollTo(0, 0);
      $('#main-content').focus({ preventScroll: true });
    }
    if (page === 'latency') loadLatency().catch((error) => toast(error.message));
    if (window.matchMedia('(max-width: 600px)').matches && !shell.classList.contains('sidebar-collapsed')) {
      setSidebarCollapsed(true, true);
    }
    return true;
  }

  function canonicalInitialPath() {
    const legacyPath = location.pathname === '/' ? routeNavigation.pathForLegacyHash(location.hash) : null;
    const requestedPath = legacyPath || (routeNavigation.pageForPath(location.pathname) ? location.pathname : '/overview');
    const page = routeNavigation.pageForPath(requestedPath);
    return routeNavigation.pathForPage(page || 'overview');
  }

  const initialPath = canonicalInitialPath();
  if (location.pathname !== initialPath || location.hash) history.replaceState({ page: routeNavigation.pageForPath(initialPath) }, '', initialPath);
  renderRoute(initialPath);

  document.addEventListener('click', (event) => {
    const link = event.target.closest('a[href]');
    if (!link || event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || (link.target && link.target !== '_self')) return;
    const url = new URL(link.href, location.href);
    if (url.origin !== location.origin || !routeNavigation.pageForPath(url.pathname)) return;
    event.preventDefault();
    renderRoute(url.pathname, { push: true, focus: true });
  });
  window.addEventListener('popstate', () => renderRoute(location.pathname, { focus: true }));

  sidebarToggle.addEventListener('click', () => {
    setSidebarCollapsed(!shell.classList.contains('sidebar-collapsed'), true);
  });

  function requestAdminToken() {
    if (!adminTokenPrompt) {
      adminTokenPrompt = Promise.resolve().then(() => window.prompt('This dashboard requires the D_ROUTER_ADMIN_TOKEN configured for this instance. Enter it for this tab:'))
        .finally(() => { adminTokenPrompt = null; });
    }
    return adminTokenPrompt;
  }

  async function api(path, options = {}) {
    const send = (token) => fetch(path, {
      ...options,
      headers: { ...(options.headers || {}), ...(token ? { Authorization: `Bearer ${token}` } : {}) },
    });
    let token = sessionStorage.getItem('d-router-admin-token') || '';
    let response = await send(token);
    if (response.status === 401 && path.startsWith('/api/')) {
      const entered = await requestAdminToken();
      if (!entered) throw new Error('Admin token was not provided.');
      token = entered;
      sessionStorage.setItem('d-router-admin-token', token);
      response = await send(token);
    }
    const text = await response.text();
    let data = null;
    try { data = text ? JSON.parse(text) : null; } catch { data = null; }
    if (!response.ok) throw new Error(data?.error?.message || `Request failed (${response.status})`);
    return data;
  }

  function setMetric(id, value) { const el = $(id); if (el) el.textContent = value; }
  async function loadOverview() {
    const data = await api('/api/overview');
    setMetric('#metric-requests', formatCount(data.requests));
    setMetric('#metric-success', formatCount(data.succeeded));
    setMetric('#metric-failed', formatCount(data.failed));
    setMetric('#metric-tokens', formatCount(Number(data.input_tokens || 0) + Number(data.output_tokens || 0)));
    setMetric('#model-count', formatCount(data.model_count));
    setMetric('#uptime', formatUptime(data.uptime_seconds));
    $('#compact-setting').checked = Boolean(data.compact_tool_output);
    $('#command-aware-setting').checked = Boolean(data.command_aware_tool_output);
    $('#attempts-setting').value = String(data.max_attempts || 4);
    $('#request-timeout-setting').value = String(data.request_timeout_seconds || 300);
    $('#nav-provider-count').textContent = String(data.provider_count || 0);
    renderCleanupDependency();
  }

  function providerMarkup(provider) {
    const tier = escapeHtml(provider.tier);
    const format = provider.format === 'anthropic' ? 'Anthropic Messages' : (provider.format === 'ollama' ? 'Ollama native' : 'OpenAI-compatible');
    const models = (provider.models || []).map((m) => `<button class="model-chip" type="button" data-provider-id="${escapeHtml(provider.id)}" data-alias="${escapeHtml(m.alias)}" title="${escapeHtml(m.alias)} → ${escapeHtml(m.upstream)} · click to edit">${escapeHtml(m.alias)}</button>`).join('');
    const initials = escapeHtml((provider.name || 'P').slice(0, 1).toUpperCase());
    const preset = (window.DRouterProviderPresets?.PROVIDER_PRESETS || []).find((item) => item.baseUrl === provider.base_url);
    const avatar = preset?.icon ? `<img class="provider-avatar provider-avatar-icon" src="${escapeHtml(preset.icon)}" alt="" loading="lazy">` : `<span class="provider-avatar">${initials}</span>`;
    const configuredAuth = provider.has_api_key || provider.oauth_enabled || provider.oauth_configured;
    const authLabel = provider.oauth_enabled ? 'OAuth credentials set' : (provider.oauth_configured ? 'OAuth setup saved' : (provider.has_api_key ? 'credentials set' : 'no auth configured'));
    const cooldown = Number(provider.cooldown_remaining_seconds || 0);
    const failures = Number(provider.consecutive_failures || 0);
    const statusClass = cooldown > 0 ? 'cooldown' : (provider.enabled ? '' : 'off');
    const statusText = cooldown > 0 ? `cooldown · ${cooldown}s` : (provider.enabled ? 'enabled' : 'disabled');
    const statusTitle = cooldown > 0 ? `Temporarily skipped after ${failures} transient failure${failures === 1 ? '' : 's'}` : '';
    return `<article class="provider-row" data-id="${escapeHtml(provider.id)}">
      <div class="provider-identity">${avatar}<div><strong>${escapeHtml(provider.name)}</strong><small>${format}${configuredAuth ? ` · ${authLabel}` : ''}</small></div></div>
      <div class="provider-models">${models || '<span class="model-chip">no models</span>'}</div>
      <div class="tier-cell"><span class="tier-mark ${tier}"></span>${tier} · priority ${Number(provider.priority || 0)}</div>
      <div class="provider-status ${statusClass}" title="${escapeHtml(statusTitle)}"><span>${escapeHtml(statusText)}</span>${quotaMarkup(provider.quota_status)}</div>
      <div class="provider-actions"><button class="mini-button edit-provider" type="button" data-id="${escapeHtml(provider.id)}">Edit</button><button class="mini-button add-provider-model" type="button" data-id="${escapeHtml(provider.id)}" aria-label="Add a custom model to ${escapeHtml(provider.name)}">+ Model</button>${provider.oauth_configured ? `<button class="mini-button authorize-provider" type="button" data-id="${escapeHtml(provider.id)}">${provider.oauth_enabled ? 'Reconnect' : 'Authorize'}</button>` : ''}<button class="mini-button manage-accounts" type="button" data-id="${escapeHtml(provider.id)}">Accounts · ${(provider.accounts || []).length}</button>${provider.format === 'open_ai' ? `<button class="mini-button discover-models" type="button" data-id="${escapeHtml(provider.id)}" aria-label="Discover models for ${escapeHtml(provider.name)}">Discover</button>` : ''}<button class="mini-button test-provider" type="button" data-id="${escapeHtml(provider.id)}">Test</button><button class="mini-button danger remove-provider" type="button" data-id="${escapeHtml(provider.id)}" aria-label="Remove ${escapeHtml(provider.name)}">Remove</button></div>
    </article>`;
  }

  function renderQuotaDashboard(providers) {
    const dashboard = window.DRouterQuotaDashboard.buildDashboard(providers);
    setMetric('#quota-provider-count', formatCount(dashboard.providerCount));
    setMetric('#quota-reported-count', formatCount(dashboard.reportedCount));
    setMetric('#quota-cooldown-count', formatCount(dashboard.cooldownCount));
    $('#nav-quota-count').textContent = String(dashboard.reportedCount);
    $('#quota-rows').innerHTML = dashboard.rows.length
      ? dashboard.rows.join('')
      : `<tr><td colspan="5" class="table-empty">${providers.length ? 'No supported quota headers have been observed yet.' : 'Add a provider lane to see its quota and availability here.'}</td></tr>`;
  }

  function persistAlertState() {
    try {
      localStorage.setItem(alertPreferencesKey, JSON.stringify(alertPreferences));
      localStorage.setItem(alertAcknowledgementsKey, JSON.stringify(acknowledgedAlertIds));
    } catch {}
  }

  function renderAlerts() {
    const dashboard = window.DRouterAlertsDashboard;
    if (!dashboard) return;
    const list = $('#alerts-list');
    const badge = $('#nav-alert-count');
    if (providerAlertSourceFailed || budgetAlertSourceFailed) {
      activeAlertsCache = [];
      list.innerHTML = '<div class="alert-empty"><strong>Alert sources unavailable</strong><span>Could not refresh provider or budget data. Retry using Refresh; alert status may be incomplete.</span></div>';
      $('#alerts-summary').innerHTML = '<span><small>OPEN</small><strong>—</strong></span><span><small>CRITICAL</small><strong>—</strong></span><span><small>ACKNOWLEDGED</small><strong>—</strong></span>';
      badge.textContent = '!';
      badge.classList.add('nav-count-alert');
      updateAlertWebhookControls();
      return;
    }
    if (!providersReady || !budgetReady) {
      activeAlertsCache = [];
      list.innerHTML = '<div class="alert-empty"><strong>Loading alert sources…</strong><span>Waiting for provider and budget status.</span></div>';
      updateAlertWebhookControls();
      return;
    }

    const budgetSummary = window.DRouterBudgetDashboard.summarize(budgetData || {});
    const alerts = dashboard.buildAlerts({
      providers: providersCache,
      budgetSummary,
      budgetMonth: budgetData?.month,
      dailySpend: budgetData?.recent_daily_spend,
      todayUtc: new Date().toISOString().slice(0, 10),
      preferences: alertPreferences,
    });
    activeAlertsCache = alerts;
    acknowledgedAlertIds = dashboard.pruneAcknowledged(acknowledgedAlertIds, alerts);
    persistAlertState();
    const view = dashboard.renderAlerts(alerts, acknowledgedAlertIds);
    list.innerHTML = view.rows;
    $('#alert-quota-threshold').value = String(alertPreferences.quotaRemainingPercent);
    $('#alert-budget-threshold').value = String(alertPreferences.budgetWarningPercent);
    $('#alert-cost-spike').value = String(alertPreferences.costSpikeMultiplier);
    $('#alerts-summary').innerHTML = `<span><small>OPEN</small><strong class="alert-summary-open">${view.unacknowledgedCount}</strong></span><span><small>CRITICAL</small><strong class="alert-summary-critical">${view.criticalCount}</strong></span><span><small>ACKNOWLEDGED</small><strong>${view.acknowledgedCount}</strong></span>`;
    badge.textContent = String(view.unacknowledgedCount);
    badge.classList.toggle('nav-count-alert', view.unacknowledgedCount > 0);
    updateAlertWebhookControls();
  }

  function toggleAlertAcknowledgement(id) {
    if (acknowledgedAlertIds.includes(id)) {
      acknowledgedAlertIds = acknowledgedAlertIds.filter((savedId) => savedId !== id);
    } else {
      acknowledgedAlertIds = [...acknowledgedAlertIds, id].slice(-200);
    }
    persistAlertState();
    renderAlerts();
  }

  function setAlertWebhookStatus(message, state = '') {
    const status = $('#alert-webhook-status');
    status.textContent = message;
    status.dataset.state = state;
  }

  function updateAlertWebhookControls() {
    $('#alert-webhook-active-count').textContent = String(activeAlertsCache.length);
    $('#remove-alert-webhook').disabled = !alertWebhookConfigured || alertWebhookBusy;
    $('#test-alert-webhook').disabled = !alertWebhookConfigured || alertWebhookBusy;
    $('#send-alert-webhook').disabled = !alertWebhookConfigured || alertWebhookBusy || activeAlertsCache.length === 0;
  }

  async function loadAlertWebhook() {
    try {
      const data = await api('/api/alerts/webhook');
      alertWebhookConfigured = data?.configured === true;
      setAlertWebhookStatus(
        alertWebhookConfigured
          ? 'Webhook URL saved and hidden. Nothing is sent automatically.'
          : 'No webhook saved. Add a URL to enable manual delivery.',
        alertWebhookConfigured ? 'success' : '',
      );
    } catch (error) {
      alertWebhookConfigured = false;
      setAlertWebhookStatus(`Could not load webhook status: ${error.message}`, 'error');
    }
    updateAlertWebhookControls();
  }

  async function saveAlertWebhook() {
    const input = $('#alert-webhook-url');
    const url = input.value.trim();
    if (!url) {
      setAlertWebhookStatus('Enter a webhook URL first.', 'error');
      input.focus();
      return;
    }
    if (!input.reportValidity() || alertWebhookBusy) return;
    alertWebhookBusy = true;
    updateAlertWebhookControls();
    setAlertWebhookStatus('Saving webhook URL…', 'pending');
    try {
      await api('/api/alerts/webhook', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ url }),
      });
      input.value = '';
      alertWebhookConfigured = true;
      setAlertWebhookStatus('Webhook URL saved and hidden. It will be used only when you choose a send action.', 'success');
      toast('Webhook URL saved locally.');
    } catch (error) {
      setAlertWebhookStatus(error.message, 'error');
    } finally {
      alertWebhookBusy = false;
      updateAlertWebhookControls();
    }
  }

  async function removeAlertWebhook() {
    if (!alertWebhookConfigured || alertWebhookBusy) return;
    alertWebhookBusy = true;
    updateAlertWebhookControls();
    setAlertWebhookStatus('Removing saved webhook…', 'pending');
    try {
      await api('/api/alerts/webhook', { method: 'DELETE' });
      alertWebhookConfigured = false;
      setAlertWebhookStatus('Webhook removed. No alert data was sent.', 'success');
      toast('Webhook removed.');
    } catch (error) {
      setAlertWebhookStatus(error.message, 'error');
    } finally {
      alertWebhookBusy = false;
      updateAlertWebhookControls();
    }
  }

  async function deliverAlertWebhook(testOnly) {
    if (!alertWebhookConfigured || alertWebhookBusy) return;
    if (!testOnly && activeAlertsCache.length === 0) {
      setAlertWebhookStatus('There are no active alerts to send.', 'error');
      return;
    }
    const alertsToSend = activeAlertsCache.slice(0, 25);
    alertWebhookBusy = true;
    updateAlertWebhookControls();
    setAlertWebhookStatus(testOnly ? 'Sending test event…' : `Sending ${alertsToSend.length} of ${activeAlertsCache.length} active alert(s)…`, 'pending');
    try {
      const endpoint = testOnly ? '/api/alerts/webhook/test' : '/api/alerts/webhook/send';
      const options = { method: 'POST' };
      if (!testOnly) {
        options.headers = { 'Content-Type': 'application/json' };
        options.body = JSON.stringify(window.DRouterAlertsDashboard.buildWebhookPayload(alertsToSend));
      }
      const result = await api(endpoint, options);
      setAlertWebhookStatus(
        testOnly
          ? `Test delivered successfully (HTTP ${result.status}). No alert details were included.`
          : `${alertsToSend.length} active alert(s) delivered successfully (HTTP ${result.status}).${activeAlertsCache.length > alertsToSend.length ? ` ${activeAlertsCache.length - alertsToSend.length} additional alert(s) not sent (25 per batch limit).` : ''}`,
        'success',
      );
      toast(testOnly ? 'Webhook test delivered.' : 'Active alerts delivered.');
    } catch (error) {
      setAlertWebhookStatus(error.message, 'error');
    } finally {
      alertWebhookBusy = false;
      updateAlertWebhookControls();
    }
  }

  function renderModelCatalog() {
    const catalog = window.DRouterModelCatalog;
    if (!catalog) return;
    const entries = catalog.buildCatalog(providersCache, combosCache);
    const search = $('#model-catalog-search').value;
    const filtered = catalog.filterCatalog(entries, search, $('#model-catalog-kind').value);
    $('#nav-model-count').textContent = String(entries.length);
    $('#model-catalog-count').textContent = entries.length
      ? `${filtered.length} of ${entries.length} model routes`
      : 'No model routes configured';
    $('#model-catalog-table-wrap').classList.toggle('is-empty', filtered.length === 0);
    $('#model-catalog-rows').innerHTML = catalog.renderRows(
      filtered,
      entries.length ? (search.trim() ? 'No model routes match this search.' : 'No routes match this filter.') : 'Add provider model mappings or create a combo to populate this catalog.',
    );
  }

  function renderClientSetup() {
    const clientSetup = window.DRouterClientSetup;
    if (!clientSetup) return;
    const select = $('#client-setup-model');
    const previous = select.value;
    const models = clientSetup.availableModels(providersCache, combosCache, window.DRouterModelCatalog);
    const selected = models.some((model) => model.name === previous) ? previous : (models[0]?.name || '');
    select.innerHTML = clientSetup.renderModelOptions(models, selected);
    select.disabled = models.length === 0;
    select.value = selected;
    $('#client-setup-base-url').textContent = clientSetup.apiBaseUrl(location.origin);
    $('#client-setup-empty').hidden = models.length > 0;
    $('#copy-client-setup-snippet').disabled = !selected;
    $('#client-setup-snippet').textContent = selected
      ? clientSetup.buildSnippet($('#client-setup-format').value, location.origin, selected)
      : 'No active model routes. Add or enable a provider model, then return to this panel.';
  }

  function renderPlayground() {
    const helper = window.DRouterRequestPlayground;
    const clientSetup = window.DRouterClientSetup;
    const select = $('#playground-model');
    if (!helper || !clientSetup || !select) return;
    const models = clientSetup.availableModels(providersCache, combosCache, window.DRouterModelCatalog);
    const previous = select.value;
    const selected = models.some((model) => model.name === previous) ? previous : (models[0]?.name || '');
    select.innerHTML = clientSetup.renderModelOptions(models, selected);
    select.disabled = models.length === 0 || playgroundRequestInFlight;
    select.value = selected;
    const send = $('#playground-send');
    send.disabled = models.length === 0 || playgroundRequestInFlight;
    send.textContent = playgroundRequestInFlight ? 'Sending…' : (models.length ? 'Send request' : 'No active routes');
    $('#playground-clear').disabled = playgroundRequestInFlight;
    if (!models.length && !playgroundRequestInFlight && (!$('#playground-status').dataset.state || $('#playground-status').dataset.state === 'ready')) {
      $('#playground-status').textContent = 'No active model routes. Add or enable a provider model, then try again.';
      $('#playground-status').dataset.state = 'ready';
    }
  }

  function clearPlaygroundResponse() {
    const hasRoutes = !$('#playground-model').disabled;
    $('#playground-status').textContent = hasRoutes ? 'Choose a route and enter a message.' : 'No active model routes. Add or enable a provider model, then try again.';
    $('#playground-status').dataset.state = 'ready';
    $('#playground-http').textContent = '—';
    $('#playground-latency').textContent = '—';
    $('#playground-tokens').textContent = '—';
    $('#playground-output').textContent = 'Response text appears here.';
    $('#playground-copy').disabled = true;
  }

  async function sendPlaygroundRequest(event) {
    event.preventDefault();
    const helper = window.DRouterRequestPlayground;
    let requestBody;
    try {
      requestBody = helper.buildRequest({
        model: $('#playground-model').value,
        systemPrompt: $('#playground-system').value,
        userMessage: $('#playground-message').value,
      });
    } catch (error) {
      $('#playground-status').textContent = error.message;
      $('#playground-status').dataset.state = 'error';
      return;
    }

    const keyField = $('#playground-api-key');
    const clientKey = keyField.value.trim();
    keyField.value = '';
    const headers = { 'Content-Type': 'application/json' };
    if (clientKey) headers.Authorization = `Bearer ${clientKey}`;
    playgroundRequestInFlight = true;
    renderPlayground();
    $('#playground-status').textContent = 'Sending request…';
    $('#playground-status').dataset.state = 'pending';
    $('#playground-http').textContent = '…';
    $('#playground-latency').textContent = '…';
    $('#playground-tokens').textContent = '…';
    $('#playground-output').textContent = 'Waiting for the selected route…';
    $('#playground-copy').disabled = true;
    const started = performance.now();

    try {
      const response = await fetch('/v1/chat/completions', {
        method: 'POST',
        headers,
        body: JSON.stringify(requestBody),
      });
      const rawBody = await response.text();
      const result = helper.parseResponse(response.status, rawBody, performance.now() - started);
      $('#playground-status').textContent = result.ok ? 'Request completed' : `Request failed (${result.status})`;
      $('#playground-status').dataset.state = result.ok ? 'success' : 'error';
      $('#playground-http').textContent = String(result.status);
      $('#playground-latency').textContent = `${result.elapsedMs} ms`;
      $('#playground-tokens').textContent = result.promptTokens == null || result.completionTokens == null
        ? 'Not reported'
        : `${formatCount(result.promptTokens)} in / ${formatCount(result.completionTokens)} out`;
      $('#playground-output').textContent = result.content || (result.ok ? 'The route returned an empty response.' : 'No error details were returned.');
      $('#playground-copy').disabled = !result.content;
    } catch (error) {
      $('#playground-status').textContent = 'Request could not reach the gateway';
      $('#playground-status').dataset.state = 'error';
      $('#playground-http').textContent = 'No response';
      $('#playground-latency').textContent = `${Math.round(performance.now() - started)} ms`;
      $('#playground-tokens').textContent = '—';
      $('#playground-output').textContent = error.message || 'Network error';
    } finally {
      playgroundRequestInFlight = false;
      renderPlayground();
    }
  }

  async function loadProviders() {
    let providers;
    try {
      providers = await api('/api/providers');
      providerAlertSourceFailed = false;
    } catch (error) {
      providerAlertSourceFailed = true;
      renderAlerts();
      throw error;
    }
    providersCache = providers;
    const list = $('#provider-list');
    list.innerHTML = providers.map(providerMarkup).join('');
    list.hidden = providers.length === 0;
    $('#empty-state').hidden = providers.length !== 0;
    $('#nav-provider-count').textContent = String(providers.filter((p) => p.enabled).length);
    renderQuotaDashboard(providers);
    renderModelCatalog();
    renderClientSetup();
    renderPlayground();
    providersReady = true;
    renderAlerts();
    list.querySelectorAll('.edit-provider').forEach((button) => button.addEventListener('click', () => openDialog(providersCache.find((provider) => provider.id === button.dataset.id))));
    list.querySelectorAll('.add-provider-model').forEach((button) => button.addEventListener('click', () => openCustomModelDialog(button.dataset.id)));
    list.querySelectorAll('.model-chip[data-alias]').forEach((button) => button.addEventListener('click', () => {
      const provider = providersCache.find((item) => item.id === button.dataset.providerId);
      const model = provider?.models.find((item) => item.alias === button.dataset.alias);
      openCustomModelDialog(button.dataset.providerId, model);
    }));

    list.querySelectorAll('.test-provider').forEach((button) => button.addEventListener('click', () => testProvider(button.dataset.id, button)));
    list.querySelectorAll('.discover-models').forEach((button) => button.addEventListener('click', () => discoverProviderModels(button.dataset.id, button)));
    list.querySelectorAll('.authorize-provider').forEach((button) => button.addEventListener('click', () => authorizeProvider(button.dataset.id, button)));
    list.querySelectorAll('.manage-accounts').forEach((button) => button.addEventListener('click', () => openAccountDialog(button.dataset.id)));
    list.querySelectorAll('.remove-provider').forEach((button) => button.addEventListener('click', () => removeProvider(button.dataset.id)));
  }

  function targetLabel(target) {
    const provider = providersCache.find((item) => item.id === target.provider_id);
    if (!provider) return `Missing provider · ${target.model_alias}`;
    const targetState = target.enabled === false ? ' (paused)' : '';
    return `${provider.name}${provider.enabled ? '' : ' (provider disabled)'}${targetState} · ${target.model_alias}`;
  }

  function comboMarkup(combo) {
    const enabledTargets = combo.targets.filter((target) => target.enabled !== false).length;
    const targets = combo.targets.map((target, index) => `<li class="${target.enabled === false ? 'paused-target' : ''}"><span class="target-number">${String(index + 1).padStart(2, '0')}</span><span>${escapeHtml(targetLabel(target))}</span></li>`).join('');
    const strategyLabel = combo.strategy === 'round_robin'
      ? `round-robin · ${Number(combo.sticky_limit) || 1} request${Number(combo.sticky_limit) === 1 ? '' : 's'} per starting target`
      : combo.strategy === 'smart' ? 'smart · recent performance'
        : combo.strategy === 'session_sticky' ? 'session sticky · last successful target'
          : combo.strategy === 'strict' ? 'strict · first target only'
            : combo.strategy === 'fusion' ? 'fusion · parallel panel + judge' : 'sequential fallback';
    return `<article class="combo-row" data-id="${escapeHtml(combo.id)}">
      <div class="combo-row-head"><div><strong>${escapeHtml(combo.name)}</strong><small>${enabledTargets}/${combo.targets.length} targets enabled · ${strategyLabel}</small></div><div class="combo-actions"><button class="mini-button edit-combo" type="button" data-id="${escapeHtml(combo.id)}">Edit</button><button class="mini-button danger remove-combo" type="button" data-id="${escapeHtml(combo.id)}" aria-label="Delete combo ${escapeHtml(combo.name)}">Delete</button></div></div>
      <ol class="combo-sequence">${targets}</ol>
    </article>`;
  }

  async function loadCombos() {
    combosCache = await api('/api/combos');
    renderModelCatalog();
    renderClientSetup();
    renderPlayground();
    const list = $('#combo-list');
    list.innerHTML = combosCache.map(comboMarkup).join('');
    list.hidden = combosCache.length === 0;
    $('#combo-empty').hidden = combosCache.length !== 0;
    list.querySelectorAll('.edit-combo').forEach((button) => button.addEventListener('click', () => openComboDialog(combosCache.find((combo) => combo.id === button.dataset.id))));
    list.querySelectorAll('.remove-combo').forEach((button) => button.addEventListener('click', () => removeCombo(button.dataset.id)));
  }

  function targetOptionMarkup(selected) {
    const selectedValue = selected ? JSON.stringify([selected.provider_id, selected.model_alias]) : '';
    const options = providersCache.flatMap((provider) => (provider.models || []).map((model) => {
      const value = JSON.stringify([provider.id, model.alias]);
      const label = `${provider.name}${provider.enabled ? '' : ' (disabled)'} · ${model.alias}`;
      return `<option value="${escapeHtml(value)}"${value === selectedValue ? ' selected' : ''}>${escapeHtml(label)}</option>`;
    })).join('');
    return `<option value="">Choose provider / model</option>${options}`;
  }

  function updateComboTargetControls() {
    const rows = [...comboTargetEditor.querySelectorAll('.combo-target-row')];
    rows.forEach((row, index) => {
      row.querySelector('.target-number').textContent = String(index + 1).padStart(2, '0');
      row.querySelector('select').setAttribute('aria-label', `Combo target ${index + 1}`);
      row.querySelector('.move-target-up').disabled = index === 0;
      row.querySelector('.move-target-down').disabled = index === rows.length - 1;
      row.querySelector('.remove-target').setAttribute('aria-label', `Remove fallback target ${index + 1}`);
      row.querySelector('.combo-target-enabled').setAttribute('aria-label', `Enable combo target ${index + 1}`);
      row.classList.toggle('paused-target-row', !row.querySelector('.combo-target-enabled').checked);
    });
    $('#add-combo-target').disabled = rows.length >= 12;
    renderComboPreview();
  }

  function renderComboPreview() {
    const rows = [...comboTargetEditor.querySelectorAll('.combo-target-row')];
    const targets = rows.map((row, index) => {
      try {
        const [provider_id, model_alias] = JSON.parse(row.querySelector('select').value);
        return { provider_id, model_alias, enabled: row.querySelector('.combo-target-enabled').checked, position: index + 1 };
      } catch { return null; }
    }).filter(Boolean);
    const strategy = $('#combo-strategy').value;
    const stickyLimit = Math.min(1000, Math.max(1, Number($('#combo-sticky-limit').value) || 1));
    const attempts = Math.max(1, Number($('#attempts-setting').value) || 4);
    const enabledTargets = targets.filter((target) => target.enabled);
    const fusionJudgeTarget = enabledTargets[enabledTargets.length - 1] || null;
    const previewTargets = strategy === 'strict'
      ? targets.slice(0, 1)
      : strategy === 'fusion'
        ? (enabledTargets.length > attempts
          ? enabledTargets.slice(0, Math.max(0, attempts - 1)).concat(fusionJudgeTarget ? [fusionJudgeTarget] : [])
          : enabledTargets)
        : enabledTargets.slice(0, attempts);
    const attemptLabel = strategy === 'strict' ? 'strict · first target only' : strategy === 'fusion' ? `max ${attempts} slots · panel + judge` : `max ${attempts} attempts`;
    const pausedCount = targets.filter((target) => !target.enabled).length;
    const routableCount = strategy === 'strict' ? Number(Boolean(targets[0]?.enabled)) : enabledTargets.length;
    $('#combo-preview-cap').textContent = `${routableCount} enabled · ${targets.length} configured${pausedCount ? ` · ${pausedCount} paused` : ''} · ${attemptLabel}`;
    $('#combo-preview-steps').innerHTML = previewTargets.length
      ? previewTargets.map((target, index) => {
        const provider = providersCache.find((item) => item.id === target.provider_id);
        const unavailable = !target.enabled || !provider || !provider.enabled;
        const cooldown = Number(provider?.cooldown_remaining_seconds || 0);
        const status = !target.enabled ? 'paused' : !provider ? 'missing provider' : !provider.enabled ? 'provider disabled' : cooldown > 0 ? `cooling ${cooldown}s` : '';
        const label = `${provider?.name || 'Missing provider'} · ${target.model_alias}${status ? ` · ${status}` : ''}`;
        const role = strategy === 'fusion' ? (target === fusionJudgeTarget ? 'judge' : 'panel') : '';
        const roleLabel = role ? ` · ${role}` : '';
        return `<li><span class="target-number">${String(target.position).padStart(2, '0')}</span><span class="${unavailable || cooldown > 0 ? 'preview-warning' : ''}">${escapeHtml(label)}${roleLabel ? `<small>${escapeHtml(roleLabel)}</small>` : ''}</span></li>`;
      }).join('')
      : '<li>No enabled target can be previewed. The combo will not route requests.</li>';
    const strategyNote = strategy === 'round_robin'
      ? `This preview starts at target 1 and holds each starting target for ${stickyLimit} request${stickyLimit === 1 ? '' : 's'} before rotating. If a target errors, normal fallback continues to the remaining targets in that same request.`
      : strategy === 'smart'
        ? 'This preview shows configured candidates. At runtime, smart routing ranks targets by seven-day success history, then successful-response p95 latency; without recent data it keeps this order.'
        : strategy === 'session_sticky'
          ? 'This preview shows configured candidates. At runtime, requests with the same X-D-Router-Session-ID prefer that session’s last successful provider/model; failures clear the preference and fall through to remaining targets.'
        : strategy === 'strict'
          ? 'Strict uses only target 1 and never switches to another provider/model. If target 1 is paused, it returns unavailable and does not promote target 2. Eligible accounts belonging to that provider may still be tried.'
        : strategy === 'fusion'
            ? 'Fusion runs enabled targets except the last enabled target in parallel as panels, then sends their results to that last enabled target as judge. It requires two enabled panels plus one enabled judge. Majority quorum uses a 150 ms grace window; if the judge fails, the first successful panel answer is used.'
          : 'Each request starts at target 1 and follows the listed order.';
    const runtimeNote = strategy === 'fusion'
      ? `Fusion accepts only non-streaming text chat without tools, images, structured output, Anthropic Messages, or embeddings. One request can make several provider calls and increase cost. Runtime may skip disabled or cooling providers; this preview does not test upstream availability.${attempts < 3 ? ' Maximum provider attempts must be at least 3 for two panel calls plus the judge.' : ''}`
      : strategy === 'session_sticky'
        ? 'Session IDs are keyed before storage (never kept in plaintext); state is memory-only, expires after 2 hours, and is capped at 5,000 sessions. Without the session header, routing follows the configured order.'
        : 'Runtime may skip disabled or cooling providers; this preview does not test upstream availability.';
    $('#combo-preview-note').textContent = `${strategyNote} ${runtimeNote}`;
  }

  function renderCleanupDependency() {
    const cleanupEnabled = $('#compact-setting').checked;
    const commandAwareEnabled = $('#command-aware-setting').checked;
    const status = $('#command-aware-dependency');
    status.textContent = cleanupEnabled
      ? (commandAwareEnabled
        ? 'Active for eligible tool output. If matching call metadata is missing, selected formats can be detected from the first 1 KiB (up to 10 MiB total); full validation still applies. Unknown formats get no extra filter; base blank-line cleanup may still run.'
        : 'Cleanup is on, but command-aware filters are off.')
      : (commandAwareEnabled
        ? 'Saved as on, but paused: command-aware filters run only while tool output cleanup is enabled.'
        : 'Command-aware filters run only while tool output cleanup is enabled.');
    status.classList.toggle('dependency-active', cleanupEnabled && commandAwareEnabled);
  }

  function addComboTargetRow(target = null) {
    const row = document.createElement('li');
    row.className = 'combo-target-row';
    row.innerHTML = `<span class="target-number"></span><select class="combo-target-select" required>${targetOptionMarkup(target)}</select><label class="combo-target-toggle"><input class="combo-target-enabled" type="checkbox"${target?.enabled === false ? '' : ' checked'}><span>Enabled</span></label><div class="target-row-actions"><button class="mini-button move-target-up" type="button" aria-label="Move target up">↑</button><button class="mini-button move-target-down" type="button" aria-label="Move target down">↓</button><button class="mini-button danger remove-target" type="button" aria-label="Remove target">×</button></div>`;
    row.querySelector('.combo-target-select').addEventListener('change', updateComboTargetControls);
    row.querySelector('.combo-target-enabled').addEventListener('change', updateComboTargetControls);
    comboTargetEditor.append(row);
    updateComboTargetControls();
  }

  function syncComboStickyLimitVisibility() {
    $('#combo-sticky-limit-row').hidden = $('#combo-strategy').value !== 'round_robin';
  }

  function openComboDialog(combo = null) {
    editingComboId = combo?.id || null;
    $('#combo-dialog-title').textContent = combo ? 'Edit model combo' : 'Create a model combo';
    $('#combo-name').value = combo?.name || '';
    $('#combo-strategy').value = combo?.strategy || 'sequential';
    $('#combo-sticky-limit').value = String(Math.min(1000, Math.max(1, Number(combo?.sticky_limit) || 1)));
    $('#combo-form-error').textContent = '';
    comboTargetEditor.replaceChildren();
    syncComboStickyLimitVisibility();
    (combo?.targets || [null, null]).forEach((target) => addComboTargetRow(target));
    comboDialog.showModal();
  }

  async function saveCombo(event) {
    event.preventDefault();
    $('#combo-form-error').textContent = '';
    const rows = [...comboTargetEditor.querySelectorAll('.combo-target-row')];
    const strategy = $('#combo-strategy').value;
    const stickyLimit = Number($('#combo-sticky-limit').value);
    if (strategy === 'round_robin' && (!Number.isInteger(stickyLimit) || stickyLimit < 1 || stickyLimit > 1000)) {
      $('#combo-form-error').textContent = 'Round-robin sticky limit must be a whole number from 1 to 1,000.';
      return;
    }
    const minimumTargets = strategy === 'fusion' ? 3 : 2;
    const maxAttempts = Math.max(1, Number($('#attempts-setting').value) || 4);
    if (strategy === 'fusion' && maxAttempts < 3) {
      $('#combo-form-error').textContent = 'Fusion needs Maximum provider attempts set to at least 3: two panel calls and one judge call.';
      return;
    }
    if (rows.length < minimumTargets || rows.length > 12) {
      $('#combo-form-error').textContent = strategy === 'fusion'
        ? 'Fusion needs 3–12 ordered targets: at least two panel targets and one final judge target.'
        : 'A combo needs 2–12 ordered targets.';
      return;
    }
    let targets;
    try {
      targets = rows.map((row) => {
        const [provider_id, model_alias] = JSON.parse(row.querySelector('select').value);
        return { provider_id, model_alias, enabled: row.querySelector('.combo-target-enabled').checked };
      });
    } catch {
      $('#combo-form-error').textContent = 'Choose a provider/model for every target.';
      return;
    }
    if (new Set(targets.map((target) => JSON.stringify([target.provider_id, target.model_alias]))).size !== targets.length) {
      $('#combo-form-error').textContent = 'The same provider/model cannot appear twice.';
      return;
    }
    if (strategy === 'fusion' && targets.filter((target) => target.enabled).length < 3) {
      $('#combo-form-error').textContent = 'Fusion requires at least two enabled panel targets and one enabled judge target.';
      return;
    }
    const payload = { name: $('#combo-name').value, strategy, targets };
    if (strategy === 'round_robin') payload.sticky_limit = stickyLimit;
    const path = editingComboId ? `/api/combos/${encodeURIComponent(editingComboId)}` : '/api/combos';
    try {
      await api(path, { method: editingComboId ? 'PUT' : 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(payload) });
      comboDialog.close();
      toast(editingComboId ? 'Combo updated.' : 'Combo saved locally.');
      await refresh();
    } catch (error) { $('#combo-form-error').textContent = error.message; }
  }

  async function removeCombo(id) {
    const combo = combosCache.find((item) => item.id === id);
    if (!window.confirm(`Delete the model combo "${combo?.name || id}"?`)) return;
    try {
      await api(`/api/combos/${encodeURIComponent(id)}`, { method: 'DELETE' });
      toast('Combo deleted.');
      await refresh();
    } catch (error) { toast(error.message); }
  }

  function tokenBreakdownMarkup(row) {
    const details = window.DRouterRequestLog.tokenDetails(row).filter(({ value }) => value !== null);
    if (!details.length) return '';
    return `<small class="token-breakdown-line">${details.map(({ label, value }) => `${label} ${formatCount(value)}`).join(' · ')}</small>`;
  }

  function attemptTokenDetailsMarkup(attempt) {
    const details = window.DRouterRequestLog.tokenDetails(attempt);
    if (!details.some(({ value }) => value !== null)) return '';
    const parts = details.map(({ label, value }) => `${label} ${value === null ? '—' : formatCount(value)}`);
    return `<span class="trace-usage-details">Token detail: ${parts.join(' · ')}</span>`;
  }

  function renderTokenDetailSummary(summary) {
    return window.DRouterRequestLog.tokenCoverage(summary).map(({ label, total, reported, attempts }) =>
      `<span><span><small>${label}</small><strong>${formatCount(total)}</strong></span><small>${formatCount(reported)} of ${formatCount(attempts)} attempts reported</small></span>`
    ).join('');
  }

  function analyticsRows(rows, labelKey) {
    const query = $('#analytics-filter').value.trim().toLocaleLowerCase();
    const filtered = rows.filter((row) => !query || String(row[labelKey] || '').toLocaleLowerCase().includes(query));
    if (!filtered.length) return `<tr><td colspan="4" class="table-empty">${query ? 'No entries match this filter.' : 'No usage in this period.'}</td></tr>`;
    return filtered.map((row) => {
      const tokens = Number(row.input_tokens || 0) + Number(row.output_tokens || 0);
      return `<tr><td title="${escapeHtml(row[labelKey])}">${escapeHtml(row[labelKey])}</td><td>${formatCount(row.requests)}</td><td class="token-cell">${formatCount(tokens)}${tokenBreakdownMarkup(row)}</td><td class="cost-cell" title="Unavailable when price or complete reported usage is missing">${formatCost(row.estimated_cost_usd)}</td></tr>`;
    }).join('');
  }

  function renderAnalytics() {
    if (!analyticsData) return;
    const data = analyticsData;
    const summary = data.summary || {};
    const tokens = Number(summary.input_tokens || 0) + Number(summary.output_tokens || 0);
    $('#analytics-summary').innerHTML = `<span><small>UPSTREAM ATTEMPTS</small><strong>${formatCount(summary.requests)}</strong></span><span><small>SUCCESSFUL</small><strong class="good">${formatCount(summary.succeeded)}</strong></span><span><small>FAILED</small><strong class="warn">${formatCount(summary.failed)}</strong></span><span><small>REPORTED TOKENS</small><strong>${formatCount(tokens)}</strong></span><span><small>EST. COST · USD</small><strong class="cost-value" title="Requires a saved price and complete reported usage for every attempt">${formatCost(summary.estimated_cost_usd)}</strong></span>`;
    $('#analytics-token-breakdown').innerHTML = renderTokenDetailSummary(summary);
    $('#analytics-model-rows').innerHTML = analyticsRows(data.by_model || [], 'model');
    $('#analytics-provider-rows').innerHTML = analyticsRows(data.by_provider || [], 'provider');
    const query = $('#analytics-filter').value.trim().toLocaleLowerCase();
    const days = (data.daily || []).filter((day) => !query || String(day.date || '').toLocaleLowerCase().includes(query));
    $('#analytics-daily-rows').innerHTML = days.length
      ? days.map((day) => `<tr><td>${escapeHtml(day.date)}</td><td>${formatCount(day.requests)}</td><td class="token-cell">${formatCount(Number(day.input_tokens || 0) + Number(day.output_tokens || 0))}${tokenBreakdownMarkup(day)}</td><td class="cost-cell">${formatCost(day.estimated_cost_usd)}</td></tr>`).join('')
      : `<tr><td colspan="4" class="table-empty">${query ? 'No entries match this filter.' : 'No usage in this period.'}</td></tr>`;
  }

  async function loadAnalytics() {
    const period = $('#analytics-period').value;
    const exportButton = $('#export-analytics');
    exportButton.disabled = true;
    try {
      const data = await api(`/api/analytics?period=${encodeURIComponent(period)}`);
      if ($('#analytics-period').value !== period) return;
      analyticsData = data;
      renderAnalytics();
    } finally {
      if ($('#analytics-period').value === period) exportButton.disabled = false;
    }
  }

  function renderLatency() {
    const summary = latencyData?.summary || {};
    const attempts = Number(summary.attempts || 0);
    const successRate = Number(summary.success_rate_percent);
    const sampleLabel = formatCount(summary.latency_samples || 0);
    const rateLabel = attempts && Number.isFinite(successRate) ? `${successRate.toFixed(1)}%` : '—';
    $('#latency-summary').innerHTML = `<span><small>UPSTREAM ATTEMPTS</small><strong>${formatCount(attempts)}</strong></span><span><small>MEASURED SAMPLES</small><strong>${sampleLabel}</strong></span><span><small>P50</small><strong>${window.DRouterLatencyDashboard.formatDuration(summary.p50_ms)}</strong></span><span><small>P95</small><strong>${window.DRouterLatencyDashboard.formatDuration(summary.p95_ms)}</strong></span><span><small>SUCCESS RATE</small><strong class="${successRate < 95 && attempts ? 'warn' : 'good'}">${rateLabel}</strong></span>`;
    $('#latency-provider-rows').innerHTML = window.DRouterLatencyDashboard.renderRows(latencyData?.by_provider);
    $('#latency-model-rows').innerHTML = window.DRouterLatencyDashboard.renderRows(latencyData?.by_model);
  }

  async function loadLatency() {
    const period = $('#latency-period').value;
    const button = $('#refresh-latency');
    button.disabled = true;
    button.textContent = 'Refreshing…';
    try {
      const data = await api(`/api/latency?period=${encodeURIComponent(period)}`);
      if ($('#latency-period').value !== period) return;
      latencyData = data;
      renderLatency();
    } catch (error) {
      if ($('#latency-period').value !== period) return;
      const message = escapeHtml(error.message || 'Could not load latency analytics.');
      $('#latency-summary').innerHTML = `<span><small>LATENCY DATA</small><strong class="warn">Unavailable</strong></span><span><small>DETAIL</small><strong title="${message}">${message}</strong></span>`;
      $('#latency-provider-rows').innerHTML = `<tr><td colspan="4" class="table-empty">Could not load provider latency: ${message}</td></tr>`;
      $('#latency-model-rows').innerHTML = `<tr><td colspan="4" class="table-empty">Could not load model latency: ${message}</td></tr>`;
      console.warn('D-router latency refresh failed:', error);
    } finally {
      if ($('#latency-period').value === period) {
        button.disabled = false;
        button.textContent = 'Refresh';
      }
    }
  }

  function budgetRows(items, label) {
    return items.length
      ? items.map((item) => `<tr><td title="${escapeHtml(item[label])}">${escapeHtml(item[label])}</td><td>${formatCount(item.requests)}</td><td class="cost-cell">${formatCost(item.estimated_cost_usd)}</td></tr>`).join('')
      : '<tr><td colspan="3" class="table-empty">No requests this month.</td></tr>';
  }

  function renderProviderCaps() {
    const body = $('#provider-cap-rows');
    const items = Array.isArray(budgetData?.provider_budgets) ? budgetData.provider_budgets : [];
    const providerIds = new Set(items.map((item) => String(item.provider_id)));
    for (const id of providerCapDraftDirty) {
      if (!providerIds.has(id)) {
        providerCapDraftDirty.delete(id);
        providerCapDrafts.delete(id);
      }
    }
    if (!items.length) {
      body.innerHTML = '<tr><td colspan="5" class="table-empty">Add a provider lane to set a monthly spending cap.</td></tr>';
      return;
    }
    body.innerHTML = items.map((item) => {
      const id = String(item.provider_id || '');
      const view = window.DRouterBudgetDashboard.providerCapState(item);
      const labels = {
        'not-set': ['No cap · not blocked', ''],
        under: ['Under cap', ''],
        near: ['Near cap', 'near'],
        blocked: ['At/over cap · skipped', 'blocked'],
        unknown: ['Spend unknown · skipped', 'blocked'],
      };
      const [label, statusClass] = labels[view.state];
      const inputValue = providerCapDraftDirty.has(id)
        ? providerCapDrafts.get(id)
        : (view.cap == null ? '' : String(view.cap));
      const spendLabel = view.spend == null ? 'Unavailable' : formatCost(view.spend);
      return `<tr data-provider-cap-id="${escapeHtml(id)}">
        <td><strong>${escapeHtml(item.provider || id)}</strong><small>${escapeHtml(item.tier || 'provider')} · ${formatCount(item.requests)} attempts</small></td>
        <td class="cost-cell" title="Monthly spend is estimated from saved prices and complete reported token usage">${spendLabel}</td>
        <td><input class="provider-cap-input" type="number" min="0.01" step="any" inputmode="decimal" value="${escapeHtml(inputValue)}" aria-label="Monthly USD cap for ${escapeHtml(item.provider || id)}"></td>
        <td><span class="provider-cap-status ${statusClass}" role="status">${label}</span></td>
        <td><div class="provider-cap-actions"><button class="mini-button save-provider-cap" type="button" data-id="${escapeHtml(id)}">Save</button><button class="mini-button danger remove-provider-cap" type="button" data-id="${escapeHtml(id)}"${view.cap == null ? ' disabled' : ''}>Remove</button></div></td>
      </tr>`;
    }).join('');
    body.querySelectorAll('tr[data-provider-cap-id]').forEach((row) => {
      const id = row.dataset.providerCapId;
      row.querySelector('.provider-cap-input').addEventListener('input', (event) => {
        providerCapDrafts.set(id, event.target.value);
        providerCapDraftDirty.add(id);
      });
    });
    body.querySelectorAll('.save-provider-cap').forEach((button) => {
      button.addEventListener('click', () => saveProviderCap(button.dataset.id, button));
    });
    body.querySelectorAll('.remove-provider-cap').forEach((button) => {
      button.addEventListener('click', () => removeProviderCap(button.dataset.id, button));
    });
  }

  async function saveProviderCap(id, button) {
    const row = button.closest('tr');
    const amount = Number(row.querySelector('.provider-cap-input').value);
    if (!Number.isFinite(amount) || amount <= 0) {
      toast('Enter a finite monthly cap greater than zero, or choose Remove.');
      return;
    }
    button.disabled = true;
    try {
      await api(`/api/providers/${encodeURIComponent(id)}/budget`, {
        method: 'PUT', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ monthly_budget_usd: amount }),
      });
      providerCapDraftDirty.delete(id);
      providerCapDrafts.delete(id);
      toast('Provider monthly cap saved.');
      await loadBudget();
    } catch (error) {
      toast(error.message);
    } finally {
      button.disabled = false;
    }
  }

  async function removeProviderCap(id, button) {
    button.disabled = true;
    try {
      await api(`/api/providers/${encodeURIComponent(id)}/budget`, {
        method: 'PUT', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ monthly_budget_usd: null }),
      });
      providerCapDraftDirty.delete(id);
      providerCapDrafts.delete(id);
      toast('Provider monthly cap removed.');
      await loadBudget();
    } catch (error) {
      toast(error.message);
    } finally {
      button.disabled = false;
    }
  }

  function renderBudget() {
    if (!budgetData) return;
    const view = window.DRouterBudgetDashboard.summarize(budgetData);
    const monthDate = new Date(`${budgetData.month}-01T00:00:00Z`);
    $('#budget-month').textContent = Number.isNaN(monthDate.getTime())
      ? `${budgetData.month || 'Current month'} · UTC`
      : `${new Intl.DateTimeFormat('en-US', { month: 'long', year: 'numeric', timeZone: 'UTC' }).format(monthDate)} · UTC`;
    $('#monthly-budget-input').value = window.DRouterBudgetDashboard.inputValue(
      $('#monthly-budget-input').value, view.budget, budgetDraftDirty,
    );
    $('#clear-monthly-budget').disabled = view.budget == null;
    $('#budget-spend').textContent = formatCost(view.spend);
    $('#budget-limit').textContent = view.budget == null ? 'No limit' : formatCost(view.budget);
    $('#budget-remaining').textContent = view.remaining == null
      ? '—'
      : view.remaining >= 0 ? formatCost(view.remaining) : `${formatCost(Math.abs(view.remaining))} over`;
    const meter = $('#budget-progress');
    const boundedPercent = view.percent == null ? 0 : Math.max(0, Math.min(100, view.percent));
    $('#budget-progress-fill').style.width = `${boundedPercent}%`;
    meter.setAttribute('aria-valuenow', String(Math.round(boundedPercent)));
    meter.setAttribute('aria-valuetext', view.percent == null ? 'Budget usage unavailable' : `${Math.round(view.percent)} percent of monthly limit`);
    meter.classList.toggle('budget-near', view.state === 'near');
    meter.classList.toggle('budget-over', view.state === 'over');
    $('#budget-utilization').textContent = view.percent == null ? '—' : `${Math.round(view.percent)}%`;
    $('#budget-progress-label').textContent = view.budget == null
      ? 'No monthly limit configured'
      : view.spend == null ? 'Estimated spend unavailable' : `${formatCost(view.spend)} of ${formatCost(view.budget)}`;
    const status = $('#budget-status');
    status.classList.toggle('budget-status-warn', view.state === 'near' || view.state === 'over' || view.state === 'unknown');
    status.textContent = view.state === 'unknown'
      ? 'Cost is unavailable because at least one attempt lacks a saved model rate or complete reported token usage.'
      : view.state === 'not-set'
        ? `Current month spend is ${formatCost(view.spend)}. Set a limit to track how close usage is to your target.`
        : view.state === 'over'
          ? `Estimated spend is over the monthly limit by ${formatCost(Math.abs(view.remaining))}. Routing is not blocked.`
          : view.state === 'near'
            ? `You have used ${Math.round(view.percent)}% of this month’s limit. Routing is not blocked.`
            : `${formatCost(view.remaining)} remains in this month’s estimated budget.`;
    $('#budget-model-rows').innerHTML = budgetRows(budgetData.by_model || [], 'model');
    $('#budget-provider-rows').innerHTML = budgetRows(budgetData.by_provider || [], 'provider');
    const days = budgetData.daily || [];
    $('#budget-daily-rows').innerHTML = days.length
      ? days.map((day) => `<tr><td>${escapeHtml(day.date)}</td><td>${formatCount(day.requests)}</td><td class="cost-cell">${formatCost(day.estimated_cost_usd)}</td></tr>`).join('')
      : '<tr><td colspan="3" class="table-empty">No requests this month.</td></tr>';
    renderProviderCaps();
  }

  async function loadBudget() {
    try {
      budgetData = await api('/api/budget');
      budgetAlertSourceFailed = false;
    } catch (error) {
      budgetAlertSourceFailed = true;
      $('#provider-cap-rows').innerHTML = '<tr><td colspan="5" class="table-empty">Provider spend is unavailable. Use Refresh to retry.</td></tr>';
      renderAlerts();
      throw error;
    }
    renderBudget();
    budgetReady = true;
    renderAlerts();
  }

  async function saveBudget(event) {
    event.preventDefault();
    const amount = Number($('#monthly-budget-input').value);
    if (!Number.isFinite(amount) || amount <= 0) {
      toast('Enter a finite monthly limit greater than zero.');
      return;
    }
    const submit = $('#monthly-budget-form button[type="submit"]');
    submit.disabled = true;
    const draftVersion = budgetDraftVersion;
    try {
      await api('/api/budget', { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ monthly_budget_usd: amount }) });
      if (budgetDraftVersion === draftVersion) budgetDraftDirty = false;
      toast('Monthly budget saved.');
      await loadBudget();
    } catch (error) {
      toast(error.message);
    } finally {
      submit.disabled = false;
    }
  }

  async function clearBudget() {
    if (!budgetData || budgetData.monthly_budget_usd == null) return;
    const button = $('#clear-monthly-budget');
    button.disabled = true;
    const draftVersion = budgetDraftVersion;
    try {
      await api('/api/budget', { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ monthly_budget_usd: null }) });
      if (budgetDraftVersion === draftVersion) budgetDraftDirty = false;
      toast('Monthly budget limit removed.');
      await loadBudget();
    } catch (error) {
      toast(error.message);
    } finally {
      button.disabled = !budgetData?.monthly_budget_usd;
    }
  }

  function csvField(value) {
    return `"${String(value ?? '').replace(/"/g, '""')}"`;
  }

  function exportAnalytics() {
    if (!analyticsData) { toast('Analytics are still loading.'); return; }
    const filter = $('#analytics-filter').value.trim();
    const summary = analyticsData.summary || {};
    const rows = [['section', 'period', 'filter', 'label', 'attempts', 'input_tokens', 'output_tokens', 'total_tokens', 'cached_input_tokens', 'cached_input_reported_events', 'cache_creation_input_tokens', 'cache_creation_input_reported_events', 'reasoning_output_tokens', 'reasoning_output_reported_events', 'estimated_cost_usd']];
    const add = (section, label, item) => rows.push([
      section, analyticsData.period, filter, label, item.requests,
      item.input_tokens, item.output_tokens,
      Number(item.input_tokens || 0) + Number(item.output_tokens || 0),
      item.cached_input_tokens, item.cached_input_reported_events,
      item.cache_creation_input_tokens, item.cache_creation_input_reported_events,
      item.reasoning_output_tokens, item.reasoning_output_reported_events,
      item.estimated_cost_usd,
    ]);
    add('summary', 'All usage', summary);
    const query = filter.toLocaleLowerCase();
    (analyticsData.by_model || []).filter((item) => !query || String(item.model || '').toLocaleLowerCase().includes(query)).forEach((item) => add('model', item.model, item));
    (analyticsData.by_provider || []).filter((item) => !query || String(item.provider || '').toLocaleLowerCase().includes(query)).forEach((item) => add('provider', item.provider, item));
    (analyticsData.daily || []).filter((item) => !query || String(item.date || '').toLocaleLowerCase().includes(query)).forEach((item) => add('day', item.date, item));
    const csv = `\uFEFF${rows.map((row) => row.map(csvField).join(',')).join('\r\n')}`;
    const url = URL.createObjectURL(new Blob([csv], { type: 'text/csv;charset=utf-8' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = `d-router-analytics-${analyticsData.period || 'custom'}.csv`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    toast('Analytics CSV exported.');
  }

  function resetModelPriceForm() {
    editingModelPrice = null;
    $('#model-price-form').reset();
    $('#model-price-model').disabled = false;
    $('#cancel-price-edit').hidden = true;
    $('#model-price-form button[type="submit"]').textContent = 'Save rate';
  }

  async function loadModelPrices() {
    modelPricesCache = await api('/api/model-prices');
    const tbody = $('#model-price-rows');
    tbody.innerHTML = modelPricesCache.length ? modelPricesCache.map((price) => `<tr><td title="${escapeHtml(price.model)}">${escapeHtml(price.model)}</td><td class="cost-cell">${formatCost(price.input_usd_per_million)}</td><td class="cost-cell">${formatCost(price.output_usd_per_million)}</td><td><div class="price-row-actions"><button class="mini-button edit-model-price" type="button" data-model="${escapeHtml(price.model)}" aria-label="Edit price for ${escapeHtml(price.model)}">Edit</button><button class="mini-button danger delete-model-price" type="button" data-model="${escapeHtml(price.model)}" aria-label="Delete price for ${escapeHtml(price.model)}">Delete</button></div></td></tr>`).join('') : '<tr><td colspan="4" class="table-empty">No model prices configured. Costs remain unavailable until rates are entered.</td></tr>';
  }

  function editModelPrice(model) {
    const price = modelPricesCache.find((item) => item.model === model);
    if (!price) return;
    editingModelPrice = model;
    $('#model-price-model').value = price.model;
    $('#model-price-model').disabled = true;
    $('#model-price-input').value = String(price.input_usd_per_million);
    $('#model-price-output').value = String(price.output_usd_per_million);
    $('#cancel-price-edit').hidden = false;
    $('#model-price-form button[type="submit"]').textContent = 'Update rate';
    $('#model-price-input').focus();
  }

  async function saveModelPrice(event) {
    event.preventDefault();
    const isEditing = editingModelPrice !== null;
    const model = editingModelPrice || $('#model-price-model').value.trim();
    const payload = {
      input_usd_per_million: Number($('#model-price-input').value),
      output_usd_per_million: Number($('#model-price-output').value),
    };
    if (!model || !Number.isFinite(payload.input_usd_per_million) || payload.input_usd_per_million < 0 || !Number.isFinite(payload.output_usd_per_million) || payload.output_usd_per_million < 0) {
      toast('Enter a model name and finite, non-negative rates.');
      return;
    }
    try {
      await api(`/api/model-prices/${encodeURIComponent(model)}`, { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(payload) });
      resetModelPriceForm();
      toast(isEditing ? 'Model price updated.' : 'Model price saved.');
      await refresh();
    } catch (error) { toast(error.message); }
  }

  async function deleteModelPrice(model) {
    if (!window.confirm(`Delete the saved price for “${model}”? Cost for this model will become unavailable.`)) return;
    try {
      await api(`/api/model-prices/${encodeURIComponent(model)}`, { method: 'DELETE' });
      if (editingModelPrice === model) resetModelPriceForm();
      toast('Model price deleted.');
      await refresh();
    } catch (error) { toast(error.message); }
  }

  function renderLogs() {
    const groups = window.DRouterRequestLog.groupEvents(logsCache);
    const rows = window.DRouterRequestLog.filterGroups(groups, {
      query: $('#log-search').value,
      outcome: $('#log-outcome').value,
      period: $('#log-period').value,
    });
    filteredLogsCache = rows;
    $('#export-logs').disabled = rows.length === 0;
    $('#log-filter-count').textContent = `${rows.length} of ${groups.length} requests loaded · newest 200 max`;
    const tbody = $('#log-rows');
    if (!rows.length) {
      const message = logsCache.length ? 'No requests match these filters.' : 'No request traces yet. Traffic will appear here when a client calls the gateway.';
      tbody.innerHTML = `<tr><td colspan="7" class="table-empty">${message}</td></tr>`;
      return;
    }
    tbody.innerHTML = rows.map((row) => {
      const tokens = Number(row.input_tokens || 0) + Number(row.output_tokens || 0);
      const result = row.outcome === 'success' ? 'success' : 'failed';
      const shortId = String(row.request_id || '').slice(0, 8);
      const escapedId = escapeHtml(row.request_id);
      const traceId = `request-trace-${escapedId}`;
      const expanded = expandedTraceIds.has(row.request_id);
      const date = new Date(row.at);
      const when = Number.isNaN(date.getTime()) ? '—' : date.toLocaleString();
      const attemptRows = row.attempts.map((attempt, index) => {
        const attemptResult = attempt.outcome === 'success'
          ? 'Success'
          : attempt.http_status ? `HTTP ${Number(attempt.http_status)}` : ({
            credential_error: 'Credential error',
            transport_error: 'Connection failed',
            http_error: 'Upstream HTTP error',
            response_read_error: 'Response read failed',
            invalid_json: 'Invalid upstream response',
          }[attempt.failure_kind] || 'Failed');
        return `<li><span class="trace-attempt-index">TRY ${Number(attempt.attempt_index) || index + 1}</span><div class="trace-attempt-copy"><strong>${escapeHtml(attempt.provider || attempt.provider_id || 'Provider')}</strong><span>Account: ${escapeHtml(attempt.account_name || '—')}</span><span>Upstream model: ${escapeHtml(attempt.upstream_model || '—')}</span>${attemptTokenDetailsMarkup(attempt)}</div><span class="trace-attempt-result ${attempt.outcome === 'success' ? 'success' : 'failure'}">${escapeHtml(attemptResult)}</span><span class="trace-attempt-latency">${formatCount(attempt.duration_ms)} ms</span></li>`;
      }).join('');
      return `<tr><td class="request-time" title="${escapeHtml(row.at)}">${escapeHtml(when)}</td><td class="request-id" title="${escapedId}"><button class="trace-toggle" type="button" data-trace-id="${escapedId}" aria-expanded="${expanded}" aria-controls="${traceId}"><span>${escapeHtml(shortId)}</span><span class="trace-attempt-count">${row.attempts.length} ${row.attempts.length === 1 ? 'attempt' : 'attempts'} ${expanded ? '▾' : '▸'}</span></button></td><td>${escapeHtml(row.model)}</td><td class="trace-route" title="${escapeHtml(row.provider)}">${escapeHtml(row.provider)}</td><td><span class="result-pill ${result === 'failed' ? 'failure' : ''}">${result}${row.http_status ? ` · ${Number(row.http_status)}` : ''}</span></td><td class="token-cell">${formatCount(tokens)}</td><td class="latency-cell">${formatCount(row.duration_ms)} ms</td></tr><tr class="trace-detail-row" ${expanded ? '' : 'hidden'}><td colspan="7"><ol id="${traceId}" class="trace-attempt-list">${attemptRows}</ol></td></tr>`;
    }).join('');
  }

  async function loadLogs() {
    logsCache = await api('/api/logs');
    renderLogs();
  }

  function exportLogs() {
    if (!filteredLogsCache.length) { toast('No requests match the current filters.'); return; }
    const attempts = filteredLogsCache.flatMap((group) => group.attempts);
    const csv = window.DRouterRequestLog.toCsv(attempts);
    const url = URL.createObjectURL(new Blob([csv], { type: 'text/csv;charset=utf-8' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = `d-router-requests-${new Date().toISOString().slice(0, 10)}.csv`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    $('#log-export-status').textContent = `${attempts.length} attempt records across ${filteredLogsCache.length} requests exported as CSV.`;
    toast(`Exported ${attempts.length} attempt records from ${filteredLogsCache.length} requests.`);
  }

  function clientKeyIsExpired(key) {
    if (key.expires_at === null || key.expires_at === undefined) return false;
    const expiresAt = Date.parse(key.expires_at);
    return !Number.isFinite(expiresAt) || expiresAt <= Date.now();
  }

  function localDateTimeInput(value) {
    if (!value) return '';
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return '';
    return new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString().slice(0, 19);
  }

  function readClientKeyExpiry(selector) {
    const value = $(selector).value;
    if (!value) return null;
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) throw new Error('Choose a valid expiry date and time.');
    return date.toISOString();
  }

  function clientKeyMarkup(key) {
    const created = new Date(key.created_at);
    const createdLabel = Number.isNaN(created.getTime()) ? '—' : created.toLocaleString();
    const expired = clientKeyIsExpired(key);
    const expiresAt = key.expires_at === null || key.expires_at === undefined ? null : new Date(key.expires_at);
    const expiresLabel = !expiresAt ? 'Never' : Number.isNaN(expiresAt.getTime()) ? 'Invalid (blocked)' : expired ? 'Expired' : expiresAt.toLocaleString();
    const action = key.enabled ? 'Disable' : 'Enable';
    const allowedModels = Array.isArray(key.allowed_models) ? key.allowed_models : [];
    const allowedAccounts = key.allowed_accounts === null || key.allowed_accounts === undefined ? null : (Array.isArray(key.allowed_accounts) ? key.allowed_accounts : []);
    const allowedEndpoints = key.allowed_endpoints === null || key.allowed_endpoints === undefined ? null : (Array.isArray(key.allowed_endpoints) ? key.allowed_endpoints : []);
    const modelScope = allowedModels.length ? `${allowedModels.length} model${allowedModels.length === 1 ? '' : 's'}` : 'All models';
    const accountScope = allowedAccounts === null ? 'all accounts' : `${allowedAccounts.length} account${allowedAccounts.length === 1 ? '' : 's'}`;
    const endpointScope = allowedEndpoints === null ? 'all endpoints' : `${allowedEndpoints.length} endpoint${allowedEndpoints.length === 1 ? '' : 's'}`;
    const scope = `${modelScope} · ${accountScope} · ${endpointScope}`;
    const rateLimit = key.requests_per_minute == null ? 'Unlimited' : `${escapeHtml(key.requests_per_minute)}`;
    const statusLabel = expired ? 'expired' : key.enabled ? 'enabled' : 'disabled';
    const statusClass = key.enabled && !expired ? 'enabled' : 'disabled';
    return `<tr><td>${escapeHtml(key.name)}</td><td>${escapeHtml(scope)}</td><td>${rateLimit}</td><td class="key-prefix"><code>${escapeHtml(key.prefix)}••••••</code></td><td>${escapeHtml(createdLabel)}</td><td>${escapeHtml(expiresLabel)}</td><td><span class="key-status ${statusClass}">${statusLabel}</span></td><td><div class="key-row-actions"><button class="mini-button edit-client-key-models" type="button" data-id="${escapeHtml(key.id)}" aria-label="Edit access controls for ${escapeHtml(key.name)}">Access</button><button class="mini-button rotate-client-key" type="button" data-id="${escapeHtml(key.id)}" aria-label="Rotate secret for ${escapeHtml(key.name)}">Rotate</button><button class="mini-button toggle-client-key" type="button" data-id="${escapeHtml(key.id)}" aria-label="${action} key ${escapeHtml(key.name)}">${action}</button><button class="mini-button danger revoke-client-key" type="button" data-id="${escapeHtml(key.id)}" aria-label="Revoke key ${escapeHtml(key.name)}">Revoke</button></div></td></tr>`;
  }

  async function loadClientKeys() {
    const data = await api('/api/client-keys');
    clientKeysCache = data.keys || [];
    const activeCount = clientKeysCache.filter((key) => key.enabled && !clientKeyIsExpired(key)).length;
    $('#require-client-key').checked = Boolean(data.require_api_key);
    $('#nav-client-key-count').textContent = String(activeCount);
    $('#client-key-access-status').textContent = data.require_api_key
      ? 'Every /v1 request needs an enabled, unexpired client key or the configured D_ROUTER_API_KEY.'
      : 'Managed keys are optional. D_ROUTER_API_KEY stays enforced when configured; otherwise /v1 is open on this local instance.';
    const rows = $('#client-key-rows');
    rows.innerHTML = clientKeysCache.length
      ? clientKeysCache.map(clientKeyMarkup).join('')
      : '<tr><td colspan="8" class="table-empty">No client keys created.</td></tr>';
    $('#client-key-empty').hidden = clientKeysCache.length !== 0;
    rows.querySelectorAll('.edit-client-key-models').forEach((button) => button.addEventListener('click', () => openClientKeyModelsDialog(button.dataset.id)));
    rows.querySelectorAll('.toggle-client-key').forEach((button) => button.addEventListener('click', () => toggleClientKey(button.dataset.id)));
    rows.querySelectorAll('.rotate-client-key').forEach((button) => button.addEventListener('click', () => rotateClientKey(button.dataset.id)));
    rows.querySelectorAll('.revoke-client-key').forEach((button) => button.addEventListener('click', () => revokeClientKey(button.dataset.id)));
  }

  function openClientKeyDialog() {
    $('#client-key-form-error').textContent = '';
    clientKeyForm.reset();
    renderClientKeyAccountChoices('#new-client-key-accounts', null);
    renderClientKeyEndpointChoices('#new-client-key-endpoints', null);
    clientKeyDialog.showModal();
  }

  async function createClientKey(event) {
    event.preventDefault();
    $('#client-key-form-error').textContent = '';
    const name = String(new FormData(clientKeyForm).get('name') || '').trim();
    if (!name) { $('#client-key-form-error').textContent = 'Enter a name for this key.'; return; }
    const allowed_models = parseAllowedModels($('#new-client-key-models').value);
    const rpmInput = $('#new-client-key-requests-per-minute').value.trim();
    const requests_per_minute = rpmInput ? Number(rpmInput) : null;
    try {
      const allowed_accounts = readAllowedAccounts('#new-client-key-accounts-enabled', '#new-client-key-accounts');
      const allowed_endpoints = readAllowedEndpoints('#new-client-key-endpoints-enabled', '#new-client-key-endpoints');
      const expires_at = readClientKeyExpiry('#new-client-key-expires-at');
      const result = await api('/api/client-keys', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ name, allowed_models, allowed_accounts, allowed_endpoints, requests_per_minute, expires_at }) });
      createdClientKeyId = result.id;
      $('#created-client-key-value').textContent = result.key;
      $('#client-key-created').hidden = false;
      clientKeyDialog.close();
      toast('Key created. Copy it now; it will not be shown again.');
      await refresh();
    } catch (error) { $('#client-key-form-error').textContent = error.message; }
  }

  function parseAllowedModels(value) {
    return [...new Set(String(value || '').split(/\r?\n/).map((model) => model.trim()).filter(Boolean))];
  }

  function availableClientKeyAccounts() {
    return providersCache.flatMap((provider) => (Array.isArray(provider.accounts) ? provider.accounts : []).map((account) => ({
      provider_id: provider.id,
      provider_name: provider.name,
      provider_enabled: provider.enabled,
      account_id: account.id,
      account_name: account.name,
      account_enabled: account.enabled,
      credential_status: account.has_api_key && account.oauth_enabled
        ? 'API key and OAuth set'
        : account.has_api_key
          ? 'API key configured'
          : account.oauth_enabled
            ? 'OAuth credentials configured'
            : account.oauth_configured
              ? 'OAuth configured; not authorized'
              : 'no credentials',
    })));
  }

  function renderClientKeyAccountChoices(listSelector, allowedAccounts) {
    const list = $(listSelector);
    if (!list) return;
    const accounts = availableClientKeyAccounts();
    const selectedAccounts = Array.isArray(allowedAccounts) ? allowedAccounts : [];
    const selected = new Set(selectedAccounts.map((item) => `${item.provider_id}\u0000${item.account_id}`));
    const current = new Set(accounts.map((account) => `${account.provider_id}\u0000${account.account_id}`));
    const rows = accounts.map((account) => {
      const key = `${account.provider_id}\u0000${account.account_id}`;
      const isSelected = selected.has(key);
      const unavailable = !account.provider_enabled || !account.account_enabled;
      const state = [!account.provider_enabled && 'provider disabled', !account.account_enabled && 'account disabled', account.credential_status].filter(Boolean).join(' · ');
      const label = `${account.provider_name} · ${account.account_name}${state ? ` (${state})` : ''}`;
      return `<label class="client-key-account-option${unavailable ? ' is-unavailable' : ''}"><input type="checkbox" value="${escapeHtml(JSON.stringify({ provider_id: account.provider_id, account_id: account.account_id }))}"${isSelected ? ' checked' : ''}${unavailable ? ' data-unavailable="true"' : ''}${unavailable && !isSelected ? ' disabled' : ''}><span>${escapeHtml(label)}</span></label>`;
    });
    selectedAccounts.filter((item) => !current.has(`${item.provider_id}\u0000${item.account_id}`)).forEach((item) => {
      const label = `${item.provider_id} · ${item.account_id} (saved account unavailable; uncheck to remove)`;
      rows.push(`<label class="client-key-account-option is-unavailable"><input type="checkbox" checked data-unavailable="true" value="${escapeHtml(JSON.stringify({ provider_id: item.provider_id, account_id: item.account_id }))}"><span>${escapeHtml(label)}</span></label>`);
    });
    list.innerHTML = rows.length
      ? rows.join('')
      : '<p class="client-key-account-empty">No provider accounts are available. Add an account under Providers to restrict a key by account.</p>';
    list.querySelectorAll('input[data-unavailable="true"]').forEach((input) => input.addEventListener('change', () => {
      if (!input.checked) input.disabled = true;
    }));
  }

  function readAllowedAccounts(toggleSelector, listSelector) {
    if (!$(toggleSelector).checked) return null;
    const list = $(listSelector);
    if (list.querySelector('input[data-unavailable="true"]:checked')) {
      throw new Error('Uncheck disabled or unavailable saved accounts before saving this restricted scope.');
    }
    return [...list.querySelectorAll('input[type="checkbox"]:checked')].map((input) => {
      try { return JSON.parse(input.value); } catch { return null; }
    }).filter(Boolean);
  }

  function renderClientKeyEndpointChoices(listSelector, allowedEndpoints) {
    const list = $(listSelector);
    if (!list) return;
    const selected = new Set(Array.isArray(allowedEndpoints)
      ? allowedEndpoints
      : clientApiEndpoints.map((endpoint) => endpoint.value));
    list.innerHTML = clientApiEndpoints.map((endpoint) => {
      const checked = selected.has(endpoint.value) ? ' checked' : '';
      return `<label class="client-key-account-option"><input type="checkbox" value="${endpoint.value}"${checked}><span>${escapeHtml(endpoint.label)}</span></label>`;
    }).join('');
  }

  function readAllowedEndpoints(toggleSelector, listSelector) {
    if (!$(toggleSelector).checked) return null;
    const list = $(listSelector);
    return [...list.querySelectorAll('input[type="checkbox"]:checked')].map((input) => input.value);
  }

  function openClientKeyModelsDialog(id) {
    const key = clientKeysCache.find((item) => item.id === id);
    if (!key) return;
    editingClientKeyId = id;
    $('#client-key-models-title').textContent = `Client access · ${key.name}`;
    $('#client-key-models-editor').value = (key.allowed_models || []).join('\n');
    const accountRestricted = Array.isArray(key.allowed_accounts);
    $('#client-key-accounts-enabled').checked = accountRestricted;
    renderClientKeyAccountChoices('#client-key-accounts', accountRestricted ? key.allowed_accounts : null);
    const endpointRestricted = Array.isArray(key.allowed_endpoints);
    $('#client-key-endpoints-enabled').checked = endpointRestricted;
    renderClientKeyEndpointChoices('#client-key-endpoints', endpointRestricted ? key.allowed_endpoints : null);
    $('#client-key-rpm-editor').value = key.requests_per_minute ?? '';
    $('#client-key-expires-at-editor').value = localDateTimeInput(key.expires_at);
    $('#client-key-models-error').textContent = '';
    clientKeyModelsDialog.showModal();
  }

  async function saveClientKeyModels(event) {
    event.preventDefault();
    if (!editingClientKeyId) return;
    $('#client-key-models-error').textContent = '';
    const allowed_models = parseAllowedModels($('#client-key-models-editor').value);
    const rpmInput = $('#client-key-rpm-editor').value.trim();
    const requests_per_minute = rpmInput ? Number(rpmInput) : null;
    try {
      const allowed_accounts = readAllowedAccounts('#client-key-accounts-enabled', '#client-key-accounts');
      const allowed_endpoints = readAllowedEndpoints('#client-key-endpoints-enabled', '#client-key-endpoints');
      const expires_at = readClientKeyExpiry('#client-key-expires-at-editor');
      await api(`/api/client-keys/${encodeURIComponent(editingClientKeyId)}/access`, {
        method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ allowed_models, allowed_accounts, allowed_endpoints, requests_per_minute, expires_at }),
      });
      clientKeyModelsDialog.close();
      editingClientKeyId = null;
      toast('Client access controls updated.');
      await loadClientKeys();
    } catch (error) { $('#client-key-models-error').textContent = error.message; }
  }

  async function toggleClientKey(id) {
    const key = clientKeysCache.find((item) => item.id === id);
    if (!key) return;
    try {
      await api(`/api/client-keys/${encodeURIComponent(id)}`, { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ enabled: !key.enabled }) });
      toast(key.enabled ? 'Client key disabled.' : 'Client key enabled.');
      await refresh();
    } catch (error) { toast(error.message); }
  }

  async function revokeClientKey(id) {
    const key = clientKeysCache.find((item) => item.id === id);
    if (!window.confirm(`Revoke the client key “${key?.name || id}”? Apps using it will lose access.`)) return;
    try {
      await api(`/api/client-keys/${encodeURIComponent(id)}`, { method: 'DELETE' });
      if (createdClientKeyId === id) dismissCreatedClientKey();
      toast('Client key revoked.');
      await refresh();
    } catch (error) { toast(error.message); }
  }

  async function rotateClientKey(id) {
    const key = clientKeysCache.find((item) => item.id === id);
    if (!key) return;
    if (!window.confirm(`Rotate the secret for “${key.name}”? The current secret will stop working immediately. The new secret is shown once, so update the app or tool using this key.`)) return;
    try {
      const result = await api(`/api/client-keys/${encodeURIComponent(id)}/rotate`, { method: 'POST' });
      createdClientKeyId = id;
      $('#created-client-key-value').textContent = result.key;
      $('#client-key-created').hidden = false;
      toast('Key rotated. The old secret is invalid; copy the new key now.');
      await refresh();
    } catch (error) { toast(error.message); }
  }

  async function saveClientKeyRequirement() {
    const required = $('#require-client-key').checked;
    if (required && !clientKeysCache.some((key) => key.enabled) && !window.confirm('There are no enabled managed keys. Without D_ROUTER_API_KEY, /v1 requests will receive 401 until an enabled key exists. Continue?')) {
      await loadClientKeys().catch(() => {});
      return;
    }
    if (!required && !window.confirm('If D_ROUTER_API_KEY is not configured, this makes /v1 accessible without a key. Continue?')) {
      await loadClientKeys().catch(() => {});
      return;
    }
    try {
      await api('/api/client-keys/settings', { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ require_api_key: required }) });
      toast(required ? 'API key requirement enabled.' : 'Managed API key requirement disabled.');
      await loadClientKeys();
    } catch (error) { toast(error.message); await loadClientKeys().catch(() => {}); }
  }

  function dismissCreatedClientKey() {
    createdClientKeyId = null;
    $('#created-client-key-value').textContent = '';
    $('#client-key-created').hidden = true;
  }

  async function refresh() {
    const results = await Promise.allSettled([
      loadOverview(),
      (async () => { await loadProviders(); await loadCombos(); })(),
      loadLogs(),
      loadAnalytics(),
      loadBudget(),
      loadModelPrices(),
      loadClientKeys(),
    ]);
    const failed = results.find((result) => result.status === 'rejected');
    if (failed) console.warn('D-router dashboard refresh failed:', failed.reason);
  }
  const modelCapabilityNames = new Set(['tools', 'streaming', 'structured_output', 'embeddings', 'images', 'reasoning_continuity', 'text_to_speech', 'speech_to_text']);
  function parseModelMappings(value) {
    return String(value || '').split(/\r?\n/).map((line) => line.trim()).filter(Boolean).map((line) => {
      const separator = line.indexOf('|');
      const mappingText = (separator < 0 ? line : line.slice(0, separator)).trim();
      const index = mappingText.indexOf('=');
      const alias = (index < 0 ? mappingText : mappingText.slice(0, index)).trim();
      const upstream = (index < 0 ? mappingText : mappingText.slice(index + 1)).trim();
      const mapping = { alias, upstream };
      if (separator >= 0) {
        const declaration = line.slice(separator + 1).trim();
        const declarations = declaration.split(',').map((name) => name.trim()).filter(Boolean);
        const outputLimits = declarations.filter((name) => name.startsWith('max_output_tokens='));
        if (outputLimits.length > 1) throw new Error('Declare max_output_tokens at most once per model.');
        const outputLimit = outputLimits[0]?.slice('max_output_tokens='.length);
        if (outputLimit !== undefined) {
          if (!/^\d+$/.test(outputLimit) || !Number.isSafeInteger(Number(outputLimit)) || Number(outputLimit) < 1) {
            throw new Error('max_output_tokens must be a positive safe integer.');
          }
          mapping.max_output_tokens = Number(outputLimit);
        }
        const capabilityNames = declarations.filter((name) => !name.startsWith('max_output_tokens='));
        const capabilities = capabilityNames.length === 1 && capabilityNames[0] === '-'
          ? []
          : capabilityNames;
        if (capabilities.includes('-') && !(capabilities.length === 1 && outputLimit !== undefined)) {
          throw new Error('Use "-" alone for no declared capabilities, or combine it only with max_output_tokens.');
        }
        if (capabilities.some((name) => !modelCapabilityNames.has(name)) || new Set(capabilities).size !== capabilities.length) {
          throw new Error('Use unique capabilities from: tools, streaming, structured_output, embeddings, images, reasoning_continuity, text_to_speech, speech_to_text.');
        }
        if (capabilityNames.length) mapping.capabilities = capabilities;
      }
      return mapping;
    });
  }
  function formatModelMapping(model) {
    const declarations = [];
    if (Array.isArray(model.capabilities)) declarations.push(model.capabilities.length ? model.capabilities.join(', ') : '-');
    if (Number.isSafeInteger(model.max_output_tokens) && model.max_output_tokens > 0) {
      declarations.push(`max_output_tokens=${model.max_output_tokens}`);
    }
    const declaration = declarations.length ? ` | ${declarations.join(', ')}` : '';
    return `${model.alias}=${model.upstream}${declaration}`;
  }

  const modelCapabilityOptions = [
    { value: 'tools', label: 'Tools', hint: 'Function / tool calling' },
    { value: 'streaming', label: 'Streaming', hint: 'Server-sent event streaming' },
    { value: 'structured_output', label: 'Structured', hint: 'JSON object or JSON schema output' },
    { value: 'embeddings', label: 'Embeddings', hint: 'Embedding endpoint support' },
    { value: 'images', label: 'Vision', hint: 'Image input support' },
    { value: 'reasoning_continuity', label: 'Reasoning', hint: 'Reasoning metadata continuity' },
    { value: 'text_to_speech', label: 'TTS', hint: 'POST /v1/audio/speech' },
    { value: 'speech_to_text', label: 'STT', hint: 'POST /v1/audio/transcriptions' },
  ];

  function modelCapabilityMarkup(model = {}) {
    const declared = Array.isArray(model.capabilities);
    const selected = new Set(declared ? model.capabilities : []);
    const unknown = !declared;
    const pills = modelCapabilityOptions.map((capability) => `
      <label class="capability-pill" title="${escapeHtml(capability.hint)}">
        <input type="checkbox" value="${capability.value}"${selected.has(capability.value) ? ' checked' : ''}>
        <span>${capability.label}</span>
      </label>`).join('');
    return `
      <div class="capability-pills" role="group" aria-label="Declared model capabilities">
        <label class="capability-pill capability-unknown" title="No capability declaration. D-router uses this mapping as a fallback.">
          <input class="model-unknown" type="checkbox" value="__unknown"${unknown ? ' checked' : ''}>
          <span>Unknown</span>
        </label>
        ${pills}
      </div>`;
  }

  function addModelMappingRow(model = { capabilities: [] }, focus = false) {
    const rows = $('#model-mapping-rows');
    if (!rows) return null;
    const row = document.createElement('div');
    row.className = 'model-mapping-row';
    row.innerHTML = `
      <div class="model-row-top">
        <span class="model-row-number">01</span>
        <span class="model-row-title">Model route</span>
        <button class="icon-button remove-model-row" type="button" aria-label="Remove this model">×</button>
      </div>
      <div class="model-mapping-grid">
        <label>Public alias<input class="model-alias-input" maxlength="80" autocomplete="off" placeholder="e.g. my-model" value="${escapeHtml(model.alias || '')}"></label>
        <label>Upstream model ID<input class="model-upstream-input" maxlength="200" autocomplete="off" placeholder="e.g. gemini-2.5-flash" value="${escapeHtml(model.upstream || '')}"></label>
        <label>Max output tokens <span class="optional">OPTIONAL</span><input class="model-max-output" type="number" min="1" step="1" inputmode="numeric" placeholder="e.g. 8192" value="${Number.isSafeInteger(model.max_output_tokens) && model.max_output_tokens > 0 ? model.max_output_tokens : ''}"></label>
      </div>
      ${modelCapabilityMarkup(model)}`;
    rows.append(row);
    syncModelMappings();
    if (focus) row.querySelector('.model-alias-input')?.focus();
    return row;
  }

  function renderModelMappingRows(models = []) {
    const rows = $('#model-mapping-rows');
    if (!rows) return;
    rows.innerHTML = '';
    (Array.isArray(models) ? models : []).forEach((model) => addModelMappingRow(model));
    syncModelMappings();
  }

  function syncModelMappings() {
    const rows = $('#model-mapping-rows');
    const hidden = $('#model-mappings-value');
    if (!rows || !hidden) return;
    const models = [...rows.querySelectorAll('.model-mapping-row')].map((row) => {
      const alias = row.querySelector('.model-alias-input').value.trim();
      const upstream = row.querySelector('.model-upstream-input').value.trim();
      if (!alias && !upstream) return null;
      const model = { alias, upstream };
      if (!row.querySelector('.model-unknown')?.checked) {
        model.capabilities = [...row.querySelectorAll('.capability-pills input:not(.model-unknown)')]
          .filter((input) => input.checked)
          .map((input) => input.value);
      }
      const maxOutput = Number(row.querySelector('.model-max-output').value);
      if (Number.isSafeInteger(maxOutput) && maxOutput > 0) model.max_output_tokens = maxOutput;
      return model;
    }).filter(Boolean);
    hidden.value = models.map(formatModelMapping).join('\n');
    const empty = $('#model-mapping-empty');
    if (empty) empty.hidden = rows.querySelectorAll('.model-mapping-row').length > 0;
    [...rows.querySelectorAll('.model-mapping-row')].forEach((row, index) => {
      const number = row.querySelector('.model-row-number');
      if (number) number.textContent = String(index + 1).padStart(2, '0');
      const alias = row.querySelector('.model-alias-input').value.trim();
      const title = row.querySelector('.model-row-title');
      if (title) title.textContent = alias || 'Model route';
    });
  }

  function collectCustomModel() {
    const alias = customModelForm.elements.alias.value.trim();
    const upstream = customModelForm.elements.upstream.value.trim();
    const model = { alias, upstream };
    if (!customModelForm.querySelector('.model-unknown')?.checked) {
      model.capabilities = [...customModelForm.querySelectorAll('#custom-model-caps .capability-pills input:not(.model-unknown)')]
        .filter((input) => input.checked)
        .map((input) => input.value);
    }
    const maxOutput = Number(customModelForm.elements.max_output_tokens.value);
    if (Number.isSafeInteger(maxOutput) && maxOutput > 0) model.max_output_tokens = maxOutput;
    if (customModelOriginalAlias) model.original_alias = customModelOriginalAlias;
    return model;
  }

  function openCustomModelDialog(providerId, model = null) {
    const provider = providersCache.find((item) => item.id === providerId);
    if (!provider || !customModelDialog || !customModelForm) return;
    customModelProviderId = providerId;
    customModelOriginalAlias = model?.alias || null;
    customModelForm.reset();
    customModelForm.elements.alias.value = model?.alias || '';
    customModelForm.elements.upstream.value = model?.upstream || '';
    customModelForm.elements.max_output_tokens.value = Number.isSafeInteger(model?.max_output_tokens) && model.max_output_tokens > 0 ? String(model.max_output_tokens) : '';
    $('#custom-model-caps').innerHTML = modelCapabilityMarkup(model || { capabilities: [] });
    $('#custom-model-title').textContent = model ? `Edit model · ${provider.name}` : `Add custom model · ${provider.name}`;
    $('#custom-model-submit').textContent = model ? 'Save changes' : 'Save model';
    $('#custom-model-delete').hidden = !model;
    const status = $('#custom-model-test-status');
    status.textContent = '';
    status.className = 'model-test-status';
    $('#custom-model-error').textContent = '';
    customModelDialog.showModal();
    customModelForm.elements.alias.focus();
  }

  async function testCustomModelConnection() {
    if (!customModelProviderId) return;
    const body = collectCustomModel();
    const status = $('#custom-model-test-status');
    const button = $('#custom-model-test');
    if (!body.alias || !body.upstream) {
      status.textContent = 'Public alias and upstream model ID are required.';
      status.className = 'model-test-status error';
      return;
    }
    if (Array.isArray(body.capabilities) && body.capabilities.some((capability) => ['text_to_speech', 'speech_to_text'].includes(capability))) {
      status.textContent = 'Live test is available for chat models only; TTS/STT mappings are validated when saved.';
      status.className = 'model-test-status error';
      return;
    }
    button.disabled = true;
    status.textContent = 'Sending one minimal test request…';
    status.className = 'model-test-status pending';
    try {
      const result = await api(`/api/providers/${encodeURIComponent(customModelProviderId)}/models/test`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
      });
      status.textContent = `${result.message} · HTTP ${result.status} · ${result.latency_ms} ms`;
      status.className = `model-test-status ${result.ok ? 'success' : 'error'}`;
    } catch (error) {
      status.textContent = error.message;
      status.className = 'model-test-status error';
    } finally {
      button.disabled = false;
    }
  }

  $('#custom-model-test')?.addEventListener('click', testCustomModelConnection);
  document.querySelectorAll('.close-custom-model-dialog').forEach((button) => button.addEventListener('click', () => customModelDialog?.close()));
  $('#custom-model-caps')?.addEventListener('change', (event) => {
    const target = event.target;
    if (target.matches('.model-unknown')) {
      if (target.checked) {
        target.closest('#custom-model-caps')?.querySelectorAll('.capability-pills input:not(.model-unknown)').forEach((input) => { input.checked = false; });
      }
    } else if (target.matches('.capability-pills input')) {
      if (target.checked) {
        const unknown = target.closest('#custom-model-caps')?.querySelector('.model-unknown');
        if (unknown) unknown.checked = false;
      }
    }
  });
  customModelForm?.addEventListener('submit', async (event) => {
    event.preventDefault();
    const body = collectCustomModel();
    const error = $('#custom-model-error');
    error.textContent = '';
    if (!body.alias || !body.upstream) {
      error.textContent = 'Public alias and upstream model ID are required.';
      return;
    }
    const submit = $('#custom-model-submit');
    submit.disabled = true;
    try {
      await api(`/api/providers/${encodeURIComponent(customModelProviderId)}/models`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
      });
      customModelDialog.close();
      toast(customModelOriginalAlias ? 'Model updated.' : 'Custom model added.');
      await refresh();
    } catch (failure) {
      error.textContent = failure.message;
    } finally {
      submit.disabled = false;
    }
  });
  $('#custom-model-delete')?.addEventListener('click', async () => {
    if (!customModelOriginalAlias || !customModelProviderId) return;
    if (!window.confirm(`Remove model “${customModelOriginalAlias}” from this provider?`)) return;
    try {
      await api(`/api/providers/${encodeURIComponent(customModelProviderId)}/models?alias=${encodeURIComponent(customModelOriginalAlias)}`, { method: 'DELETE' });
      customModelDialog.close();
      toast('Model removed.');
      await refresh();
    } catch (error) {
      $('#custom-model-error').textContent = error.message;
    }
  });

  const PROVIDER_PRESET_NOTE = 'Choose a known gateway to fill its base URL and wire format. You can edit the values after.';
  function initProviderPresets() {
    const select = $('#provider-preset');
    const presets = window.DRouterProviderPresets;
    if (!select || !presets) return;
    presets.PROVIDER_PRESETS.forEach((preset) => {
      const option = document.createElement('option');
      option.value = preset.id;
      option.textContent = preset.label;
      select.append(option);
    });
  }
  function applyProviderPreset() {
    const presets = window.DRouterProviderPresets;
    const selected = $('#provider-preset').value;
    const preset = presets?.PROVIDER_PRESETS.find((item) => item.id === selected);
    const fields = presets?.applyPreset(preset);
    const icon = $('#provider-preset-icon');
    if (!fields) {
      $('#provider-preset-note').textContent = PROVIDER_PRESET_NOTE;
      icon.hidden = true;
      icon.removeAttribute('src');
      return;
    }
    form.elements.name.value = fields.name;
    form.elements.base_url.value = fields.base_url;
    form.elements.format.value = fields.format;
    $('#provider-preset-note').textContent = fields.note;
    if (fields.icon) { icon.src = fields.icon; icon.hidden = false; } else { icon.hidden = true; icon.removeAttribute('src'); }
  }
  function openDialog(provider = null) {
    editingProviderId = provider?.id || null;
    $('#form-error').textContent = '';
    form.reset();
    $('#provider-preset-row').hidden = Boolean(provider);
    $('#provider-preset-note').textContent = PROVIDER_PRESET_NOTE;
    const presetIcon = $('#provider-preset-icon');
    presetIcon.hidden = true;
    presetIcon.removeAttribute('src');
    form.elements.priority.value = String(provider?.priority ?? 0);
    form.elements.enabled.checked = provider ? Boolean(provider.enabled) : true;
    form.elements.name.value = provider?.name || '';
    form.elements.base_url.value = provider?.base_url || '';
    form.elements.format.value = provider?.format || 'open_ai';
    form.elements.tier.value = provider?.tier || 'subscription';
    renderModelMappingRows(provider?.models || []);
    const authModes = provider?.auth?.modes;
    form.elements.auth_modes.value = !provider?.auth ? 'legacy' : (authModes.length === 0 ? 'none' : authModes.join(','));
    form.elements.auth_placement.value = provider?.auth?.placement || 'default';
    $('#provider-dialog-title').textContent = provider ? `Edit · ${provider.name}` : 'Add a provider lane';
    $('#provider-form-submit').textContent = provider ? 'Save changes' : 'Save provider';
    $('#provider-edit-note').hidden = !provider;
    $('#provider-credential-fields').hidden = Boolean(provider);
    dialog.showModal();
    form.elements.name.focus();
  }
  function optional(value) { const trimmed = String(value || '').trim(); return trimmed ? trimmed : null; }

  $('#add-model-row')?.addEventListener('click', () => addModelMappingRow({ capabilities: [] }, true));
  $('#model-mapping-rows')?.addEventListener('click', (event) => {
    const remove = event.target.closest('.remove-model-row');
    if (!remove) return;
    remove.closest('.model-mapping-row')?.remove();
    syncModelMappings();
  });
  $('#model-mapping-rows')?.addEventListener('input', syncModelMappings);
  $('#model-mapping-rows')?.addEventListener('change', (event) => {
    const target = event.target;
    if (target.matches('.model-unknown')) {
      if (target.checked) {
        target.closest('.model-mapping-row')?.querySelectorAll('.capability-pills input:not(.model-unknown)').forEach((input) => { input.checked = false; });
      }
    } else if (target.matches('.capability-pills input')) {
      if (target.checked) {
        const unknown = target.closest('.model-mapping-row')?.querySelector('.model-unknown');
        if (unknown) unknown.checked = false;
      }
    }
    syncModelMappings();
  });

  async function saveProvider(event) {
    event.preventDefault();
    $('#form-error').textContent = '';
    const isEditing = Boolean(editingProviderId);
    const data = new FormData(form);
    let models;
    try { models = parseModelMappings(data.get('models')); }
    catch (error) { $('#form-error').textContent = error.message; return; }
    const payload = {
      name: data.get('name'), base_url: data.get('base_url'), format: data.get('format'),
      tier: data.get('tier'), priority: Number(data.get('priority') || 0),
      enabled: form.elements.enabled.checked, models,
    };
    const authModeValue = String(data.get('auth_modes') || 'legacy');
    if (authModeValue !== 'legacy') {
      payload.auth = { modes: authModeValue === 'none' ? [] : authModeValue.split(','), placement: String(data.get('auth_placement') || 'default') };
    } else if (isEditing) {
      payload.auth = null;
    }
    if (!isEditing) {
      const expiresValue = String(data.get('expires_at') || '').trim();
      const oauthValues = ['authorization_url','device_authorization_url','access_token','refresh_token','token_url','client_id','client_secret','redirect_uri','scope'].map((key) => optional(data.get(key)));
      const scopePolicyEnabled = form.elements.policy_scopes_enabled.checked;
      const grantPolicyEnabled = form.elements.policy_grants_enabled.checked;
      const oauthUsed = oauthValues.some(Boolean) || expiresValue || scopePolicyEnabled || grantPolicyEnabled;
      const oauthPolicy = {};
      if (scopePolicyEnabled) {
        oauthPolicy.allowed_scopes = String(data.get('allowed_scopes') || '')
          .split(/\r?\n/).map((scope) => scope.trim()).filter(Boolean);
      }
      if (grantPolicyEnabled) {
        oauthPolicy.allowed_grants = [
          ...(form.elements.policy_authorization_code.checked ? ['authorization_code'] : []),
          ...(form.elements.policy_device_code.checked ? ['device_code'] : []),
          ...(form.elements.policy_refresh_token.checked ? ['refresh_token'] : []),
        ];
      }
      payload.api_key = optional(data.get('api_key'));
      payload.oauth = oauthUsed ? {
        authorization_url: optional(data.get('authorization_url')),
        device_authorization_url: optional(data.get('device_authorization_url')),
        access_token: optional(data.get('access_token')),
        refresh_token: optional(data.get('refresh_token')),
        token_url: optional(data.get('token_url')),
        client_id: optional(data.get('client_id')),
        client_secret: optional(data.get('client_secret')),
        redirect_uri: optional(data.get('redirect_uri')),
        scope: optional(data.get('scope')),
        policy: Object.keys(oauthPolicy).length ? oauthPolicy : null,
        expires_at: expiresValue ? new Date(expiresValue).toISOString() : null,
      } : null;
    }
    try {
      const path = isEditing ? `/api/providers/${encodeURIComponent(editingProviderId)}` : '/api/providers';
      await api(path, { method: isEditing ? 'PUT' : 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(payload) });
      dialog.close();
      editingProviderId = null;
      toast(isEditing ? 'Provider updated.' : 'Provider lane saved locally.');
      await refresh();
    } catch (error) { $('#form-error').textContent = error.message; }
  }

  function showDiscoveredModels(providerId, models) {
    importingProviderId = providerId;
    $('#model-form-error').textContent = '';
    const list = $('#discovered-model-list');
    list.innerHTML = models.length ? models.map((model) => `<div class="discovered-model-row" data-model="${escapeHtml(model)}"><label class="discovered-model-id"><input class="model-select" type="checkbox" checked aria-label="Import ${escapeHtml(model)}"><code>${escapeHtml(model)}</code></label><label class="model-alias-field">Public alias<input class="model-alias" type="text" maxlength="80" value="${escapeHtml(model)}" aria-label="Public alias for ${escapeHtml(model)}"></label></div>`).join('') : '<div class="discovered-model-empty">The provider returned no usable model IDs.</div>';
    modelDialog.showModal();
  }

  async function discoverProviderModels(id, button) {
    const old = button.textContent;
    button.textContent = 'Loading…'; button.disabled = true;
    try {
      const result = await api(`/api/providers/${encodeURIComponent(id)}/models/discover?refresh=true`, { method: 'POST' });
      showDiscoveredModels(id, Array.isArray(result.models) ? result.models : []);
    } catch (error) { toast(error.message); }
    finally { button.textContent = old; button.disabled = false; }
  }

  async function importDiscoveredModels(event) {
    event.preventDefault();
    $('#model-form-error').textContent = '';
    const models = [...$('#discovered-model-list').querySelectorAll('.discovered-model-row')]
      .filter((row) => row.querySelector('.model-select').checked)
      .map((row) => ({ alias: row.querySelector('.model-alias').value.trim(), upstream: row.dataset.model }));
    if (!models.length) { $('#model-form-error').textContent = 'Select at least one model to import.'; return; }
    if (models.some((model) => !model.alias) || new Set(models.map((model) => model.alias)).size !== models.length) {
      $('#model-form-error').textContent = 'Each selected model needs a unique, non-empty public alias.';
      return;
    }
    try {
      const result = await api(`/api/providers/${encodeURIComponent(importingProviderId)}/models/import`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ models }),
      });
      modelDialog.close();
      toast(`${Number(result.imported || 0)} model mapping${Number(result.imported || 0) === 1 ? '' : 's'} imported.`);
      await refresh();
    } catch (error) { $('#model-form-error').textContent = error.message; }
  }

  async function testProvider(id, button) {
    const old = button.textContent; button.textContent = 'Testing…'; button.disabled = true;
    try {
      const result = await api(`/api/providers/${encodeURIComponent(id)}/test`, { method: 'POST' });
      const timing = Number.isSafeInteger(result.receipt?.latency_ms) && result.receipt.latency_ms >= 0 ? ` · ${result.receipt.latency_ms} ms` : '';
      toast(`${result.ok ? `Provider check passed · HTTP ${result.status}` : `Provider returned HTTP ${result.status || 'error'}`}${timing}`);
    } catch (error) { toast(error.message); }
    finally { button.textContent = old; button.disabled = false; }
  }
  function updateDeviceOAuthStatus(message, state = 'pending') {
    const status = $('#oauth-device-status');
    status.textContent = message;
    status.dataset.state = state;
  }

  function scheduleDeviceOAuthPoll(flow, seconds) {
    if (activeDeviceOAuthFlow !== flow) return;
    clearTimeout(flow.timer);
    flow.timer = window.setTimeout(() => pollDeviceOAuth(flow), Math.max(1, seconds) * 1000);
  }

  function finishDeviceOAuth(status, state) {
    activeDeviceOAuthFlow = null;
    $('#oauth-device-cancel').textContent = 'Done';
    updateDeviceOAuthStatus(status, state);
  }

  function openDeviceOAuth(result, providerId) {
    const flow = {
      providerId,
      flowId: result.flow_id,
      timer: null,
      failures: 0,
    };
    activeDeviceOAuthFlow = flow;
    const verificationUrl = result.verification_uri_complete || result.verification_uri;
    const openLink = $('#oauth-device-open');
    openLink.href = verificationUrl;
    $('#oauth-device-user-code').textContent = result.user_code;
    const expiresAt = new Date(Date.now() + Number(result.expires_in_seconds || 0) * 1000);
    $('#oauth-device-expiry').textContent = `This code expires ${expiresAt.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}. Keep D-router running until authorization finishes.`;
    $('#oauth-device-cancel').textContent = 'Cancel';
    updateDeviceOAuthStatus('Waiting for authorization…');
    deviceOAuthDialog.showModal();
    scheduleDeviceOAuthPoll(flow, Number(result.interval_seconds || 5));
  }

  async function pollDeviceOAuth(flow) {
    if (activeDeviceOAuthFlow !== flow) return;
    try {
      const result = await api(`/api/providers/${encodeURIComponent(flow.providerId)}/oauth/device/${encodeURIComponent(flow.flowId)}/poll`, { method: 'POST' });
      if (activeDeviceOAuthFlow !== flow) return;
      flow.failures = 0;
      if (result.status === 'authorized') {
        finishDeviceOAuth('Authorization complete. The provider credentials were saved locally.', 'success');
        await refresh();
      } else if (result.status === 'denied') {
        finishDeviceOAuth('Authorization was declined at the provider.', 'error');
      } else if (result.status === 'expired') {
        finishDeviceOAuth('This device code expired. Start authorization again to get a new code.', 'error');
      } else if (result.status === 'failed') {
        finishDeviceOAuth('The provider could not complete authorization. Check the OAuth settings and try again.', 'error');
      } else {
        const message = result.status === 'slow_down'
          ? 'The provider asked D-router to slow down. Polling will continue at the longer interval.'
          : result.status === 'temporarily_unavailable'
            ? 'The provider is temporarily unavailable. D-router will retry.'
            : 'Waiting for authorization…';
        updateDeviceOAuthStatus(message);
        scheduleDeviceOAuthPoll(flow, Number(result.poll_after_seconds || 5));
      }
    } catch {
      if (activeDeviceOAuthFlow !== flow) return;
      flow.failures += 1;
      if (flow.failures >= 3) {
        finishDeviceOAuth('Could not reach the local D-router endpoint. Close this dialog and start again.', 'error');
        return;
      }
      updateDeviceOAuthStatus('Connection interrupted. Retrying the authorization check…');
      scheduleDeviceOAuthPoll(flow, Math.min(15, 2 ** flow.failures));
    }
  }

  async function authorizeProvider(id, button) {
    const old = button.textContent; button.textContent = 'Starting…'; button.disabled = true;
    try {
      const result = await api(`/api/providers/${encodeURIComponent(id)}/oauth/start`, { method: 'POST' });
      if (result.flow_id) {
        openDeviceOAuth(result, id);
        button.textContent = old; button.disabled = false;
      } else {
        window.location.assign(result.authorization_url);
      }
    } catch (error) { toast(error.message); button.textContent = old; button.disabled = false; }
  }
  async function removeProvider(id) {
    if (!window.confirm('Remove this provider lane from the local configuration?')) return;
    try { await api(`/api/providers/${encodeURIComponent(id)}`, { method: 'DELETE' }); toast('Provider lane removed.'); await refresh(); }
    catch (error) { toast(error.message); }
  }

  function accountMarkup(account) {
    const cooldown = Number(account.cooldown_remaining_seconds || 0);
    const auth = account.oauth_enabled ? 'OAuth credentials' : (account.oauth_configured ? 'OAuth setup' : (account.has_api_key ? 'API key saved' : 'No API key'));
    const state = cooldown > 0 ? `cooldown · ${cooldown}s` : (account.enabled ? 'enabled' : 'disabled');
    const admission = account.admission_requests_per_minute == null
      ? 'no local limit'
      : `local ${Number(account.admission_requests_per_minute)} rpm · burst ${Number(account.admission_burst || 1)}`;
    return `<article class="account-row"><div class="account-row-copy"><strong>${escapeHtml(account.name)}</strong><small>${escapeHtml(auth)} · ${escapeHtml(state)} · priority ${Number(account.priority || 0)} · ${escapeHtml(admission)}</small>${quotaMarkup(account.quota_status)}</div><div class="account-row-actions"><button class="mini-button edit-account" type="button" data-id="${escapeHtml(account.id)}">Edit</button><button class="mini-button danger delete-account" type="button" data-id="${escapeHtml(account.id)}" aria-label="Delete account ${escapeHtml(account.name)}">Delete</button></div></article>`;
  }

  function resetAccountForm() {
    editingAccountId = null;
    accountForm.reset();
    accountForm.elements.priority.value = '0';
    accountForm.elements.enabled.checked = true;
    $('#account-form-title').textContent = 'Add an account';
    $('#account-form-error').textContent = '';
    $('#account-secret-note').textContent = 'Required when creating an API-key account. Never shown after saving.';
    $('#cancel-account-edit').hidden = true;
  }

  async function loadManagedAccounts() {
    const result = await api(`/api/providers/${encodeURIComponent(managingProviderId)}/accounts`);
    managedAccounts = result.accounts || [];
    $('#account-selection').value = result.selection || 'round_robin';
    const list = $('#account-list');
    list.innerHTML = managedAccounts.length ? managedAccounts.map(accountMarkup).join('') : '<p class="account-empty">No credential accounts yet. Add one below to enable authenticated routing.</p>';
    list.querySelectorAll('.edit-account').forEach((button) => button.addEventListener('click', () => editAccount(button.dataset.id)));
    list.querySelectorAll('.delete-account').forEach((button) => button.addEventListener('click', () => deleteAccount(button.dataset.id)));
  }

  async function openAccountDialog(providerId) {
    managingProviderId = providerId;
    const provider = providersCache.find((item) => item.id === providerId);
    $('#account-dialog-title').textContent = `Accounts · ${provider?.name || 'Provider'}`;
    $('#account-list').textContent = 'Loading accounts…';
    resetAccountForm();
    accountDialog.showModal();
    try { await loadManagedAccounts(); }
    catch (error) { $('#account-list').textContent = error.message; }
  }

  function editAccount(id) {
    const account = managedAccounts.find((item) => item.id === id);
    if (!account) return;
    editingAccountId = id;
    accountForm.elements.name.value = account.name;
    accountForm.elements.priority.value = String(account.priority || 0);
    accountForm.elements.admission_requests_per_minute.value = account.admission_requests_per_minute ?? '';
    accountForm.elements.admission_burst.value = account.admission_burst ?? '';
    accountForm.elements.enabled.checked = Boolean(account.enabled);
    accountForm.elements.api_key.value = '';
    $('#account-form-title').textContent = `Edit · ${account.name}`;
    $('#account-form-error').textContent = '';
    $('#account-secret-note').textContent = account.has_api_key ? 'A saved key is on file. Leave blank to keep it, or enter a replacement.' : 'No API key is on file. Enter one to add or replace it.';
    $('#cancel-account-edit').hidden = false;
    accountForm.elements.name.focus();
  }

  async function saveAccount(event) {
    event.preventDefault();
    $('#account-form-error').textContent = '';
    const data = new FormData(accountForm);
    const payload = {
      name: String(data.get('name') || '').trim(),
      enabled: accountForm.elements.enabled.checked,
      priority: Number(data.get('priority') || 0),
      admission_requests_per_minute: String(data.get('admission_requests_per_minute') || '').trim() ? Number(data.get('admission_requests_per_minute')) : null,
      admission_burst: String(data.get('admission_burst') || '').trim() ? Number(data.get('admission_burst')) : null,
    };
    const key = String(data.get('api_key') || '').trim();
    if (key) payload.api_key = key;
    const path = `/api/providers/${encodeURIComponent(managingProviderId)}/accounts${editingAccountId ? `/${encodeURIComponent(editingAccountId)}` : ''}`;
    try {
      await api(path, { method: editingAccountId ? 'PUT' : 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(payload) });
      toast(editingAccountId ? 'Account updated.' : 'Account added.');
      resetAccountForm();
      await loadManagedAccounts();
      await refresh();
    } catch (error) { $('#account-form-error').textContent = error.message; }
  }

  async function deleteAccount(id) {
    const account = managedAccounts.find((item) => item.id === id);
    if (!window.confirm(`Delete credential account “${account?.name || id}”?`)) return;
    try {
      await api(`/api/providers/${encodeURIComponent(managingProviderId)}/accounts/${encodeURIComponent(id)}`, { method: 'DELETE' });
      toast('Account deleted.');
      if (editingAccountId === id) resetAccountForm();
      await loadManagedAccounts();
      await refresh();
    } catch (error) { toast(error.message); }
  }

  async function saveAccountSelection() {
    try {
      await api(`/api/providers/${encodeURIComponent(managingProviderId)}/accounts/selection`, {
        method: 'PUT', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ selection: $('#account-selection').value }),
      });
      toast('Account selection saved.');
      await refresh();
    } catch (error) { toast(error.message); }
  }

  async function saveSettings() {
    renderCleanupDependency();
    try {
      await api('/api/settings', { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ compact_tool_output: $('#compact-setting').checked, command_aware_tool_output: $('#command-aware-setting').checked, max_attempts: Number($('#attempts-setting').value), request_timeout_seconds: Number($('#request-timeout-setting').value) }) });
      toast('Routing settings saved.');
    } catch (error) { toast(error.message); await loadOverview().catch(() => {}); }
  }

  $('#api-base').textContent = `${location.origin}/v1`;
  $('#copy-endpoint').addEventListener('click', async () => {
    try { await navigator.clipboard.writeText(`${location.origin}/v1`); toast('Endpoint copied.'); }
    catch { toast(`${location.origin}/v1`); }
  });
  ['#add-provider-top','#add-provider-inline','#add-provider-empty'].forEach((selector) => $(selector).addEventListener('click', () => openDialog()));
  initProviderPresets();
  $('#provider-preset').addEventListener('change', applyProviderPreset);
  ['#add-combo','#add-combo-empty'].forEach((selector) => $(selector).addEventListener('click', () => openComboDialog()));
  document.querySelectorAll('.close-combo-dialog').forEach((button) => button.addEventListener('click', () => comboDialog.close()));
  comboForm.addEventListener('submit', saveCombo);
  $('#add-combo-target').addEventListener('click', () => {
    const rows = comboTargetEditor.querySelectorAll('.combo-target-row');
    if (rows.length >= 12) return;
    addComboTargetRow();
  });
  comboTargetEditor.addEventListener('click', (event) => {
    const button = event.target.closest('button');
    if (!button) return;
    const row = button.closest('.combo-target-row');
    if (button.classList.contains('remove-target')) row.remove();
    if (button.classList.contains('move-target-up') && row.previousElementSibling) comboTargetEditor.insertBefore(row, row.previousElementSibling);
    if (button.classList.contains('move-target-down') && row.nextElementSibling) comboTargetEditor.insertBefore(row.nextElementSibling, row);
    updateComboTargetControls();
  });
  comboTargetEditor.addEventListener('change', (event) => {
    if (event.target.matches('.combo-target-select')) renderComboPreview();
  });
  $('#combo-strategy').addEventListener('change', () => {
    syncComboStickyLimitVisibility();
    renderComboPreview();
  });
  $('#combo-sticky-limit').addEventListener('input', renderComboPreview);
  document.querySelectorAll('.close-dialog').forEach((button) => button.addEventListener('click', () => dialog.close()));
  document.querySelectorAll('.close-account-dialog').forEach((button) => button.addEventListener('click', () => accountDialog.close()));
  $('#oauth-device-close').addEventListener('click', () => deviceOAuthDialog.close());
  $('#oauth-device-cancel').addEventListener('click', () => deviceOAuthDialog.close());
  $('#oauth-device-copy').addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText($('#oauth-device-user-code').textContent);
      toast('Device user code copied.');
    } catch {
      toast('Clipboard unavailable. Select the code in the dialog to copy it.');
    }
  });
  deviceOAuthDialog.addEventListener('close', () => {
    const flow = activeDeviceOAuthFlow;
    if (!flow) return;
    activeDeviceOAuthFlow = null;
    clearTimeout(flow.timer);
    void api(`/api/providers/${encodeURIComponent(flow.providerId)}/oauth/device/${encodeURIComponent(flow.flowId)}`, { method: 'DELETE' }).catch(() => {});
  });
  $('#cancel-account-edit').addEventListener('click', resetAccountForm);
  $('#account-selection').addEventListener('change', saveAccountSelection);
  accountForm.addEventListener('submit', saveAccount);
  document.querySelectorAll('.close-model-dialog').forEach((button) => button.addEventListener('click', () => modelDialog.close()));
  form.addEventListener('submit', saveProvider);
  modelForm.addEventListener('submit', importDiscoveredModels);
  $('#refresh-btn').addEventListener('click', () => {
    refresh();
    if (currentPage === 'latency') loadLatency();
  });
  $('#analytics-period').addEventListener('change', () => loadAnalytics().catch((error) => toast(error.message)));
  $('#latency-period').addEventListener('change', loadLatency);
  $('#refresh-latency').addEventListener('click', loadLatency);
  $('#analytics-filter').addEventListener('input', renderAnalytics);
  $('#export-analytics').addEventListener('click', exportAnalytics);
  $('#monthly-budget-input').addEventListener('input', () => {
    budgetDraftDirty = true;
    budgetDraftVersion += 1;
  });
  $('#monthly-budget-form').addEventListener('submit', saveBudget);
  $('#clear-monthly-budget').addEventListener('click', clearBudget);
  $('#alert-quota-threshold').addEventListener('change', (event) => {
    alertPreferences = { ...alertPreferences, quotaRemainingPercent: Number(event.target.value) };
    persistAlertState();
    renderAlerts();
    toast('Quota alert threshold saved in this browser.');
  });
  $('#alert-budget-threshold').addEventListener('change', (event) => {
    alertPreferences = { ...alertPreferences, budgetWarningPercent: Number(event.target.value) };
    persistAlertState();
    renderAlerts();
    toast('Budget alert threshold saved in this browser.');
  });
  $('#alert-cost-spike').addEventListener('change', (event) => {
    alertPreferences = { ...alertPreferences, costSpikeMultiplier: Number(event.target.value) };
    persistAlertState();
    renderAlerts();
    toast(event.target.value === '0' ? 'Cost spike alerts disabled in this browser.' : 'Cost spike threshold saved in this browser.');
  });
  $('#save-alert-webhook').addEventListener('click', saveAlertWebhook);
  $('#remove-alert-webhook').addEventListener('click', removeAlertWebhook);
  $('#test-alert-webhook').addEventListener('click', () => deliverAlertWebhook(true));
  $('#send-alert-webhook').addEventListener('click', () => deliverAlertWebhook(false));
  $('#alerts-list').addEventListener('click', (event) => {
    const button = event.target.closest('[data-alert-id]');
    if (button) toggleAlertAcknowledgement(button.dataset.alertId);
  });
  $('#log-search').addEventListener('input', renderLogs);
  $('#log-outcome').addEventListener('change', renderLogs);
  $('#log-period').addEventListener('change', renderLogs);
  $('#export-logs').addEventListener('click', exportLogs);
  $('#model-catalog-search').addEventListener('input', renderModelCatalog);
  $('#model-catalog-kind').addEventListener('change', renderModelCatalog);
  $('#client-setup-model').addEventListener('change', renderClientSetup);
  $('#client-setup-format').addEventListener('change', renderClientSetup);
  $('#playground-form').addEventListener('submit', sendPlaygroundRequest);
  $('#playground-form').addEventListener('reset', clearPlaygroundResponse);
  $('#playground-copy').addEventListener('click', async () => {
    const responseText = $('#playground-output').textContent;
    try { await navigator.clipboard.writeText(responseText); toast('Playground response copied.'); }
    catch { toast('Clipboard unavailable. Select and copy the response.'); }
  });
  $('#copy-client-setup-url').addEventListener('click', async () => {
    const endpoint = window.DRouterClientSetup.apiBaseUrl(location.origin);
    try { await navigator.clipboard.writeText(endpoint); toast('Client API endpoint copied.'); }
    catch { toast(`Endpoint: ${endpoint}`); }
  });
  $('#copy-client-setup-snippet').addEventListener('click', async () => {
    const snippet = $('#client-setup-snippet').textContent;
    try { await navigator.clipboard.writeText(snippet); toast('Client setup snippet copied.'); }
    catch { toast('Clipboard unavailable. Select and copy the snippet.'); }
  });
  $('#model-catalog-rows').addEventListener('click', async (event) => {
    const button = event.target.closest('.copy-catalog-model');
    if (!button) return;
    try {
      await navigator.clipboard.writeText(button.dataset.model);
      toast(`${button.dataset.model} copied.`);
    } catch {
      toast('Clipboard unavailable. Copy the model name from the first column.');
    }
  });
  $('#log-rows').addEventListener('click', (event) => {
    const button = event.target.closest('.trace-toggle');
    if (!button) return;
    const requestId = button.dataset.traceId;
    const expanded = button.getAttribute('aria-expanded') === 'true';
    if (expanded) expandedTraceIds.delete(requestId);
    else expandedTraceIds.add(requestId);
    button.setAttribute('aria-expanded', String(!expanded));
    const detail = document.getElementById(button.getAttribute('aria-controls'));
    if (detail) detail.closest('tr').hidden = expanded;
    const count = button.querySelector('.trace-attempt-count');
    if (count) count.textContent = `${filteredLogsCache.find((group) => group.request_id === requestId)?.attempts.length || 0} ${filteredLogsCache.find((group) => group.request_id === requestId)?.attempts.length === 1 ? 'attempt' : 'attempts'} ${expanded ? '▸' : '▾'}`;
  });
  $('#model-price-form').addEventListener('submit', saveModelPrice);
  $('#cancel-price-edit').addEventListener('click', resetModelPriceForm);
  $('#model-price-rows').addEventListener('click', (event) => {
    const button = event.target.closest('button');
    if (!button) return;
    const model = button.dataset.model;
    if (button.classList.contains('edit-model-price')) editModelPrice(model);
    if (button.classList.contains('delete-model-price')) deleteModelPrice(model);
  });
  $('#compact-setting').addEventListener('change', saveSettings);
  $('#command-aware-setting').addEventListener('change', saveSettings);
  $('#attempts-setting').addEventListener('change', () => { renderComboPreview(); saveSettings(); });
  $('#request-timeout-setting').addEventListener('change', saveSettings);
  ['#add-client-key','#add-client-key-empty'].forEach((selector) => $(selector).addEventListener('click', openClientKeyDialog));
  document.querySelectorAll('.close-client-key-dialog').forEach((button) => button.addEventListener('click', () => clientKeyDialog.close()));
  document.querySelectorAll('.close-client-key-models-dialog').forEach((button) => button.addEventListener('click', () => {
    clientKeyModelsDialog.close();
    editingClientKeyId = null;
  }));
  clientKeyForm.addEventListener('submit', createClientKey);
  clientKeyModelsForm.addEventListener('submit', saveClientKeyModels);
  $('#require-client-key').addEventListener('change', saveClientKeyRequirement);
  $('#copy-client-key').addEventListener('click', async () => {
    const key = $('#created-client-key-value').textContent;
    try { await navigator.clipboard.writeText(key); toast('Client key copied.'); }
    catch { toast('Clipboard unavailable. Select and copy the key shown above.'); }
  });
  $('#dismiss-client-key').addEventListener('click', dismissCreatedClientKey);
  refresh();
  loadAlertWebhook();
  setInterval(refresh, 8000);
})();
