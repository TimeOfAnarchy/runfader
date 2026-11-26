const test = require('node:test');
const assert = require('node:assert/strict');
const { clearHistory, historyTasks } = require('../extension/history');

test('unnamed runs group by cwd and exact arguments, named tasks keep their own group', () => {
  const run = { cwd: '/one', argv: ['tool', 'a b'] };
  const records = [run, { ...run }, { ...run, cwd: '/two' }, { ...run, argv: ['tool', 'a', 'b'] }, { ...run, name: 'tool a b' }];
  const groups = historyTasks({}, records);
  assert.deepEqual(groups.map(g => g.items.length), [2, 1, 1, 1]);
  assert.equal(new Set(groups.map(g => g.key)).size, 4);
});

test('clear history confirms the project and count, applies only previewed IDs and reports actual deletions', async () => {
  const folder = { name: 'Backend' };
  const ids = ['r-one', 'r-two'];
  let confirmed = false, applied = 0, message = '';
  const options = {
    ui: (en, ru) => ru,
    cli: async (project, ...args) => {
      assert.equal(project, folder);
      assert.deepEqual(args, ['prune', '--keep', '0']);
      return ids;
    },
    cliInput: async (project, args, input) => {
      assert.equal(project, folder);
      assert.deepEqual(args, ['prune', '--keep', '0', '--apply', '--ids-stdin']);
      assert.deepEqual(JSON.parse(input), ids);
      applied++;
      return ids.slice(0, 1);
    },
    window: {
      showWarningMessage(prompt, options, action) {
        assert.match(prompt, /2 запуска.*журналы.*Backend/);
        assert.equal(options.modal, true);
        return confirmed ? action : undefined;
      },
      setStatusBarMessage(text) { message = text; },
      showInformationMessage(text) { message = text; },
    },
  };
  await clearHistory(folder, options);
  assert.equal(applied, 0);
  confirmed = true;
  await clearHistory(folder, options);
  assert.equal(applied, 1);
  assert.match(message, /1$/);
  ids.length = 0;
  await clearHistory(folder, options);
  assert.equal(applied, 1);
  assert.match(message, /нет доступных/);
});
