const { runLabel } = require('./project-map');

const russianPlural = new Intl.PluralRules('ru');
function runCount(n, ui) {
  const ru = { one: 'запуск', few: 'запуска', many: 'запусков' };
  return n + ' ' + ui(n === 1 ? 'run' : 'runs', ru[russianPlural.select(n)]);
}

function historyTasks(folder, runs) {
  const tasks = new Map();
  // ps supplies newest first. Keep that order for both tasks and their runs.
  for (const run of runs) {
    const key = run.name ? JSON.stringify(run.name) : JSON.stringify([run.cwd, run.argv]);
    if (!tasks.has(key)) {
      tasks.set(key, { kind: 'historyTask', folder, key, label: runLabel(run), items: [] });
    }
    tasks.get(key).items.push(run);
  }
  return [...tasks.values()];
}

async function clearHistory(folder, { cli, cliInput, window, ui }) {
  const args = ['prune', '--keep', '0'];
  const ids = await cli(folder, ...args);
  if (!ids.length) {
    window.showInformationMessage(ui(
      `No history to clear in ${folder.name}.`,
      `В проекте «${folder.name}» нет доступных для удаления запусков.`,
    ));
    return;
  }
  const count = runCount(ids.length, ui);
  const action = ui('Delete', 'Удалить');
  const answer = await window.showWarningMessage(ui(
    `Delete ${count} and associated logs from ${folder.name}?`,
    `Удалить ${count} и связанные журналы из проекта «${folder.name}»?`,
  ), { modal: true }, action);
  if (answer !== action) return;
  const removed = await cliInput(folder, [...args, '--apply', '--ids-stdin'], JSON.stringify(ids));
  window.setStatusBarMessage(ui(
    `Runfader · ${folder.name} · Deleted ${runCount(removed.length, ui)}`,
    `Runfader · ${folder.name} · Удалено запусков: ${removed.length}`,
  ), 5000);
}

module.exports = { historyTasks, runCount, clearHistory };
