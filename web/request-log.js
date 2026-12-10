(function (root, factory) {
  'use strict';
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.DRouterRequestLog = api;
})(typeof window === 'undefined' ? globalThis : window, function () {
  'use strict';
  const periodMs = Object.freeze({
    '1h': 60 * 60 * 1000,
    '24h': 24 * 60 * 60 * 1000,
    '7d': 7 * 24 * 60 * 60 * 1000,
  });
  const columns = Object.freeze([
    ['attempt_index', (row) => row.attempt_index],
    ['timestamp', (row) => row.at],
    ['request_id', (row) => row.request_id],
    ['model', (row) => row.model],
    ['provider', (row) => row.provider],
    ['provider_id', (row) => row.provider_id],
    ['account_name', (row) => row.account_name],
    ['upstream_model', (row) => row.upstream_model],
    ['outcome', (row) => row.outcome],
    ['http_status', (row) => row.http_status],
    ['failure_kind', (row) => row.failure_kind],
    ['input_tokens', (row) => row.input_tokens],
    ['output_tokens', (row) => row.output_tokens],
    ['total_tokens', (row) => Number(row.input_tokens || 0) + Number(row.output_tokens || 0)],
    ['cached_input_tokens', (row) => row.cached_input_tokens],
    ['cache_creation_input_tokens', (row) => row.cache_creation_input_tokens],
    ['reasoning_output_tokens', (row) => row.reasoning_output_tokens],
    ['duration_ms', (row) => row.duration_ms],
  ]);
  const tokenDetailFields = Object.freeze([
    ['Cached', 'cached_input_tokens'],
    ['Cache write', 'cache_creation_input_tokens'],
    ['Reasoning', 'reasoning_output_tokens'],
  ]);
  function tokenDetails(row) {
    return tokenDetailFields.map(([label, key]) => ({
      label,
      value: row?.[key] == null ? null : Number(row[key]),
    }));
  }
  function tokenCoverage(summary) {
    return [
      ['Cached input', 'cached_input_tokens', 'cached_input_reported_events'],
      ['Cache creation', 'cache_creation_input_tokens', 'cache_creation_input_reported_events'],
      ['Reasoning output', 'reasoning_output_tokens', 'reasoning_output_reported_events'],
    ].map(([label, totalKey, reportedKey]) => ({
      label,
      total: Number(summary?.[totalKey] || 0),
      reported: Number(summary?.[reportedKey] || 0),
      attempts: Number(summary?.requests || 0),
    }));
  }
  function groupEvents(events) {
    const groups = new Map();
    (Array.isArray(events) ? events : []).forEach((row, index) => {
      const requestId = String(row.request_id || `unidentified-${index}`);
      if (!groups.has(requestId)) groups.set(requestId, { request_id: requestId, attempts: [] });
      groups.get(requestId).attempts.push({ row, sourceIndex: index });
    });
    return [...groups.values()].map((group) => {
      const attempts = group.attempts
        .sort((a, b) => {
          const aIndex = Number(a.row.attempt_index);
          const bIndex = Number(b.row.attempt_index);
          const aOrder = Number.isFinite(aIndex) && aIndex > 0 ? aIndex : a.sourceIndex + 1;
          const bOrder = Number.isFinite(bIndex) && bIndex > 0 ? bIndex : b.sourceIndex + 1;
          return aOrder - bOrder || Date.parse(a.row.at || '') - Date.parse(b.row.at || '');
        })
        .map(({ row }) => row);
      const finalAttempt = attempts[attempts.length - 1] || {};
      return {
        request_id: group.request_id,
        at: finalAttempt.at || '',
        model: finalAttempt.model || attempts[0]?.model || '',
        outcome: finalAttempt.outcome === 'success' ? 'success' : 'failed',
        provider: attempts.map((attempt) => attempt.provider || '').join(' → '),
        http_status: finalAttempt.http_status,
        input_tokens: attempts.reduce((total, attempt) => total + Number(attempt.input_tokens || 0), 0),
        output_tokens: attempts.reduce((total, attempt) => total + Number(attempt.output_tokens || 0), 0),
        duration_ms: attempts.reduce((total, attempt) => total + Number(attempt.duration_ms || 0), 0),
        attempts,
      };
    });
  }
  function filterGroups(groups, options = {}, now = Date.now()) {
    const rows = Array.isArray(groups) ? groups : [];
    const query = String(options.query || '').trim().toLocaleLowerCase();
    const outcome = options.outcome || 'all';
    const duration = periodMs[options.period];
    const cutoff = duration ? now - duration : null;
    return rows.filter((group) => {
      const attemptText = (group.attempts || []).flatMap((row) => [
        row.provider || '', row.account_name || '', row.upstream_model || '', row.failure_kind || '', row.http_status || '',
      ]).join(' ');
      const text = `${group.request_id || ''} ${group.model || ''} ${group.provider || ''} ${attemptText}`.toLocaleLowerCase();
      const at = Date.parse(group.at);
      return (!query || text.includes(query))
        && (outcome === 'all' || group.outcome === outcome)
        && (cutoff === null || (Number.isFinite(at) && at >= cutoff));
    });
  }
  function filterEvents(events, options = {}, now = Date.now()) {
    const rows = Array.isArray(events) ? events : [];
    const query = String(options.query || '').trim().toLocaleLowerCase();
    const outcome = options.outcome || 'all';
    const duration = periodMs[options.period];
    const cutoff = duration ? now - duration : null;
    return rows.filter((row) => {
      const text = `${row.request_id || ''} ${row.model || ''} ${row.provider || ''} ${row.http_status || ''}`.toLocaleLowerCase();
      const at = Date.parse(row.at);
      const matchesOutcome = outcome === 'all'
        || (outcome === 'success' ? row.outcome === 'success' : row.outcome !== 'success');
      return (!query || text.includes(query))
        && matchesOutcome
        && (cutoff === null || (Number.isFinite(at) && at >= cutoff));
    });
  }
  function csvCell(value) {
    let text = value == null ? '' : String(value);
    if (/^[\s]*[=+\-@]/.test(text)) text = `'${text}`;
    return `"${text.replace(/"/g, '""')}"`;
  }
  function toCsv(events) {
    const rows = [columns.map(([name]) => name)];
    for (const event of Array.isArray(events) ? events : []) {
      rows.push(columns.map(([, get]) => get(event)));
    }
    return `\uFEFF${rows.map((row) => row.map(csvCell).join(',')).join('\r\n')}`;
  }
  return Object.freeze({ groupEvents, filterGroups, filterEvents, tokenDetails, tokenCoverage, toCsv });
});
