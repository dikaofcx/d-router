(() => {
  function summarize(data = {}) {
    const summary = data.summary || {};
    const requests = Number(summary.requests || 0);
    const rawSpend = summary.estimated_cost_usd;
    const spend = rawSpend == null && requests === 0
      ? 0
      : (rawSpend != null && Number.isFinite(Number(rawSpend)) ? Number(rawSpend) : null);
    const rawBudget = data.monthly_budget_usd;
    const budget = rawBudget != null && Number.isFinite(Number(rawBudget)) && Number(rawBudget) > 0
      ? Number(rawBudget)
      : null;
    const remaining = spend == null || budget == null ? null : budget - spend;
    const percent = spend == null || budget == null ? null : (spend / budget) * 100;
    const state = spend == null ? 'unknown'
      : budget == null ? 'not-set'
        : percent >= 100 ? 'over'
          : percent >= 80 ? 'near' : 'under';
    return { spend, budget, remaining, percent, state, requests };
  }

  function inputValue(currentValue, budget, dirty) {
    return dirty ? currentValue : budget == null ? '' : String(budget);
  }

  function providerCapState(item = {}) {
    const requests = Number(item.requests || 0);
    const rawSpend = item.estimated_cost_usd;
    const spend = rawSpend == null && requests === 0
      ? 0
      : rawSpend != null && Number.isFinite(Number(rawSpend)) ? Number(rawSpend) : null;
    const rawCap = item.monthly_budget_usd;
    const cap = rawCap != null && Number.isFinite(Number(rawCap)) && Number(rawCap) > 0
      ? Number(rawCap)
      : null;
    const remaining = spend == null || cap == null ? null : cap - spend;
    const percent = spend == null || cap == null ? null : (spend / cap) * 100;
    const state = cap == null ? 'not-set'
      : spend == null ? 'unknown'
        : percent >= 100 ? 'blocked'
          : percent >= 80 ? 'near' : 'under';
    return { spend, cap, remaining, percent, state, blocked: state === 'blocked' || state === 'unknown' };
  }

  const api = { summarize, inputValue, providerCapState };
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else window.DRouterBudgetDashboard = api;
})();
