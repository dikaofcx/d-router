(() => {
  const escapeHtml = (value) => String(value ?? '').replace(/[&<>"']/g, (char) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  })[char]);

  function buildCatalog(providers, combos) {
    const lanes = Array.isArray(providers) ? providers : [];
    const configuredCombos = Array.isArray(combos) ? combos : [];
    const providersById = new Map(lanes.map((provider) => [String(provider.id), provider]));
    const rows = [];

    lanes.forEach((provider) => {
      const cooldown = Math.max(0, Number(provider.cooldown_remaining_seconds) || 0);
      (Array.isArray(provider.models) ? provider.models : []).forEach((model) => {
        const name = String(model?.alias || '').trim();
        if (!name) return;
        const upstream = String(model.upstream || '').trim();
        const enabled = Boolean(provider.enabled);
        rows.push({
          name,
          kind: 'provider',
          providerName: String(provider.name || 'Provider'),
          providerId: String(provider.id || ''),
          tier: String(provider.tier || 'subscription'),
          priority: Number(provider.priority) || 0,
          upstream,
          route: `${String(provider.name || 'Provider')} · ${String(provider.tier || 'subscription')} · priority ${Number(provider.priority) || 0}`,
          targetSummary: upstream ? `Upstream: ${upstream}` : 'Upstream ID not set',
          targetsSearch: upstream,
          status: !enabled ? 'disabled' : cooldown > 0 ? 'cooling' : 'ready',
          statusText: !enabled ? 'Disabled' : cooldown > 0 ? `Cooling · ${cooldown}s` : 'Ready',
        });
      });
    });

    configuredCombos.forEach((combo) => {
      const name = String(combo?.name || '').trim();
      if (!name) return;
      const targets = (Array.isArray(combo.targets) ? combo.targets : []).map((target) => {
        const provider = providersById.get(String(target?.provider_id));
        const alias = String(target?.model_alias || 'model');
        const targetEnabled = target?.enabled !== false;
        const providerEnabled = Boolean(provider?.enabled);
        const coolingDown = Number(provider?.cooldown_remaining_seconds) > 0;
        return {
          label: `${provider?.name || 'Missing provider'} · ${alias}${targetEnabled ? '' : ' (paused)'}`,
          searchable: `${provider?.name || ''} ${alias} ${provider?.tier || ''}`,
          ready: targetEnabled && providerEnabled && !coolingDown,
          enabled: targetEnabled && providerEnabled,
          cooling: targetEnabled && providerEnabled && coolingDown,
        };
      });
      const strategyTargets = combo.strategy === 'strict' ? targets.slice(0, 1) : targets;
      const routableTargets = strategyTargets.filter((target) => target.enabled);
      const activeTargets = combo.strategy === 'fusion' && routableTargets.length < 3
        ? [] : routableTargets;
      const ready = activeTargets.some((target) => target.ready);
      const cooling = activeTargets.some((target) => target.cooling);
      const fullTargets = targets.map((target) => target.label).join(' → ') || 'No targets configured';
      const strategy = combo.strategy === 'round_robin' ? 'round-robin start'
        : combo.strategy === 'strict' ? 'strict · first target only'
          : combo.strategy === 'fusion' ? 'fusion · active panels + judge'
            : 'sequential fallback';
      rows.push({
        name,
        kind: 'combo',
        providerName: '',
        providerId: '',
        tier: '',
        priority: 0,
        upstream: '',
        route: `${activeTargets.length}/${targets.length} enabled target${targets.length === 1 ? '' : 's'} · ${strategy}`,
        targetSummary: fullTargets,
        targetsSearch: targets.map((target) => target.searchable).join(' '),
        status: ready ? 'ready' : cooling ? 'cooling' : 'disabled',
        statusText: ready ? 'Ready' : cooling ? 'Cooling' : 'No active target',
      });
    });

    return rows.sort((a, b) => a.name.localeCompare(b.name) || a.kind.localeCompare(b.kind));
  }

  function filterCatalog(rows, query = '', kind = 'all') {
    const needle = String(query || '').trim().toLocaleLowerCase();
    return (Array.isArray(rows) ? rows : []).filter((row) => {
      if (kind !== 'all' && row.kind !== kind) return false;
      if (!needle) return true;
      const haystack = [row.name, row.providerName, row.tier, row.route, row.targetSummary, row.targetsSearch]
        .join(' ').toLocaleLowerCase();
      return haystack.includes(needle);
    });
  }

  function renderRows(rows, emptyMessage = 'No model routes are configured yet.') {
    if (!rows.length) return `<tr><td colspan="6" class="table-empty">${escapeHtml(emptyMessage)}</td></tr>`;
    return rows.map((row) => {
      const kindLabel = row.kind === 'combo' ? 'Combo' : 'Provider';
      const targets = row.targetSummary || '—';
      return `<tr>
        <td><code class="model-catalog-name">${escapeHtml(row.name)}</code></td>
        <td><span class="model-route-kind ${row.kind}">${kindLabel}</span></td>
        <td class="model-catalog-route" title="${escapeHtml(row.route)}">${escapeHtml(row.route)}</td>
        <td class="model-catalog-targets" title="${escapeHtml(targets)}">${escapeHtml(targets)}</td>
        <td><span class="model-route-status ${row.status}">${escapeHtml(row.statusText)}</span></td>
        <td><button class="mini-button copy-catalog-model" type="button" data-model="${escapeHtml(row.name)}" aria-label="Copy model name ${escapeHtml(row.name)}">Copy</button></td>
      </tr>`;
    }).join('');
  }

  const api = Object.freeze({ buildCatalog, filterCatalog, renderRows });
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else window.DRouterModelCatalog = api;
})();
