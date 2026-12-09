const test = require('node:test');
const assert = require('node:assert/strict');
const navigation = require('./navigation.js');

test('each dashboard page has a unique clean path and resolves back to its page', () => {
  const pages = Object.keys(navigation.pagePaths);
  const paths = Object.values(navigation.pagePaths);
  assert.equal(pages.length, 16);
  assert.equal(new Set(paths).size, pages.length);
  for (const page of pages) {
    const path = navigation.pathForPage(page);
    assert.equal(navigation.pageForPath(path), page);
  }
});

test('root and trailing slashes resolve to the overview or matching page', () => {
  assert.equal(navigation.pageForPath('/'), 'overview');
  assert.equal(navigation.pageForPath('/overview/'), 'overview');
  assert.equal(navigation.pageForPath('/providers/'), 'providers');
});

test('unknown and malformed paths do not resolve to a dashboard page', () => {
  assert.equal(navigation.pageForPath('/not-a-page'), null);
  assert.equal(navigation.pageForPath('/api/overview'), null);
  assert.equal(navigation.pageForPath('providers'), null);
  assert.equal(navigation.pathForPage('missing'), null);
});

test('legacy section hashes can be upgraded to clean routes', () => {
  assert.equal(navigation.pathForLegacyHash('#models'), '/models');
  assert.equal(navigation.pathForLegacyHash('#provider-caps'), '/provider-caps');
  assert.equal(navigation.pathForLegacyHash('#not-a-page'), null);
});
