const fs = require('node:fs/promises');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { once } = require('node:events');
const created = new Map();
const key = (root) => (process.platform === 'win32' ? root.toLowerCase() : root);

async function availablePort() {
  const socket = net.createServer().listen(0, '127.0.0.1');
  await once(socket, 'listening');
  const port = socket.address().port;
  await new Promise((resolve) => socket.close(resolve));
  return port;
}

async function newDemo(binary, ui) {
  const port = await availablePort();
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'runfader-walkthrough-'));
  created.set(key(dir), await fs.lstat(dir, { bigint: true }));
  const argv = (role) => [binary, 'demo-process', role, String(port)];
  const write = (file, object) =>
    fs.writeFile(path.join(dir, file), JSON.stringify(object, null, 2), { flag: 'wx' });
  try {
    await write('runfader.json', {
      services: {
        dev: { depends_on: ['worker'] },
        review: { depends_on: ['preview'] },
        worker: { argv: argv('worker'), depends_on: ['preview'] },
        preview: { argv: argv('preview'), ready_tcp: port, ready_http: { path: '/health' } },
      },
    });
    await write('runfader.map.json', {
      nodes: {
        dev: { label: ui('Dev stack', 'Разработка') },
        review: { label: ui('Review', 'Просмотр') },
        preview: { label: ui('Web preview', 'Веб-превью') },
        worker: { label: ui('Worker', 'Воркер') },
      },
    });
    return dir;
  } catch (error) {
    await removeProject(dir);
    throw error;
  }
}

function tutorial(graph, state) {
  const group = (id) => graph.nodes.find((n) => n.id === id)?.claimed;
  const preview = graph.nodes.find((n) => n.id === 'preview')?.run;
  const worker = graph.nodes.find((n) => n.id === 'worker')?.run;
  const step = group('dev')
    ? group('review')
      ? 'release'
      : 'share'
    : group('review')
      ? state.verified
        ? 'cleanup'
        : 'check'
      : state.done
        ? 'done'
        : 'start';
  if (
    (group('dev') || group('review')) &&
    (preview?.status !== 'running' ||
      preview.id !== state.id ||
      preview.pid !== state.pid ||
      (group('dev') && worker?.status !== 'running'))
  )
    return { step: 'reset' };
  return { step, pid: preview?.pid, port: preview?.probe?.port };
}

async function advance(folder, state, cli, previewDown) {
  const graph = await cli(folder, 'graph');
  const { step } = tutorial(graph, state);
  switch (step) {
    case 'start':
    case 'done': {
      const [preview] = await cli(folder, 'up', 'dev');
      Object.assign(state, { id: preview.id, pid: preview.pid, verified: false, done: false });
      break;
    }
    case 'share': {
      const [shared] = await cli(folder, 'up', 'review');
      if (shared.id !== state.id || shared.pid !== state.pid)
        throw Error('The preview was replaced. Restart the demo.');
      break;
    }
    case 'release':
      await previewDown(folder, 'dev');
      break;
    case 'check': {
      const r = await cli(folder, 'ps', state.id);
      const health = await cli(folder, 'health', state.id);
      if (!health.ready || r.pid !== state.pid)
        throw Error('The original preview is no longer ready.');
      state.verified = true;
      break;
    }
    case 'cleanup':
      await cli(folder, 'down', 'review');
      state.done = true;
      break;
    case 'reset': {
      for (const group of await cli(folder, 'groups')) await cli(folder, 'down', group);
      state.done = false;
      state.verified = false;
      break;
    }
  }
}

async function intact(root) {
  const original = created.get(key(root));
  if (!original) return false;
  const meta = await fs.lstat(root, { bigint: true }).catch((error) => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (meta?.isDirectory() && meta.dev === original.dev && meta.ino === original.ino) return true;
  created.delete(key(root));
  return false;
}

async function removeProject(root) {
  if (!(await intact(root))) return;
  await fs.rm(root, { recursive: true, maxRetries: 4, retryDelay: 100 });
  created.delete(key(root));
}

async function disposeDemo(folder, cli) {
  const root = folder.uri.fsPath;
  if (!(await intact(root))) return;
  // Only the demo's private state directory can be addressed by this CLI.
  for (const run of await cli(folder, 'ps', '--active-only'))
    await cli(folder, 'stop', run.id, '--force');
  if ((await cli(folder, 'ps', '--active-only')).length === 0) await removeProject(root);
}
module.exports = { newDemo, tutorial, advance, disposeDemo };
