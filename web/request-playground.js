(function (root, factory) {
  const playground = factory();
  if (root) root.DRouterRequestPlayground = playground;
  if (typeof module === 'object' && module.exports) module.exports = playground;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  function buildRequest({ model, systemPrompt = '', userMessage = '' } = {}) {
    const selectedModel = String(model || '').trim();
    if (!selectedModel) throw new Error('Choose an active model route.');
    const prompt = String(userMessage || '').trim();
    if (!prompt) throw new Error('Enter a message before sending.');
    const messages = [];
    const system = String(systemPrompt || '').trim();
    if (system) messages.push({ role: 'system', content: system });
    messages.push({ role: 'user', content: prompt });
    return { model: selectedModel, messages };
  }

  function responseContent(body) {
    const content = body?.choices?.[0]?.message?.content;
    if (typeof content === 'string') return content;
    if (Array.isArray(content)) {
      return content
        .filter((part) => part && typeof part.text === 'string')
        .map((part) => part.text)
        .join('\n');
    }
    return content == null ? '' : JSON.stringify(content, null, 2);
  }

  function tokenCount(value) {
    if (value == null || value === '') return null;
    const count = Number(value);
    return Number.isFinite(count) ? count : null;
  }

  function parseResponse(status, rawBody, elapsedMs = 0) {
    let body = null;
    try { body = rawBody ? JSON.parse(rawBody) : null; } catch { body = null; }
    const ok = status >= 200 && status < 300;
    const plainError = typeof rawBody === 'string' ? rawBody.trim() : '';
    const error = body?.error?.message || (!ok && plainError ? plainError.slice(0, 4000) : '') || `Request failed (${status})`;
    const usage = body?.usage || {};
    return {
      ok,
      status,
      elapsedMs: Math.max(0, Math.round(Number(elapsedMs) || 0)),
      content: ok ? responseContent(body) : String(error),
      promptTokens: tokenCount(usage.prompt_tokens),
      completionTokens: tokenCount(usage.completion_tokens),
    };
  }

  return { buildRequest, parseResponse };
});
