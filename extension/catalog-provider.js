const net = require('node:net');
const fs = require('node:fs/promises');
const path = require('node:path');
const { randomBytes } = require('node:crypto');
const { snapshot } = require('./task-catalog');
const peers = require('./peers');

// Only task declarations cross this connection. Process control stays in Rust.
async function provide(folder, storage, peerDirectory) {
  const token = randomBytes(32).toString('hex');
  const proof = randomBytes(32).toString('hex');
  const challenge = peers.presence();
  let closed = false;
  const server = net.createServer((socket) => {
    socket.setTimeout(15000, () => socket.destroy());
    socket.on('error', () => socket.destroy());
    let request = '';
    function receive(chunk) {
      request += chunk;
      if (request.length > 65) {
        socket.destroy();
        return;
      }
      if (!request.endsWith('\n')) return;
      socket.off('data', receive);
      if (closed) return socket.destroy();
      if (request === challenge.question) {
        socket.end(challenge.answer);
        return;
      }
      if (request !== token + '\n') {
        socket.destroy();
        return;
      }
      socket.write(proof + '\n');
      snapshot(folder).then(
        (data) => socket.end(JSON.stringify(data) + '\n'),
        (error) => socket.end(JSON.stringify({ error: error.message }) + '\n'),
      );
    }
    socket.setEncoding('utf8');
    socket.on('data', receive);
  });
  const dir = path.join(storage, 'editors');
  await fs.mkdir(dir, { recursive: true, mode: 0o700 });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const file = path.join(dir, Date.now() + '-' + token.slice(0, 12) + '.json');
  try {
    await fs.writeFile(
      file,
      JSON.stringify({ port: server.address().port, token, proof }),
      { flag: 'wx', mode: 0o600 },
    );
  } catch (e) {
    server.close();
    throw e;
  }
  const unpublish =
    peerDirectory &&
    (await peers
      .announce(peerDirectory, folder, storage, server.address().port, challenge)
      .catch(() => undefined));
  return {
    async dispose() {
      if (closed) return;
      closed = true;
      server.close();
      await Promise.all([unpublish?.(), fs.unlink(file).catch(() => {})]);
    },
  };
}
module.exports = { provide };
