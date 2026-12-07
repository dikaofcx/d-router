(() => {
  function numberOrNull(value) {
    if (value === null || value === undefined || value === '') return null;
    const number = Number(value);
    return Number.isFinite(number) ? number : null;
  }

  function threshold(value, allowed, fallback) {
    const parsed = numberOrNull(value);
    return allowed.includes(parsed) ? parsed : fallback;
  }

  function observedLabel(value) {
    if (!value) return '';
    const date = new Date(value);
    return Number.isNaN(date.getTime()) ? '' : date.toLocaleString();
  }

  function buildAlerts({ providers = [], budgetSummary = null, budgetMonth = '', dailySpend = [], todayUtc = '', preferences = {} } = {}) {
    const quotaRemainingPercent = threshold(preferences.quotaRemainingPercent, [5, 10, 20, 30], 20);
    const budgetWarningPercent = threshold(preferences.budgetWarningPercent, [50, 70, 80, 90], 80);
    const costSpikeMultiplier = threshold(preferences.costSpikeMultiplier, [0, 2, 3, 5], 2);
    const alerts = [];

    for (const provider of Array.isArray(providers) ? providers : []) {
      if (!provider || provider.enabled === false) continue;
      const providerId = String(provider.id || provider.name || 'unknown-provider');
      const providerName = String(provider.name || 'Provider');
      const quota = provider.quota_status || {};
      const limit = numberOrNull(quota.limit);
      const remaining = numberOrNull(quota.remaining);

      if (limit !== null && limit > 0 && remaining !== null && remaining <= limit) {
        const remainingPercent = Math.max(0, remaining) / limit * 100;
        if (remaining <= 0 || remainingPercent <= quotaRemainingPercent) {
          alerts.push({
            id: `quota:${providerId}`,
            category: 'quota',
            severity: remaining <= 0 ? 'critical' : 'warning',
            title: remaining <= 0 ? 'Reported capacity is exhausted' : 'Reported capacity is running low',
            detail: `${providerName} reported ${remaining} of ${limit} units remaining (${Math.round(remainingPercent)}%).`,
            observedAt: typeof quota.updated_at === 'string' ? quota.updated_at : '',
            observedLabel: observedLabel(quota.updated_at),
          });
        }
      }

      const providerCooldown = numberOrNull(provider.cooldown_remaining_seconds);
      if (providerCooldown !== null && providerCooldown > 0) {
        const failures = Math.max(0, Math.floor(numberOrNull(provider.consecutive_failures) || 0));
        alerts.push({
          id: `provider-cooldown:${providerId}`,
          category: 'availability',
          severity: failures >= 3 ? 'critical' : 'warning',
          title: 'Provider is in a temporary cooldown',
          detail: `${providerName} is being skipped for about ${Math.ceil(providerCooldown)}s after ${failures || 1} transient failure${failures === 1 ? '' : 's'}.`,
          observedAt: '',
          observedLabel: '',
        });
      }

      for (const account of Array.isArray(provider.accounts) ? provider.accounts : []) {
        if (!account || account.enabled === false) continue;
        const cooldown = numberOrNull(account.cooldown_remaining_seconds);
        if (cooldown === null || cooldown <= 0) continue;
        const failures = Math.max(0, Math.floor(numberOrNull(account.consecutive_failures) || 0));
        const accountName = String(account.name || 'Account');
        alerts.push({
          id: `account-cooldown:${providerId}:${String(account.id || accountName)}`,
          category: 'availability',
          severity: failures >= 3 ? 'critical' : 'warning',
          title: 'Provider account is in a temporary cooldown',
          detail: `${providerName} · ${accountName} is being skipped for about ${Math.ceil(cooldown)}s after ${failures || 1} transient failure${failures === 1 ? '' : 's'}.`,
          observedAt: '',
          observedLabel: '',
        });
      }
    }

    const spend = numberOrNull(budgetSummary?.spend);
    const budget = numberOrNull(budgetSummary?.budget);
    const percent = numberOrNull(budgetSummary?.percent);
    if (spend !== null && budget !== null && budget > 0 && percent !== null && percent >= budgetWarningPercent) {
      const exceeded = percent >= 100;
      alerts.push({
        id: `budget:${String(budgetMonth || 'current-month')}`,
        category: 'budget',
        severity: exceeded ? 'critical' : 'warning',
        title: exceeded ? 'Estimated monthly budget has reached the limit' : 'Estimated monthly budget is nearing the limit',
        detail: `${Math.round(percent)}% used · $${spend.toFixed(2)} of $${budget.toFixed(2)} estimated this month.`,
        observedAt: '',
        observedLabel: budgetMonth ? `${budgetMonth} · UTC` : 'Current month · UTC',
      });
    }

    if (costSpikeMultiplier > 0 && /^\d{4}-\d{2}-\d{2}$/.test(todayUtc)) {
      const todayTime = Date.parse(`${todayUtc}T00:00:00Z`);
      if (Number.isFinite(todayTime) && new Date(todayTime).toISOString().slice(0, 10) === todayUtc) {
        const startDate = new Date(todayTime - 6 * 24 * 60 * 60 * 1000).toISOString().slice(0, 10);
        const recentRows = (Array.isArray(dailySpend) ? dailySpend : []).filter((row) =>
          row && typeof row.date === 'string' && row.date >= startDate && row.date <= todayUtc &&
          Number.isFinite(Date.parse(`${row.date}T00:00:00Z`)) &&
          new Date(Date.parse(`${row.date}T00:00:00Z`)).toISOString().slice(0, 10) === row.date);
        const todayRow = recentRows.find((row) => row.date === todayUtc);
        const baselineRows = recentRows.filter((row) => row.date < todayUtc);
        const baselineIsComplete = baselineRows.every((row) => numberOrNull(row.estimated_cost_usd) !== null);
        const baseline = baselineRows
          .map((row) => numberOrNull(row.estimated_cost_usd))
          .filter((value) => value !== null && value >= 0);
        const todaySpend = numberOrNull(todayRow?.estimated_cost_usd);
        if (baselineIsComplete && baseline.length >= 3 && todaySpend !== null && todaySpend >= 0) {
          const average = baseline.reduce((total, value) => total + value, 0) / baseline.length;
          const ratio = average > 0 ? todaySpend / average : 0;
          if (ratio > costSpikeMultiplier) {
            alerts.push({
              id: `cost-spike:${todayUtc}`,
              category: 'cost',
              severity: 'warning',
              title: 'Estimated spend is unusually high today',
              detail: `Today is $${todaySpend.toFixed(2)} (${ratio.toFixed(1)}× the $${average.toFixed(2)} average across ${baseline.length} prior usage days).`,
              observedAt: '',
              observedLabel: `${todayUtc} · UTC · ${baseline.length} prior usage days`,
            });
          }
        }
      }
    }

    const severityOrder = { critical: 0, warning: 1 };
    return alerts.sort((a, b) => severityOrder[a.severity] - severityOrder[b.severity] || a.category.localeCompare(b.category) || a.title.localeCompare(b.title));
  }

  function pruneAcknowledged(acknowledgedIds, alerts) {
    const activeIds = new Set((Array.isArray(alerts) ? alerts : []).map((alert) => alert.id));
    return [...new Set((Array.isArray(acknowledgedIds) ? acknowledgedIds : [])
      .filter((id) => typeof id === 'string' && activeIds.has(id)))].slice(0, 200);
  }

  function renderAlerts(alerts, acknowledgedIds = []) {
    const items = Array.isArray(alerts) ? alerts : [];
    const acknowledged = new Set(Array.isArray(acknowledgedIds) ? acknowledgedIds : []);
    const criticalCount = items.filter((alert) => alert.severity === 'critical').length;
    const warningCount = items.length - criticalCount;
    const acknowledgedCount = items.filter((alert) => acknowledged.has(alert.id)).length;
    const unacknowledgedCount = items.length - acknowledgedCount;
    const rows = items.length
      ? items.map((alert) => {
        const isAcknowledged = acknowledged.has(alert.id);
        const severityLabel = alert.severity === 'critical' ? 'Critical' : 'Warning';
        const observation = alert.observedAt && alert.observedLabel
          ? `<small class="alert-observed">Last observed <time datetime="${escapeHtml(alert.observedAt)}">${escapeHtml(alert.observedLabel)}</time></small>`
          : (alert.observedLabel ? `<small class="alert-observed">${escapeHtml(alert.observedLabel)}</small>` : '');
        return `<article class="alert-item severity-${escapeHtml(alert.severity)}${isAcknowledged ? ' is-acknowledged' : ''}"><span class="alert-marker" aria-hidden="true"></span><div class="alert-copy"><div class="alert-meta"><span class="alert-severity">${severityLabel}</span><span>${escapeHtml(alert.category)}</span>${isAcknowledged ? '<span class="alert-ack-state">Acknowledged</span>' : ''}</div><h3>${escapeHtml(alert.title)}</h3><p>${escapeHtml(alert.detail)}</p>${observation}</div><button class="mini-button alert-ack-toggle" type="button" data-alert-id="${escapeHtml(alert.id)}" aria-label="${isAcknowledged ? 'Reopen' : 'Acknowledge'} alert: ${escapeHtml(alert.title)}">${isAcknowledged ? 'Reopen' : 'Acknowledge'}</button></article>`;
      }).join('')
      : '<div class="alert-empty"><strong>No active alerts</strong><span>Nothing has crossed your alert thresholds in the latest dashboard data.</span></div>';

    return { rows, criticalCount, warningCount, acknowledgedCount, unacknowledgedCount, totalCount: items.length };
  }

  function buildWebhookPayload(alerts) {
    const items = Array.isArray(alerts) ? alerts : [];
    return {
      alerts: items.slice(0, 25).map((alert) => ({
        id: String(alert?.id || ''),
        category: String(alert?.category || ''),
        severity: String(alert?.severity || ''),
        title: String(alert?.title || ''),
        detail: String(alert?.detail || ''),
        observed_at: typeof alert?.observedAt === 'string' && alert.observedAt ? alert.observedAt : null,
      })),
    };
  }

  function escapeHtml(value) {
    return String(value ?? '').replace(/[&<>"']/g, (character) => ({
      '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
    }[character]));
  }

  const api = { buildAlerts, pruneAcknowledged, renderAlerts, buildWebhookPayload };
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else window.DRouterAlertsDashboard = api;
})();
