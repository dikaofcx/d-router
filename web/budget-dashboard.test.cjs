const test = require('node:test');
const assert = require('node:assert/strict');
const { summarize, inputValue, providerCapState } = require('./budget-dashboard.js');

test('no request this month is zero spend, not unavailable', () => {
  assert.deepEqual(summarize({ summary: { requests: 0, estimated_cost_usd: null } }), {
    spend: 0,
    budget: null,
    remaining: null,
    percent: null,
    state: 'not-set',
    requests: 0,
  });
});

test('complete estimates calculate remaining monthly budget', () => {
  const result = summarize({
    summary: { requests: 8, estimated_cost_usd: 2.5 },
    monthly_budget_usd: 10,
  });
  assert.equal(result.spend, 2.5);
  assert.equal(result.remaining, 7.5);
  assert.equal(result.percent, 25);
  assert.equal(result.state, 'under');
});

test('80 percent utilization enters the near-limit state', () => {
  assert.equal(summarize({
    summary: { requests: 3, estimated_cost_usd: 8 },
    monthly_budget_usd: 10,
  }).state, 'near');
});

test('spend above the cap is reported as over budget', () => {
  const result = summarize({
    summary: { requests: 4, estimated_cost_usd: 12 },
    monthly_budget_usd: 10,
  });
  assert.equal(result.remaining, -2);
  assert.equal(result.state, 'over');
});

test('incomplete cost stays unavailable and never becomes zero', () => {
  const result = summarize({
    summary: { requests: 1, estimated_cost_usd: null },
    monthly_budget_usd: 20,
  });
  assert.equal(result.spend, null);
  assert.equal(result.remaining, null);
  assert.equal(result.percent, null);
  assert.equal(result.state, 'unknown');
});

test('missing, zero, and non-finite budgets are treated as no limit', () => {
  for (const monthly_budget_usd of [null, 0, Number.NaN, Infinity]) {
    assert.equal(summarize({
      summary: { requests: 1, estimated_cost_usd: 1 },
      monthly_budget_usd,
    }).budget, null);
  }
});

test('refresh keeps an edited budget draft, including an empty draft', () => {
  assert.equal(inputValue('50.25', 10, true), '50.25');
  assert.equal(inputValue('', 10, true), '');
  assert.equal(inputValue('old', 10, false), '10');
  assert.equal(inputValue('old', null, false), '');
});

test('provider without a cap is not blocked and empty-month spend is zero', () => {
  assert.deepEqual(providerCapState({ requests: 0, estimated_cost_usd: null, monthly_budget_usd: null }), {
    spend: 0, cap: null, remaining: null, percent: null, state: 'not-set', blocked: false,
  });
});

test('provider under cap remains eligible and exposes headroom', () => {
  const view = providerCapState({ requests: 2, estimated_cost_usd: 4, monthly_budget_usd: 10 });
  assert.equal(view.state, 'under');
  assert.equal(view.remaining, 6);
  assert.equal(view.percent, 40);
  assert.equal(view.blocked, false);
});

test('provider at or over cap is blocked from new routing', () => {
  for (const spend of [10, 12]) {
    const view = providerCapState({ requests: 3, estimated_cost_usd: spend, monthly_budget_usd: 10 });
    assert.equal(view.state, 'blocked');
    assert.equal(view.blocked, true);
  }
});

test('provider with a cap and unknown spend fails closed', () => {
  const view = providerCapState({ requests: 1, estimated_cost_usd: null, monthly_budget_usd: 10 });
  assert.equal(view.state, 'unknown');
  assert.equal(view.spend, null);
  assert.equal(view.blocked, true);
});
