// An open editor advertises its trusted folder to other windows of the same
// VS Code profile. The existing loopback task provider answers a separate
// nonce. Probing this endpoint never invokes providers or executes commands.
const fs = require('node:fs/promises');
const path = require('node:path');
const net = require('node:net');
const { randomBytes } = require('node:crypto');

function presence() {
  return {
    question: '?' + randomBytes(16).toString('hex') + '\n',
    answer: randomBytes(24).toString('hex') + '\n',
  };
}
async function announce(directory, folder, storage, port, challenge) {
  await fs.mkdir(directory, { recursive: true, mode: 0o700 });
  const file = path.join(directory, randomBytes(16).toString('hex') + '.json');
  const entry = {
    ...challenge,
    port,
    pid: process.pid,
    storage,
    root: folder.uri.fsPath,
    name: folder.name,
  };
  await fs.writeFile(file, JSON.stringify(entry), { flag: 'wx', mode: 0o600 });
  return () => fs.unlink(file).catch(() => {});
}
function alive(peer) {
  return new Promise((resolve) => {
    const socket = net.createConnection({ host: '127.0.0.1', port: peer.port });
    let data = '';
    const finish = (value) => {
      clearTimeout(timer);
      socket.destroy();
      resolve(value);
    };
    const timer = setTimeout(() => finish(false), 500);
    socket.on('error', () => finish(false));
    socket.once('close', () => finish(false));
    socket.once('connect', () => socket.write(peer.question));
    socket.on('data', (bytes) => {
      data += bytes.toString('utf8');
      if (data.length >= peer.answer.length || !peer.answer.startsWith(data))
        finish(data === peer.answer);
    });
  });
}
async function readPeer(directory, file) {
  if (!/^[a-f0-9]{32}\.json$/.test(file)) return;
  const full = path.join(directory, file);
  try {
    const meta = await fs.lstat(full);
    if (!meta.isFile() || meta.size > 32768) return;
    const entry = JSON.parse(await fs.readFile(full, 'utf8'));
    if (
      !Number.isInteger(entry.port) ||
      !Number.isInteger(entry.pid) ||
      entry.pid <= 0 ||
      entry.port < 1 ||
      entry.port > 65535 ||
      !path.isAbsolute(entry.root) ||
      !path.isAbsolute(entry.storage) ||
      typeof entry.name !== 'string' ||
      !/^\?[a-f0-9]{32}\n$/.test(entry.question) ||
      !/^[a-f0-9]{48}\n$/.test(entry.answer)
    )
      return;
    process.kill(entry.pid, 0);
    return entry;
  } catch {
    return;
  }
}
async function discover(directory, local, makeFolder, location) {
  if (!directory) return [];
  const names = await fs.readdir(directory).catch(() => []);
  const key = (root) => process.platform === 'win32' ? root.toLowerCase() : root;
  const seen = new Set(local.map((folder) => key(folder.uri.fsPath)));
  const found = [];
  // Bound connect attempts even after a crash leaves stale registrations.
  for (let i = 0; i < names.length; i += 8) {
    const rows = await Promise.all(
      names.slice(i, i + 8).map(async (file) => {
        const peer = await readPeer(directory, file);
        if (!peer || seen.has(key(peer.root)) || !(await alive(peer))) return;
        try {
          const folder = makeFolder(peer);
          if ((await location(folder)) !== peer.storage) return;
          return folder;
        } catch {
          return;
        }
      }),
    );
    for (const folder of rows)
      if (folder && !seen.has(key(folder.uri.fsPath))) {
        seen.add(key(folder.uri.fsPath));
        found.push(folder);
      }
  }
  return found.sort((a, b) => a.uri.fsPath.localeCompare(b.uri.fsPath));
}
module.exports = { presence, announce, alive, discover };
