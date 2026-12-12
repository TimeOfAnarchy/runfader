"use strict";
const host = acquireVsCodeApi(),
  by = (id) => document.getElementById(id);
const ru = document.documentElement.lang === "ru";
const words = {
  pick: ["Run a task…", "Запустить задачу…"],
  all: ["All projects", "Все проекты"],
  otherWindow: ["Other window", "Другое окно"],
  useOwner: ["Use this project's own window", "Откройте исходное окно проекта"],
  connect: ["Connect agent…", "Подключить агента…"],
  demo: ["Try live demo", "Открыть демо"],
  sample: ["Measuring…", "Измерение…"],
  partialData: ["Partial data", "Неполные данные"],
  processes: ["Processes", "Процессы"],
  stopAgents: ["Stop agent runs", "Остановить задачи агентов"],
  doctor: ["Diagnose", "Диагностика"],
  health: ["Check health", "Проверить"],
  open: ["Open in browser", "Открыть в браузере"],
  explain: ["Explain run", "Владелец и связи"],
  adopt: ["Take over", "Забрать себе"],
  cancelRestart: ["Cancel restart", "Отменить перезапуск"],
  retry: ["Retry scheduled", "Ожидает повтора"],
  attempts: ["Retries", "Повторы"],
  ready: ["Ready", "Готов"],
  unready: ["Not ready", "Не готов"],
  reserved: ["Reserved TCP", "Заявлены порты"],
  needs: ["Needs", "Зависит от"],
  usedBy: ["Used by", "Нужен для"],
  sessionLife: ["Until disconnect", "До закрытия сессии"],
  expires: ["Lifetime", "Срок работы"],
  adopted: ["Taken over from", "Передан от"],
  logWarning: ["Log warning", "Проблема журнала"],
  map: ["Process map", "Карта процессов"],
  launch: ["Launch dependency", "Зависимость запуска"],
  runtime: ["Runtime links", "Рабочие связи"],
  empty: ["No processes yet", "Пока нет процессов"],
  emptyHelp: [
    "Run a project task or try an isolated example.",
    "Запустите задачу проекта или откройте отдельное демо.",
  ],
  group: ["Group", "Группа"],
  service: ["Service", "Сервис"],
  run: ["Run", "Запуск"],
  running: ["Running", "Работает"],
  partial: ["Partial", "Частично"],
  starting: ["Starting", "Запускается"],
  stopping: ["Stopping…", "Завершается…"],
  elapsed: ["Stopping for", "Завершается"],
  onStop: ["On stop", "При остановке"],
  signal: ["Send signal", "Штатный сигнал"],
  unlimited: ["wait until exit", "ждать завершения"],
  immediate: ["Terminate immediately", "Завершить сразу"],
  error: ["Details", "Подробности"],
  idle: ["Idle", "Остановлено"],
  failed: ["Failed", "Ошибка"],
  stopped: ["Stopped", "Остановлено"],
  exited: ["Exited", "Завершено"],
  lost: ["Lost", "Связь потеряна"],
  start: ["Start", "Запустить"],
  down: ["Review shutdown…", "План остановки…"],
  stop: ["Stop", "Остановить"],
  force: ["Force stop", "Завершить принудительно"],
  restart: ["Restart", "Перезапустить"],
  crossfade: ["Crossfade", "Кроссфейд"],
  logs: ["Logs", "Журнал"],
  owner: ["Started by", "Запустил"],
  session: ["Session", "Сессия"],
  reason: ["Launch reason", "Цель запуска"],
  task: ["Task", "Задача"],
  exit: ["Exit code", "Код выхода"],
  active: ["Running processes", "Активные процессы"],
  groups: ["Groups", "Группы"],
  pin: ["Pinned", "Закреплено"],
  human: ["Developer", "Разработчик"],
  agent: ["Agent", "Агент"],
};
const tr = (x) => words[x]?.[ru ? 1 : 0] || x;
if (ru) {
  by("projects").setAttribute("aria-label", "Проект");
  by("inspect").setAttribute("aria-label", "Выбранный узел");
  by("resources").setAttribute("aria-label", "Ресурсы дерева процессов");
}
for (const el of document.querySelectorAll("[data-i]"))
  el.textContent = tr(el.dataset.i);
const ns = "http://www.w3.org/2000/svg";
function svg(tag, attrs = {}) {
  const el = document.createElementNS(ns, tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
  return el;
}
function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
}
const saved = host.getState() || {};
const pending = new Set();
const probes = new Map();
const readings = new Map();
const charts = new Map();
let advancing = false;
let complete,
  demo,
  scope = saved.scope || "";
const actionKey = (id, action) => JSON.stringify([id, action]);
let graph = { nodes: [], edges: [] },
  selected = saved.selected,
  fingerprint = "";
by("runtime").checked = saved.runtime !== false;
function save() {
  host.setState({ selected, scope, runtime: by("runtime").checked });
}
const request = (type) => host.postMessage({ type, folderKey: scope });
by("pick").onclick = () => request("pick");
by("doctor").onclick = () => request("doctor");
by("connect").onclick = () => request("connect");
by("try-demo").onclick = () => request("tryDemo");
by("show-all").onclick = () => request("showAll");
by("stop-agent-runs").onclick = () => request("stopAgentRuns");
by("projects").onchange = (e) => {
  scope = e.target.value;
  present();
  save();
};
by("next-step").onclick = () => {
  if (!demo || advancing) return;
  advancing = true;
  by("next-step").disabled = true;
  host.postMessage({ type: "demoStep", step: demo.step });
};
by("runtime").onchange = () => {
  save();
  draw();
};
function select(id, focus = false) {
  selected = id;
  save();
  draw();
  if (focus) document.getElementById("card-" + id)?.focus();
}
function layoutProject(graph) {
  const children = new Map(graph.nodes.map((n) => [n.id, []])),
    degree = new Map(graph.nodes.map((n) => [n.id, 0]));
  for (const e of graph.edges.filter((e) => e.type === "dependency")) {
    children.get(e.from).push(e.to);
    degree.set(e.to, degree.get(e.to) + 1);
  }
  const rank = new Map(),
    queue = graph.nodes.filter((n) => !degree.get(n.id)).map((n) => n.id);
  for (const id of queue) {
    for (const dep of children.get(id)) {
      rank.set(dep, Math.max(rank.get(dep) || 0, (rank.get(id) || 0) + 1));
      degree.set(dep, degree.get(dep) - 1);
      if (!degree.get(dep)) queue.push(dep);
    }
  }
  const cols = [];
  for (const id of queue) {
    (cols[rank.get(id) || 0] ??= []).push(id);
  }
  const height = Math.max(...cols.map((c) => c.length), 1) * 80 + 20;
  const w = 202,
    gap = 56,
    points = new Map();
  cols.forEach((col, index) =>
    col.forEach((id, i) =>
      points.set(id, {
        x: 16 + index * (w + gap),
        y: Math.round((height - col.length * 80) / 2 + i * 80 + 7),
        bottom: height - 7,
      }),
    ),
  );
  return {
    points,
    width: Math.max(1, cols.length) * (w + gap) - gap + 32,
    height,
    w,
  };
}
function layout() {
  if (!graph.projects) return { ...layoutProject(graph), headings: [] };
  const points = new Map(),
    headings = [];
  let height = 0,
    width = 0,
    w = 0;
  for (const project of graph.projects) {
    const nodes = graph.nodes.filter((n) => n.project === project.key);
    const ids = new Set(nodes.map((n) => n.id));
    const lane = layoutProject({ nodes, edges: graph.edges.filter((e) => ids.has(e.from)) });
    headings.push({
      y: height,
      label: projectLabel(project),
      empty: !nodes.length,
      failed: project.error,
    });
    height += 34;
    for (const [id, pt] of lane.points)
      points.set(id, { x: pt.x, y: pt.y + height, bottom: pt.bottom + height });
    height += nodes.length ? lane.height : 12;
    width = Math.max(width, lane.width);
    w = lane.w;
  }
  return { points, width, height, w, headings };
}
function glyph(group) {
  const icon = svg("svg", {
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    "stroke-width": 1.65,
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
  });
  icon.append(
    svg("path", {
      d: group
        ? "M3 8l9-5 9 5-9 5z M3 12l9 5 9-5 M3 16l9 5 9-5"
        : "M3 5h18v14H3z M7 10l3 2-3 2 M13 15h4",
    }),
  );
  return icon;
}
function draw() {
  const retain = document.activeElement.closest?.(".node")?.id;
  const { points, width, height, w, headings } = layout(),
    canvas = by("canvas"),
    cards = by("cards"),
    wires = by("wires");
  const showLanes = headings.length > 0;
  by("empty").hidden = graph.nodes.length > 0 || showLanes;
  canvas.hidden = !graph.nodes.length && !showLanes;
  const layoutWidth = Math.max(width, canvas.parentElement.clientWidth);
  for (const pt of points.values()) pt.x += Math.floor((layoutWidth - width) / 2);
  canvas.style.width = layoutWidth + "px";
  canvas.style.height = height + "px";
  cards.replaceChildren();
  wires.replaceChildren();
  for (const group of headings) {
    const suffix = group.failed ? tr("error") : group.empty ? tr("empty") : "";
    const lane = el("div", "lane");
    lane.append(el("span", "", [group.label, suffix].filter(Boolean).join(" · ")));
    lane.title = group.label;
    lane.style.top = group.y + "px";
    cards.append(lane);
  }
  for (const edge of graph.edges) {
    if (edge.type === "runtime" && !by("runtime").checked) continue;
    const a = points.get(edge.from),
      b = points.get(edge.to);
    if (!a || !b) continue;
    const y = a.y + 33,
      y2 = b.y + 33;
    let d;
    if (b.x - a.x > w * 2) {
      // Route a long edge under intermediate columns instead of through a card.
      const x = a.x + w,
        to = b.x,
        base = a.bottom;
      d = `M${x} ${y} C${x + 26} ${y} ${x + 16} ${base} ${x + 44} ${base} H${to - 44} C${to - 16} ${base} ${to - 26} ${y2} ${to} ${y2}`;
    } else if (b.x > a.x) {
      const x = a.x + w,
        x2 = b.x,
        mid = (x + x2) / 2;
      d =
        "M" +
        x +
        " " +
        y +
        " C" +
        mid +
        " " +
        y +
        " " +
        mid +
        " " +
        y2 +
        " " +
        x2 +
        " " +
        y2;
    } else if (b.x === a.x) {
      const x = a.x + w;
      d =
        "M" +
        x +
        " " +
        (y - 4) +
        " C" +
        (x + 19) +
        " " +
        (y - 4) +
        " " +
        (x + 19) +
        " " +
        (y2 + 4) +
        " " +
        x +
        " " +
        (y2 + 4);
    } else {
      const x = a.x,
        x2 = b.x + w,
        mid = (x + x2) / 2;
      d =
        "M" +
        x +
        " " +
        y +
        " C" +
        mid +
        " " +
        y +
        " " +
        mid +
        " " +
        y2 +
        " " +
        x2 +
        " " +
        y2;
    }
    wires.append(
      svg("path", {
        d,
        class:
          "wire " +
          edge.type +
          ([edge.from, edge.to].includes(selected) ? " related" : ""),
      }),
    );
  }
  for (const node of graph.nodes) {
    const pt = points.get(node.id);
    if (!pt) continue;
    const button = el("button", "node " + node.kind + " " + node.status);
    button.id = "card-" + node.id;
    button.title = node.label;
    button.setAttribute("aria-pressed", String(node.id === selected));
    Object.assign(button.style, {
      left: pt.x + "px",
      top: pt.y + "px",
      width: w + "px",
    });
    const badge = el("span", "badge");
    badge.append(glyph(node.kind === "group"));
    const copy = el("span", "copy"),
      status = el("small");
    status.append(
      el("i", "dot"),
      node.kind === "group"
        ? node.active + " / " + node.total + " · " + tr(node.status)
        : tr(node.run?.recovery?.next_retry_ms ? "retry" : node.status),
    );
    copy.append(el("strong", "", node.label), status);
    if (node.run?.pid) copy.append(el("small", "usage", tr("sample")));
    button.append(badge, copy);
    button.onclick = () => select(node.id, true);
    cards.append(button);
  }
  if (retain) document.getElementById(retain)?.focus({ preventScroll: true });
  updateCards();
  inspect();
}
function inspect() {
  const n = graph.nodes.find((n) => n.id === selected);
  by("inspect").hidden = !n;
  if (!n) return;
  const folder = complete?.projects?.find((p) => p.key === n.project);
  by("kind").textContent = [folder && projectLabel(folder), tr(n.kind)].filter(Boolean).join(" · ");
  by("label").textContent = n.label;
  updateMeters(n);
  by("description").textContent = n.description || "";
  const facts = by("facts");
  facts.replaceChildren();
  const result = probes.get(n.id);
  const probe = by("probe");
  probe.hidden = !n.run?.probe || n.status !== "running";
  if (!probe.hidden) {
    const config = n.run.probe;
    const port = n.run.crossfade?.port || config.port;
    probe.className = result ? (result.ready ? "ok" : "bad") : "";
    probe.textContent = [
      result && tr(result.ready ? "ready" : "unready"),
      config.http ? "HTTP" : "TCP",
      "127.0.0.1:" + port + (config.http?.path || ""),
      result?.http_status,
      result && result.elapsed_ms + (ru ? " мс" : " ms"),
      result && new Date(result.checked_ms).toLocaleTimeString(ru ? "ru" : "en"),
      result?.error,
    ].filter(Boolean).join(" · ");
  }
  function fact(k, v, tooltip) {
    if (v == null) return;
    const box = el("div", k);
    if (tooltip) box.title = tooltip;
    box.append(el("dt", "", tr(k)), el("dd", "", v));
    facts.append(box);
  }
  fact("task", n.task);
  fact("PID", n.run?.pid);
  if (n.run?.reserved_ports?.length) fact("reserved", n.run.reserved_ports.join(", "));
  if (n.run?.groups?.length) fact("groups", n.run.groups.join(", "));
  const launches = graph.edges.filter((e) => e.type === "dependency");
  const name = (id) => graph.nodes.find((n) => n.id === id)?.label || id;
  const needs = launches.filter((e) => e.from === n.id).map((e) => name(e.to));
  const usedBy = launches.filter((e) => e.to === n.id).map((e) => name(e.from));
  if (needs.length) fact("needs", needs.join(", "));
  if (usedBy.length) fact("usedBy", usedBy.join(", "));
  if (n.run?.owner) fact("owner", tr(n.run.owner));
  const sessionId = n.run?.session;
  fact("session", sessionId?.startsWith("mcp-") ? sessionId.slice(0, 12) + "…" : sessionId, sessionId);
  fact("reason", n.run?.reason);
  if (n.run?.adopted) {
    const { owner, client } = n.run.adopted;
    const short = owner?.startsWith("mcp-") ? owner.slice(0, 12) + "…" : owner;
    fact("adopted", client || short || tr("agent"), owner);
  }
  if (n.run?.lifetime) {
    const { ttl, stop_with_session: session } = n.run.lifetime;
    fact("expires", [ttl && ttl + (ru ? " с" : " s"), session && tr("sessionLife")].filter(Boolean).join(" · "));
  }
  if (n.run?.recovery) {
    const r = n.run.recovery;
    fact("attempts", r.retries + " / " + r.max_retries);
    if (r.next_retry_ms) fact("retry", new Date(r.next_retry_ms).toLocaleTimeString());
  }
  if (n.run?.log_warning) fact("logWarning", n.run.log_warning.message);
  fact("exit", n.run?.exit);
  fact("error", n.run?.error);
  if (n.run?.shutdown && ["running", "starting", "stopping"].includes(n.status)) {
    const { argv, force_after_ms: ms } = n.run.shutdown;
    const action = argv ? argv.join(" ") : tr("signal");
    const deadline = ms === "never" ? tr("unlimited")
      : (ru ? "принудительно через " : "force after ") +
        (ms / 1000).toLocaleString(ru ? "ru" : "en") + (ru ? " с" : " s");
    fact("onStop", ms === 0 ? tr("immediate") : action + " · " + deadline);
  }
  if (n.status === "stopping" && n.run?.stoppingSince) {
    fact("elapsed", "");
    const time = facts.lastElementChild.lastElementChild;
    time.id = "stop-elapsed";
    time.dataset.since = n.run.stoppingSince;
    updateElapsed();
  }
  if (n.run?.pinned) fact("pin", "✓");
  const actions = by("actions");
  actions.replaceChildren();
  const secondary = by("secondary");
  secondary.replaceChildren();
  const commands =
    n.kind === "group"
      ? [
          ...(n.status !== "stopping" && (n.active < n.total || !n.claimed) ? ["start"] : []),
          ...(n.claimed ? ["down"] : []),
        ]
      : n.run
        ? [
            "logs",
            "explain",
            ...(n.run.probe && n.status === "running" ? ["health"] : []),
            ...(result?.url && result.ready && n.status === "running" ? ["open"] : []),
            ...(n.run.actor === "agent" && n.status === "running" &&
              (n.kind !== "run" || !n.run.crossfade) ? ["adopt"] : []),
            ...(n.run.pending_restart ? ["cancelRestart"] : []),
            ...(n.claimed && needs.length ? ["down"] : []),
            ...(["starting", "running"].includes(n.status)
              ? [...(n.kind === "run" && n.run.crossfade ? [] : ["restart"]),
                 ...(n.kind === "service" && n.status === "running" && n.run.crossfade ? ["crossfade"] : []),
                 "stop", ...(n.run.shutdown ? ["force"] : [])]
              : n.status === "stopping" ? (n.run.shutdown ? ["force"] : [])
              : n.kind === "service"
                ? ["start"]
                : ["restart"]),
          ]
        : ["start"];
  for (const action of commands) {
    if (demo && !["health", "logs", "open"].includes(action)) continue;
    const btn = el("button", action, tr(action));
    const key = actionKey(n.id, action);
    btn.disabled = pending.has(key);
    btn.onclick = () => {
      pending.add(key);
      inspect();
      host.postMessage({ type: "action", action, id: n.id, runId: n.run?.id });
    };
    const extra = ["explain", "adopt"].includes(action) || (action === "force" && n.status !== "stopping");
    (extra ? secondary : actions).append(btn);
  }
  const links = by("relations");
  links.replaceChildren();
  for (const e of graph.edges.filter(
    (e) => e.type === "runtime" && [e.from, e.to].includes(n.id),
  )) {
    const other = graph.nodes.find(
      (x) => x.id === (n.id === e.from ? e.to : e.from),
    );
    const btn = el(
      "button",
      "",
      (n.id === e.from ? "→ " : "← ") + other.label + " · " + e.label,
    );
    btn.onclick = () => select(other.id, true);
    links.append(btn);
  }
}
function updateElapsed() {
  const el = by("stop-elapsed");
  if (el) el.textContent = Math.max(0, Math.floor((Date.now() - Number(el.dataset.since)) / 1000)) + (ru ? " с" : " s");
}
window.setInterval(updateElapsed, 1000);
function formatCPU(n) {
  return n == null ? "—" : n.toFixed(1) + "%";
}
function formatRAM(n) {
  if (n == null) return "—";
  return n >= 1073741824
    ? (n / 1073741824).toFixed(2) + (ru ? " ГиБ" : " GiB")
    : (n / 1048576).toFixed(1) + (ru ? " МиБ" : " MiB");
}
function updateCards() {
  for (const n of graph.nodes) {
    const target = by("card-" + n.id)?.querySelector(".usage");
    if (!target) continue;
    const r = readings.get(n.id);
    target.textContent = r
      ? (r.partial ? "≈ " : "") + formatCPU(r.cpu) + " · " + formatRAM(r.ram)
      : tr("sample");
    target.title = r?.partial ? tr("partialData") : "CPU · RAM";
  }
}
function spark(id, values, min) {
  const max = Math.max(min, ...values);
  by(id).setAttribute(
    "points",
    values
      .map((value, i) =>
        [160 - ((values.length - 1 - i) * 160) / 23, 30 - (28 * value) / max].join(","),
      )
      .join(" "),
  );
}
function updateMeters(n) {
  by("resources").hidden = !n?.run?.pid;
  if (!n?.run?.pid) return;
  const r = readings.get(n.id),
    series = charts.get(n.id) || [];
  by("cpu").textContent = formatCPU(r?.cpu);
  by("ram").textContent = formatRAM(r?.ram);
  by("sample-count").textContent = !r
    ? tr("sample")
    : [tr("processes") + " · " + r.count, r.partial && tr("partialData")]
        .filter(Boolean)
        .join(" · ");
  by("resources").title = ru
    ? "100% CPU соответствует одному ядру. Память суммируется по дереву процессов."
    : "100% CPU is one logical core. RAM sums resident memory across the process tree.";
  spark(
    "cpu-line",
    series.map((s) => s.cpu).filter((n) => n != null),
    100,
  );
  spark(
    "ram-line",
    series.map((s) => s.ram).filter((n) => n != null),
    1,
  );
}
function applyMetrics(rows) {
  readings.clear();
  const ids = new Map((complete?.nodes || []).map((n) => [n.id, n.run]));
  for (const row of rows) {
    const r = ids.get(row.id);
    if (!r?.pid || r.id !== row.runId || r.pid !== row.pid) continue;
    readings.set(row.id, row);
    const series = charts.get(row.id) || [];
    if (series.length && (series.at(-1).pid !== row.pid || series.at(-1).runId !== row.runId))
      series.length = 0;
    if (series.at(-1)?.sampled !== row.sampled) {
      series.push(row);
      if (series.length > 24) series.shift();
      charts.set(row.id, series);
    }
  }
  updateCards();
  updateMeters(graph.nodes.find((n) => n.id === selected));
}

function showGuide() {
  by("guide").hidden = !demo;
  document.querySelector(".project-actions").hidden = !!demo;
  if (!demo) return;
  const steps = ru
    ? {
        start: [
          "Запустите две задачи",
          "Во временной папке откроются сервер на 127.0.0.1 и воркер. При закрытии демо они остановятся.",
          "Запустить группу",
        ],
        share: [
          "Используйте тот же сервер",
          "У превью PID " + demo.pid + ". Подключите к нему вторую группу «Просмотр».",
          "Запустить «Просмотр»",
        ],
        release: [
          "Остановите только первую группу",
          "В плане проверьте, что воркер остановится, а превью останется доступно для «Просмотра».",
          "План остановки…",
        ],
        check: [
          "Проверьте превью",
          "Воркер остановлен. Убедитесь, что исходный процесс " +
            demo.pid +
            " сохранился и отвечает на HTTP-запросы.",
          "Проверить сервер",
        ],
        cleanup: [
          "Сервер отвечает · HTTP 200",
          "PID " + demo.pid + " не изменился. Остановите последнюю группу «Просмотр».",
          "Остановить превью",
        ],
        done: [
          "Демо завершено",
          "Обе задачи остановлены. Теперь можно попробовать карту на собственном проекте.",
          "Повторить",
        ],
        reset: [
          "Демо остановилось",
          "Тестовые процессы ограничены десятью минутами. Освободите группы перед повтором.",
          "Сбросить демо",
        ],
      }
    : {
        start: [
          "Start two tasks",
          "Run a loopback web server and a worker in a temporary project. Closing the demo stops both.",
          "Start Dev stack",
        ],
        share: [
          "Share the same preview",
          "The preview has PID " + demo.pid + ". Start Review to reuse it in a second group.",
          "Start Review",
        ],
        release: [
          "Stop just the first group",
          "Check that the plan stops the worker and keeps the preview for Review. Then apply it.",
          "Review shutdown…",
        ],
        check: [
          "Check the original preview",
          "The worker has stopped. Verify that PID " + demo.pid + " is still serving HTTP.",
          "Check preview",
        ],
        cleanup: [
          "Preview healthy · HTTP 200",
          "PID " +
            demo.pid +
            " stayed the same. Shut down the remaining group to release the server.",
          "Stop Review",
        ],
        done: [
          "Demo complete",
          "Both processes have stopped. Try the process map with your own project next.",
          "Try again",
        ],
        reset: [
          "The demo has stopped",
          "Demo processes expire after ten minutes. Release both groups before trying again.",
          "Reset demo",
        ],
      };
  const n = ["start", "share", "release", "check", "cleanup"].indexOf(demo.step);
  by("progress").textContent =
    (ru ? "ДЕМО" : "LIVE DEMO") + (n >= 0 ? "  /  " + (n + 1) + (ru ? " из 5" : " of 5") : "");
  const [title, hint, action] = steps[demo.step];
  by("step-title").textContent = title;
  by("step-hint").textContent = hint;
  by("next-step").textContent = action;
  by("next-step").disabled = advancing;
}
function projectLabel(project) {
  return project.external ? project.name + " · " + tr("otherWindow") : project.name;
}
function present() {
  const folder = complete.projects?.find((p) => p.key === scope);
  if (!folder) scope = "";
  by("show-all").hidden = !!complete.projects || !!demo;
  for (const id of ["pick", "connect"]) {
    const button = by(id);
    button.disabled = !!folder?.external;
    if (button.disabled) button.title = tr("useOwner");
    else button.removeAttribute("title");
  }
  if (folder) {
    const nodes = complete.nodes.filter((n) => n.project === scope);
    const ids = new Set(nodes.map((n) => n.id));
    graph = { nodes, edges: complete.edges.filter((e) => ids.has(e.from)) };
  } else graph = complete;
  if (demo) selected = demo.step === "release" ? "dev" : demo.step === "start" ? "dev" : "preview";
  if (!graph.nodes.some((n) => n.id === selected))
    selected = (
      graph.nodes.find(
        (n) =>
          n.kind === "group" && !graph.edges.some((e) => e.type === "dependency" && e.to === n.id),
      ) || graph.nodes[0]
    )?.id;
  by("active-count").textContent = graph.nodes.filter(
    (n) => n.kind !== "group" && ["running", "starting", "stopping"].includes(n.status),
  ).length;
  by("group-count").textContent = graph.nodes.filter((n) => n.kind === "group").length;
  by("summary").hidden = false;
  by("runtime").parentElement.hidden = !graph.edges.some((e) => e.type === "runtime");
  draw();
  if (demo && selected)
    by("card-" + selected)?.scrollIntoView({ block: "nearest", inline: "center" });
}
window.addEventListener("message", ({ data: m }) => {
  if (m.type === "metrics") {
    applyMetrics(m.readings);
    return;
  }
  if (m.type === "health") {
    const node = complete?.nodes.find((n) => n.id === m.id);
    if (node?.run?.id === m.runId && node.run.pid === m.pid && node.status === "running") {
      probes.set(m.id, m.result);
      if (selected === m.id) inspect();
    }
    return;
  }
  if (m.type === "settled") {
    pending.delete(actionKey(m.id, m.action));
    if (m.step !== undefined) {
      advancing = false;
      by("next-step").disabled = false;
    }
    inspect();
    return;
  }
  if (m.type === "error") {
    probes.clear();
    readings.clear();
    charts.clear();
    by("warning").textContent = m.message;
    by("warning").hidden = false;
    complete = graph = { nodes: [], edges: [] };
    fingerprint = "";
    by("summary").hidden = true;
    by("guide").hidden = true;
    by("runtime").parentElement.hidden = true;
    draw();
    return;
  }
  if (m.type !== "state") return;
  by("warning").hidden = !m.graph.warnings?.length;
  by("warning").textContent = (m.graph.warnings || []).map(w => w.id + " · " + w.error).join(" · ");
  by("project").textContent = m.project;
  demo = m.demo;
  showGuide();
  const stamp = JSON.stringify([m.graph, demo]);
  if (stamp === fingerprint) return;
  fingerprint = stamp;
  const nextRuns = new Map(m.graph.nodes.map((n) => [n.id, n.run]));
  for (const prev of complete?.nodes || []) {
    const next = nextRuns.get(prev.id);
    if (!next?.pid || next.pid !== prev.run?.pid || next.id !== prev.run?.id) {
      charts.delete(prev.id);
      readings.delete(prev.id);
      probes.delete(prev.id);
    }
  }
  complete = m.graph;
  const picker = by("projects");
  picker.hidden = !complete.projects;
  by("project").hidden = !picker.hidden;
  if (complete.projects) {
    picker.replaceChildren(
      new Option(tr("all") + " (" + complete.projects.length + ")", ""),
      ...complete.projects.map((p) => new Option(projectLabel(p), p.key)),
    );
    picker.value = complete.projects.some((p) => p.key === scope) ? scope : "";
  }
  present();
});
new ResizeObserver(() => {
  if (complete) draw();
}).observe(by("canvas").parentElement);
host.postMessage({ type: "ready" });
