(() => {
  const pagePaths = Object.freeze({
    overview: '/overview',
    models: '/models',
    connect: '/connect',
    playground: '/playground',
    analytics: '/analytics',
    latency: '/latency',
    budget: '/budget',
    'provider-caps': '/provider-caps',
    alerts: '/alerts',
    'alert-delivery': '/alert-delivery',
    combos: '/combos',
    providers: '/providers',
    quota: '/quota',
    'api-keys': '/api-keys',
    traffic: '/traffic',
    settings: '/settings',
  });
  const pathPages = Object.freeze(Object.fromEntries(
    Object.entries(pagePaths).map(([page, path]) => [path, page]),
  ));

  function normalizePath(pathname) {
    if (typeof pathname !== 'string' || !pathname.startsWith('/')) return null;
    const normalized = pathname.replace(/\/+$/, '') || '/';
    return normalized === '/' ? pagePaths.overview : normalized;
  }

  function pageForPath(pathname) {
    const normalized = normalizePath(pathname);
    return normalized ? pathPages[normalized] || null : null;
  }

  function pathForPage(page) {
    return pagePaths[page] || null;
  }

  function pathForLegacyHash(hash) {
    if (typeof hash !== 'string' || !hash.startsWith('#')) return null;
    const page = hash.slice(1);
    return pagePaths[page] || null;
  }

  const navigation = Object.freeze({ pagePaths, pageForPath, pathForPage, pathForLegacyHash });
  if (typeof window !== 'undefined') window.DRouterNavigation = navigation;
  if (typeof module !== 'undefined' && module.exports) module.exports = navigation;
})();
