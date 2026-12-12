// All process decisions are made by the native binary. The editor only
// renders a snapshot, then returns its token when the developer confirms.
function planLines(plan, ui) {
  return plan.steps.map((step) => {
    const { name, id, action, shared_with, blocked, force_after_ms } = step;
    const descriptions = {
      stop:
        force_after_ms === 'never'
          ? ui('Stop · wait until exit', 'Остановить · ждать завершения')
          : force_after_ms === 0
            ? ui('Force stop immediately', 'Завершить принудительно')
            : ui('Stop', 'Остановить') +
              (force_after_ms == null ? '' : ' · ' + force_after_ms + ' ' + ui('ms', 'мс')),
      shared: ui('Keep · shared with ', 'Оставить · используют ') + shared_with.join(', '),
      independent: ui('Keep · independent', 'Оставить · независимый запуск'),
      finished: ui('Release · already finished', 'Отвязать · уже завершён'),
      blocked: ui('Blocked · ', 'Недоступно · ') + blocked,
      recover: ui('Mark lost run stopped', 'Отметить потерянный запуск остановленным'),
    };
    return [descriptions[action] || action, name, id, step.pinned ? ui('Pinned', 'Закреплено') : '']
      .filter(Boolean)
      .join('  ·  ');
  });
}
function describeHealth(check, ui) {
  const result =
    check.ready == null
      ? ui('No probe configured', 'Проверка не настроена')
      : check.ready
        ? ui('Ready', 'Готов')
        : ui('Not ready', 'Не готов');
  return [
    result,
    check.status,
    check.address,
    check.http_status != null ? 'HTTP ' + check.http_status : null,
    check.elapsed_ms != null ? check.elapsed_ms + ' ' + ui('ms', 'мс') : null,
    check.error,
  ]
    .filter(Boolean)
    .join(' · ');
}
function explainLines(info, ui) {
  const r = info.run || {};
  const lines = [];
  const put = (label, value) => {
    if (value != null && value !== '') lines.push(label + '  ' + value);
  };
  put(ui('Run', 'Запуск'), [r.name || info.service, r.id, r.status].filter(Boolean).join(' · '));
  put(
    ui('Started by', 'Запустил'),
    [r.client || r.actor, r.owner, r.reason].filter(Boolean).join(' · '),
  );
  if (r.adopted)
    put(
      ui('Adopted from', 'Передан от'),
      r.adopted.owner || r.adopted.client || ui('agent', 'агента'),
    );
  put(ui('Groups', 'Группы'), r.groups?.join(', '));
  put(ui('Needs', 'Зависит от'), info.dependencies?.join(', '));
  put(ui('Used by', 'Нужен для'), info.dependents?.join(', '));
  for (const edge of info.runtime_links || [])
    put(ui('Runtime link', 'Рабочая связь'), edge.from + ' → ' + edge.to + ' · ' + edge.label);
  put(ui('Listening', 'Слушает'), r.ports?.join(', '));
  put(ui('Reserved', 'Зарезервировано'), r.reserved_ports?.join(', '));
  put(ui('URLs from log', 'Адреса из лога'), r.urls?.join(', '));
  if (r.probe)
    put(
      ui('Probe', 'Проверка'),
      (r.probe.http ? 'HTTP' : 'TCP') + ' · ' + r.probe.port + (r.probe.http?.path || ''),
    );
  if (r.pinned) lines.push(ui('Pinned for human control', 'Закреплён за разработчиком'));
  if (r.lifetime?.stop_with_session)
    lines.push(ui('Stops when the MCP session ends', 'Остановится при закрытии сессии MCP'));
  if (r.lifetime?.ttl) put('TTL', r.lifetime.ttl + ' ' + ui('s', 'с'));
  if (r.pending_restart)
    put(
      ui('Restart pending', 'Ожидает перезапуска'),
      r.pending_restart.owner || r.pending_restart.actor,
    );
  if (r.recovery)
    put(ui('Retries', 'Повторные запуски'), r.recovery.retries + '/' + r.recovery.max_retries);
  if (r.force_after_ms != null)
    put(
      ui('On stop', 'При остановке'),
      r.force_after_ms === 'never'
        ? ui('Wait until exit', 'Ждать завершения')
        : r.force_after_ms + ' ' + ui('ms', 'мс'),
    );
  put(ui('Error', 'Ошибка'), r.error);
  put(ui('Log warning', 'Проблема журнала'), r.log_warning?.message);
  if (info.down)
    lines.push('', ui('Shutdown order', 'Порядок остановки'), ...planLines(info.down, ui));
  return lines;
}
function doctorLines(report, ui) {
  const { active, records, protected: kept, record_bytes: bytes, issues } = report;
  return [
    ui('Active', 'Активных') +
      ' ' +
      active +
      ' · ' +
      ui('Records', 'Записей') +
      ' ' +
      records +
      ' · ' +
      ui('Protected', 'Защищено') +
      ' ' +
      kept +
      ' · ' +
      (bytes / 1048576).toFixed(1) +
      ' ' +
      ui('MiB', 'МиБ'),
    '',
    ...(issues.length
      ? issues.map((i) => i.target + '  ·  ' + i.code + '  ·  ' + i.message)
      : [ui('No problems found', 'Проблем не найдено')]),
  ];
}
module.exports = { planLines, explainLines, doctorLines, describeHealth };
