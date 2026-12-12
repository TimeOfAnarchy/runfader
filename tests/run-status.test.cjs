const test = require('node:test');
const assert = require('node:assert/strict');
const { runStatus } = require('../extension/run-status');

const backend = { name: 'Backend', uri: 'file:///backend' };
const frontend = { name: 'Frontend', uri: 'file:///frontend' };
const run = (id, status, name = 'dev') => ({ id, status, name, actor: 'agent' });

function monitor() {
  const messages = [], logs = [];
  const item = {
    show() { this.visible = true; },
    hide() { this.visible = false; },
    dispose() {},
  };
  const window = {
    createStatusBarItem: () => item,
    showErrorMessage(message, action) {
      return new Promise(resolve => messages.push({ message, open: () => resolve(action) }));
    },
  };
  const status = runStatus(
    { window, StatusBarAlignment: { Left: 1 } }, en => en,
    entry => logs.push(entry), assert.fail,
  );
  let cache = new Map();
  function refresh(...snapshots) {
    status.update(snapshots, cache);
    cache = new Map(snapshots.map(([folder, runs]) => [folder.uri.toString(), runs]));
  }
  return { item, messages, logs, refresh };
}

test('status counts current generations per folder and ignores failures from before activation', () => {
  const { item, messages, refresh } = monitor();
  const failed = run('a', 'failed');
  refresh([backend, [failed]]);
  assert.equal(item.text, '$(play) 0 · $(error) 1');
  refresh([backend, [run('b', 'starting'), failed]], [frontend, [run('c', 'failed')]]);
  assert.equal(item.text, '$(play) 1 · $(error) 1');
  assert.equal(item.command, 'runfader.runs.focus');
  assert.deepEqual(messages, []);
  refresh([backend, [run('b', 'exited'), failed]]);
  assert.equal(item.visible, false);
});

test('fast and observed agent failures each notify once and open the original log', async () => {
  const { messages, logs, refresh } = monitor();
  refresh([backend, [run('a', 'running')]]);
  const failed = { ...run('a', 'failed'), exit_code: 2 };
  const runs = [
    { ...run('h', 'failed', 'build'), actor: 'human' },
    run('q', 'failed', 'lint'), run('s', 'stopped', 'preview'), failed,
  ];
  refresh([backend, runs]);
  refresh([backend, runs]);
  assert.equal(messages.length, 2);
  assert.match(messages[1].message, /Backend.*dev.*exit 2/);
  refresh([backend, [run('b', 'running'), ...runs]]);
  messages[1].open();
  await Promise.resolve();
  assert.deepEqual(logs, [{ folder: backend, run: failed }]);
});

test('successful explicit restart also clears a failed anonymous run', () => {
  const { item, refresh } = monitor();
  const failed = run('a', 'failed', null);
  refresh([backend, [failed]]);
  refresh([backend, [{ ...run('b', 'stopping', null), previous: failed.id }, failed]]);
  assert.equal(item.text, '$(play) 1 · $(error) 0');
  refresh([backend, [{ ...run('b', 'exited', null), previous: failed.id }, failed]]);
  assert.equal(item.visible, false);
});

test('losing a silent supervisor counts and notifies once', () => {
  const { item, messages, refresh } = monitor();
  refresh([backend, [run('a', 'running')]]);
  refresh([backend, [run('a', 'lost')]]);
  refresh([backend, [run('a', 'lost')]]);
  assert.equal(item.text, '$(play) 0 · $(error) 1');
  assert.equal(messages.length, 1);
  assert.match(messages[0].message, /Supervisor lost/);
});

test('successful retries clear old failures for identical commands only', () => {
  const { item, refresh, messages } = monitor();
  refresh([backend, []]);
  const check = (id, status, dir = 'api') => ({
    ...run(id, status, null),
    cwd: dir,
    argv: ['node', 'test.js'],
  });
  refresh([
    backend,
    [check('new', 'exited'), check('prior', 'failed'), check('other', 'failed', 'worker')],
  ]);
  assert.equal(item.text, '$(play) 0 · $(error) 1');
  assert.equal(messages.length, 1);
  refresh([backend, [check('new', 'exited'), check('lost', 'lost')]]);
  assert.equal(item.text, '$(play) 0 · $(error) 1');
});
