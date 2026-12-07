(() => {
  const escapeHtml = (value) => String(value ?? '').replace(/[&<>"']/g, (char) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  })[char]);

  function apiBaseUrl(origin) {
    const root = String(origin ?? '').trim().replace(/\/+$/, '');
    return root ? `${root}/v1` : '/v1';
  }

  function availableModels(providers, combos, catalog) {
    const source = catalog || (typeof window !== 'undefined' ? window.DRouterModelCatalog : null);
    if (!source || typeof source.buildCatalog !== 'function') return [];
    return source.buildCatalog(providers, combos)
      .filter((route) => route.status === 'ready')
      .map((route) => ({ name: route.name, kind: route.kind }));
  }

  function renderModelOptions(models, selectedName = '') {
    if (!Array.isArray(models) || models.length === 0) {
      return '<option value="">No active model routes</option>';
    }
    return models.map((model) => {
      const name = String(model?.name ?? '');
      const kind = model?.kind === 'combo' ? 'Combo' : 'Provider';
      const selected = name === selectedName ? ' selected' : '';
      return `<option value="${escapeHtml(name)}"${selected}>${escapeHtml(name)} · ${kind}</option>`;
    }).join('');
  }

  function shellQuote(value) {
    return `'${String(value).replace(/'/g, `'"'"'`)}'`;
  }

  function buildSnippet(format, origin, model) {
    const modelName = String(model ?? '').trim();
    if (!modelName) throw new Error('Choose an active model route first.');
    const baseUrl = apiBaseUrl(origin);
    if (format === 'curl') {
      const payload = JSON.stringify({
        model: modelName,
        messages: [{ role: 'user', content: 'Reply with OK' }],
      });
      const slash = String.fromCharCode(92);
      return [
        `export D_ROUTER_BASE_URL=${shellQuote(baseUrl)}`,
        "export D_ROUTER_API_KEY='YOUR_CLIENT_API_KEY'",
        '',
        'curl "$D_ROUTER_BASE_URL/chat/completions" ' + slash,
        '  -H "Authorization: Bearer $D_ROUTER_API_KEY" ' + slash,
        '  -H "Content-Type: application/json" ' + slash,
        `  --data-binary ${shellQuote(payload)}`,
      ].join('\n');
    }
    if (format === 'python') {
      return [
        '# Set D_ROUTER_API_KEY in your environment before running this example.',
        'import os',
        'from openai import OpenAI',
        '',
        'client = OpenAI(',
        `    base_url=${JSON.stringify(baseUrl)},`,
        '    api_key=os.environ["D_ROUTER_API_KEY"],',
        ')',
        '',
        'response = client.chat.completions.create(',
        `    model=${JSON.stringify(modelName)},`,
        '    messages=[{"role": "user", "content": "Reply with OK"}],',
        ')',
        'print(response.choices[0].message.content)',
      ].join('\n');
    }
    throw new Error('Choose cURL or the OpenAI Python SDK.');
  }

  const api = Object.freeze({ apiBaseUrl, availableModels, renderModelOptions, buildSnippet });
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else window.DRouterClientSetup = api;
})();
