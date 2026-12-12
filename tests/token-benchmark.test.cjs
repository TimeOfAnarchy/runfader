const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const report = require('../docs/token-results.json');

const read = (file) => fs.readFileSync(path.resolve(__dirname, '..', file), 'utf8');
const readme = read('README.md');
const site = read('docs/index.html');

test('published token medians agree with the five trials', () => {
  assert.equal(report.samples.length, 5);
  for (const [key, median] of Object.entries(report.median)) {
    const values = report.samples.map((row) => row[key]).sort((a, b) => a - b);
    assert.ok(
      values.every((n) => Number.isInteger(n) && n > 0),
      key,
    );
    assert.equal(values[2], median, key);
  }
  const overhead = report.median.schemas + report.median.instructions;
  for (const page of [site, readme]) assert.ok(page.includes(overhead.toLocaleString('en-US')));
});

test('each chart scenario and README row uses the same shell, filtered and MCP counts', () => {
  const cases = {
    error: '120 lines',
    small: '8 lines',
    short: 'one-line success',
    group: 'out of 9',
  };
  const buttons = [...site.matchAll(/data-case="(\w+)"\s+data-counts="([\d ]+)"/g)];
  assert.equal(buttons.length, Object.keys(cases).length);
  for (const [key, label] of Object.entries(cases)) {
    const expected = ['shell-' + key, 'filtered-' + key, key].map((k) => report.median[k]);
    const button = buttons.find((match) => match[1] === key);
    assert.deepEqual(button?.[2].split(' ').map(Number), expected, key);
    const row = readme.split('\n').find((line) => line.startsWith('|') && line.includes(label));
    const cells = row
      ?.split('|')
      .slice(2, 5)
      .map((cell) => Number(cell.replaceAll(',', '')));
    assert.deepEqual(cells, expected, key);
  }
});
