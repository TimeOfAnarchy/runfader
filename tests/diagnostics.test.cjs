const test = require('node:test');
const assert = require('node:assert/strict');
const {
  planLines,
  explainLines,
  doctorLines,
  describeHealth,
} = require('../extension/diagnostics');
const en = (english) => english,
  ru = (_, russian) => russian;
test('shutdown confirmation includes every exact ID, shared owners and unbounded/force policies', () => {
  const steps = [
    { action: 'stop', name: 'worker', id: 'r-a', force_after_ms: 'never' },
    { action: 'stop', name: 'api', id: 'r-b', force_after_ms: 0, pinned: true },
    { action: 'shared', id: 'r-c', shared_with: ['qa', 'stage'] },
    { action: 'independent', id: 'r-d' },
    { action: 'blocked', id: 'r-e', blocked: 'lease unavailable' },
  ].map((step) => ({ shared_with: [], ...step }));
  const rows = planLines({ steps }, en);
  assert.match(rows[0], /wait until exit.*r-a/);
  assert.match(rows[1], /Force stop immediately.*r-b.*Pinned/);
  assert.match(rows[2], /Keep.*qa, stage.*r-c/);
  assert.match(rows[3], /Keep.*independent.*r-d/);
  assert.match(rows[4], /Blocked.*lease unavailable.*r-e/);
  assert.match(planLines({ steps }, ru)[0], /ждать завершения/);
});
test('diagnostics distinguish process status, health and dependency roles', () => {
  assert.match(describeHealth({ status: 'running', ready: null }, en), /No probe configured/);
  assert.match(
    describeHealth({ status: 'running', ready: false, http_status: 503, elapsed_ms: 0 }, ru),
    /Не готов.*503.*0 мс/,
  );
  const info = {
    run: {
      id: 'r-test',
      reason: 'feature QA',
      owner: 'cli-test',
      lifetime: { ttl: 120 },
      pinned: true,
      groups: ['qa'],
    },
    dependencies: ['db'],
    dependents: ['web'],
    runtime_links: [{ from: 'api', to: 'audit', label: 'HTTP' }],
  };
  const text = explainLines(info, en).join('\n');
  assert.match(text, /cli-test.*feature QA/);
  assert.match(text, /Needs.*db/);
  assert.match(text, /Used by.*web/);
  assert.match(text, /Runtime link.*api.*audit/);
  assert.match(text, /TTL.*120/);
  const doctor = {
    active: 1,
    records: 10,
    protected: 2,
    record_bytes: 524288,
    issues: [{ code: 'lost_supervisor', message: 'Check process', target: 'r-a' }],
  };
  const messages = doctorLines(doctor, ru);
  assert.match(messages[0], /0\.5 МиБ/);
  assert.match(messages.at(-1), /r-a.*lost_supervisor/);
});
test('the extension ships each localized command and its helper', () => {
  const manifest = require('../extension/package.json');
  const fs = require('node:fs');
  const ignore = fs.readFileSync(require.resolve('../extension/.vscodeignore'), 'utf8');
  assert.match(ignore, /^!diagnostics\.js$/m);
  for (const language of ['', 'ru.']) {
    const translations = require('../extension/package.nls.' + language + 'json');
    for (const command of manifest.contributes.commands.filter((c) => c.title.startsWith('%')))
      assert.ok(translations[command.title.slice(1, -1)]);
  }
});
