// All demo transitions are browser-local. This page never connects to Runfader.
(() => {
  const by = (id) => document.getElementById(id);
  const local = [...document.querySelectorAll('[data-ru]')].map((element) => ({
    element,
    en: element.textContent,
    ru: element.dataset.ru,
  }));
  let ru = (new URLSearchParams(location.search).get('lang') || navigator.language).startsWith('ru');
  const t = (en, translated) => (ru ? translated : en);
  let owned = false;
  let closed = false;

  function demo() {
    const kept = owned && closed;
    const running = t('Running', 'Работает');
    const stopped = t('Stopped', 'Остановлен');
    by('session').classList.toggle('off', closed);
    by('session').lastElementChild.textContent = closed
      ? t('Disconnected', 'Сессия закрыта')
      : t('MCP session', 'Сессия MCP');
    const preview = by('preview');
    preview.classList.toggle('kept', owned);
    preview.classList.toggle('ready', kept);
    preview.classList.toggle('off', closed && !owned);
    preview.querySelector('.state span').textContent = kept
      ? 'HTTP 200'
      : owned
        ? t('Pinned', 'Закреплено')
        : closed
          ? stopped
          : running;
    by('watcher').classList.toggle('off', closed);
    by('watcher').querySelector('.state span').textContent = closed ? stopped : running;
    by('outcome').textContent = kept
      ? t(
          'Your preview still answers on port 5173. Same PID, same server. The watcher stopped.',
          'Превью отвечает на порту 5173. PID не изменился. Второй процесс завершён.',
        )
      : closed
        ? t(
            'Both processes stopped. Reset the demo and take over the preview before disconnecting.',
            'Оба процесса остановлены. Начните заново и заберите превью до отключения.',
          )
        : owned
          ? t(
              'You now own the preview. End the session to see which process stays up.',
              'Превью под вашим управлением. Завершите сессию и посмотрите, какой процесс останется.',
            )
          : t(
              'Both runs are temporary. Take over the preview, then end the session.',
              'Оба процесса временные. Заберите превью себе и завершите сессию.',
            );
    by('take').disabled = owned || closed;
    by('take').textContent = owned
      ? t('Preview pinned', 'Закреплено')
      : t('Take over preview', 'Забрать превью');
    by('end').disabled = closed;
    by('end').classList.toggle('next', owned && !closed);
    by('reset').classList.toggle('next', closed);
  }

  by('take').onclick = () => {
    owned = true;
    demo();
    by('end').focus({ preventScroll: true });
  };
  by('end').onclick = () => {
    closed = true;
    demo();
    by('reset').focus({ preventScroll: true });
  };
  by('reset').onclick = () => {
    owned = closed = false;
    demo();
    by('take').focus({ preventScroll: true });
  };

  const films = document.querySelectorAll('[data-film]');
  const play = by('play');
  const currentFilm = () => document.querySelector('video:not([hidden])');
  function offerPlayback() {
    const video = currentFilm();
    play.hidden = !video.paused || (video.currentTime > 0 && !video.ended);
    video.controls = play.hidden;
  }
  for (const video of document.querySelectorAll('video')) {
    video.addEventListener('ended', offerPlayback);
  }
  play.onclick = async () => {
    const video = currentFilm();
    play.hidden = true;
    video.controls = true;
    video.focus({ preventScroll: true });
    try {
      await video.play();
    } catch {
      offerPlayback();
    }
  };
  offerPlayback();
  for (const button of films) {
    button.onclick = () => {
      for (const other of films) {
        const video = by(other.getAttribute('aria-controls'));
        const active = other === button;
        if (!active) video.pause();
        video.hidden = !active;
        other.setAttribute('aria-pressed', String(active));
        if (active) by('open-film').href = video.src;
      }
      offerPlayback();
    };
  }

  const cases = document.querySelectorAll('[data-case]');
  const measures = document.querySelectorAll('#token-chart .measure');
  function compare(button) {
    for (const other of cases) other.setAttribute('aria-pressed', String(other === button));
    const scenario = button.dataset.case;
    const counts = button.dataset.counts.split(' ').map(Number);
    const [full, filtered, mcp] = counts;
    const task = {
      error: t('Failure on line 60 of 120', 'Ошибка в строке 60 из 120'),
      small: t('Failure on line 4 of 8', 'Ошибка в строке 4 из 8'),
      short: t('One test passed', 'Один тест пройден'),
      group: t('Which worker failed?', 'Какой процесс упал?'),
    };
    by('token-task').textContent = task[scenario];
    by('token-tool').textContent = scenario === 'group' ? 'up' : 'check';
    measures.forEach((row, i) => {
      row.querySelector('strong').textContent = counts[i].toLocaleString(ru ? 'ru' : 'en');
      row.querySelector('i').style.width = `${(100 * counts[i]) / Math.max(...counts)}%`;
    });
    const saving = Math.round(100 * (1 - mcp / full));
    by('token-delta').textContent =
      scenario === 'short'
        ? t(
            `The shell wins on one line. Runfader uses ${mcp - full} extra tokens and returns a run ID.`,
            `Для одной строки выгоднее обычная команда. Runfader тратит на ${mcp - full} токенов больше и возвращает ID запуска.`,
          )
        : t(
            `Runfader uses ${saving}% fewer tokens than full output. The filter uses ${mcp - filtered} fewer tokens than Runfader.`,
            `Runfader экономит ${saving}% по сравнению с полным выводом. Фильтр тратит на ${mcp - filtered} токенов меньше, чем Runfader.`,
          );
    by('token-chart').hidden = false;
  }
  for (const button of cases) button.onclick = () => compare(button);

  const systems = document.querySelectorAll('[data-os]');
  function select(system) {
    for (const button of systems) button.setAttribute('aria-pressed', String(button.dataset.os === system));
    by('command').textContent = system === 'linux' ? './runfader tui --demo' : '.\\runfader.exe tui --demo';
    by('copy-note').textContent = '';
  }
  for (const button of systems) button.onclick = () => select(button.dataset.os);
  select(/Linux/.test(navigator.platform) ? 'linux' : 'win');
  by('copy-command').onclick = async () => {
    const command = by('command');
    try {
      await navigator.clipboard.writeText(command.textContent);
      by('copy-note').textContent = t('Command copied', 'Команда скопирована');
    } catch {
      const selection = window.getSelection();
      selection.selectAllChildren(command);
      by('copy-note').textContent = t('Press Ctrl+C to copy', 'Нажмите Ctrl+C для копирования');
    }
  };

  function language() {
    document.documentElement.lang = ru ? 'ru' : 'en';
    document.title = t(
      'Runfader · Local processes for developers and coding agents',
      'Runfader · Локальные процессы разработчиков и ИИ-агентов',
    );
    for (const entry of local) entry.element.textContent = ru ? entry.ru : entry.en;
    by('language').textContent = ru ? 'EN' : 'RU';
    by('language').setAttribute('aria-label', t('Переключить на русский язык', 'Switch to English'));
    by('reset').title = t('Reset demo', 'Повторить демо');
    by('reset').setAttribute('aria-label', by('reset').title);
    by('copy-command').setAttribute('aria-label', t('Copy command', 'Скопировать команду'));
    by('sandbox').setAttribute(
      'aria-label',
      t('Runfader interactive example', 'Интерактивный пример Runfader'),
    );
    by('editor-film').setAttribute(
      'aria-label',
      t('Take over a preview in VS Code', 'Передача превью в VS Code'),
    );
    by('terminal-film').setAttribute(
      'aria-label',
      t('Review a group shutdown in the terminal', 'Остановка группы в терминале'),
    );
    by('copy-note').textContent = '';
    compare(document.querySelector('[data-case][aria-pressed="true"]'));
    demo();
  }
  by('language').onclick = () => {
    ru = !ru;
    language();
  };
  language();
})();
