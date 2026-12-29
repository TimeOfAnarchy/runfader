const { spawn } = require('node:child_process');
const { createInterface } = require('node:readline');

// One pipe per busy project. The native reader is strictly FIFO and holds
// no log, project or supervisor locks while waiting for the next request.
function observers(binary, optionsFor) {
  const readers = new Map();
  let closed = false;

  function open(folder, key) {
    const child = spawn(binary, ['--project', folder.uri.fsPath, 'observe'], {
      ...optionsFor(folder),
      windowsHide: true,
      // This reader needs only pipes, unlike the supervisor's Ctrl+C console.
      // Keep the child referenced. Closing stdin on host exit ends the loop.
      detached: process.platform === 'win32',
      stdio: ['pipe', 'pipe', 'ignore'],
    });
    const pending = [];
    let idle, stopped = false;
    function stop(error = new Error('Runfader reader closed')) {
      if (stopped) return;
      stopped = true;
      clearTimeout(idle);
      readers.delete(key);
      for (const request of pending.splice(0)) {
        clearTimeout(request.timer);
        request.reject(error);
      }
      child.stdin.destroy();
      if (child.exitCode === null && child.signalCode === null) child.kill();
    }

    child.on('error', stop);
    child.on('close', () => stop());
    child.stdin.on('error', stop);
    const lines = createInterface({ input: child.stdout });
    lines.on('error', stop);
    lines.on('line', (line) => {
      if (!pending.length) return stop(new Error('Unexpected Runfader response'));
      let data;
      try {
        data = JSON.parse(line);
        if (!data || typeof data !== 'object') throw new Error('Invalid Runfader response');
      } catch (error) {
        return stop(error);
      }
      const request = pending.shift();
      clearTimeout(request.timer);
      if (data.error) request.reject(new Error(data.error));
      else request.resolve(data);
      if (!pending.length) idle = setTimeout(stop, 5000);
    });

    const reader = {
      stop,
      read(message) {
        clearTimeout(idle);
        return new Promise((resolve, reject) => {
          const timer = setTimeout(() => stop(new Error('Runfader reader timed out')), 10000);
          pending.push({ resolve, reject, timer });
          child.stdin.write(message);
        });
      },
    };
    readers.set(key, reader);
    return reader;
  }

  return {
    async read(folder, message) {
      if (closed) throw new Error('Runfader reader closed');
      const line = JSON.stringify(message) + '\n';
      const key = folder.uri.toString();
      return (readers.get(key) || open(folder, key)).read(line);
    },
    close(key) {
      readers.get(key)?.stop();
    },
    dispose() {
      closed = true;
      for (const reader of readers.values()) reader.stop();
    },
  };
}
module.exports = { observers };
