const vscode = require('vscode');

// Forward only printable text and SGR. A program's clipboard, title, cursor
// and other terminal commands are data in this read-only viewer.
function sgrFilter() {
  let mode = 'text',
    params = '',
    cr = false;
  return (text) => {
    let out = '';
    for (const ch of text) {
      if (mode === 'string') {
        if (ch === '\x07' || ch === '\x9c') mode = 'text';
        else if (ch === '\x1b') mode = 'stringEsc';
        continue;
      }
      if (mode === 'stringEsc') {
        mode = ch === '\\' ? 'text' : ch === '\x1b' ? 'stringEsc' : 'string';
        continue;
      }
      if (ch === '\x1b') {
        mode = 'esc';
        continue;
      }
      if (mode === 'esc') {
        if (ch === '[') {
          mode = 'csi';
          params = '';
        } else if (']PX^_'.includes(ch)) mode = 'string';
        else mode = ch >= ' ' && ch <= '/' ? 'intermediate' : 'text';
        continue;
      }
      if (mode === 'intermediate') {
        if (ch > '/') mode = 'text';
        continue;
      }
      if (mode === 'csi') {
        if (ch >= '@' && ch <= '~') {
          if (ch === 'm' && params !== null && /^[0-9;:]*$/.test(params))
            out += '\x1b[' + params + 'm';
          mode = 'text';
        } else if (params !== null) {
          params = params.length < 128 ? params + ch : null;
        }
        continue;
      }
      if (ch === '\x9b') {
        mode = 'csi';
        params = '';
        continue;
      }
      if (['\x90', '\x98', '\x9d', '\x9e', '\x9f'].includes(ch)) {
        mode = 'string';
        continue;
      }
      if (ch === '\n') out += cr ? '\n' : '\r\n';
      else if (
        ch === '\r' ||
        ch === '\t' ||
        (ch >= ' ' && !(ch >= '\x7f' && ch <= '\x9f'))
      )
        out += ch;
      cr = ch === '\r';
    }
    return out;
  };
}
function colorLog(onClose) {
  let terminal,
    events,
    buffer = '',
    opened = false,
    filter = sgrFilter();
  function write(text) {
    if (opened) events.fire(text);
    else buffer += text;
  }
  function close() {
    if (!events) return;
    opened = false;
    terminal = undefined;
    events.dispose();
    events = undefined;
    buffer = '';
    onClose?.();
  }
  // VS Code can dispose a terminal before the PTY has even opened.
  const listener = vscode.window.onDidCloseTerminal((closed) => {
    if (terminal === closed) close();
  });
  return {
    show() {
      if (!terminal) {
        const emitter = new vscode.EventEmitter();
        events = emitter;
        terminal = vscode.window.createTerminal({
          name: 'Runfader · Color Log',
          isTransient: true,
          pty: {
            onDidWrite: emitter.event,
            open() {
              if (events !== emitter) return;
              opened = true;
              events.fire(buffer);
              buffer = '';
            },
            close: () => { if (events === emitter) close(); },
          },
        });
      }
      terminal.show(true);
    },
    append(text) {
      if (terminal) write(filter(text));
    },
    reset(header) {
      this.show();
      filter = sgrFilter();
      write('\x1b[0m\x1b[2J\x1b[H' + filter(header + '\n'));
    },
    dispose() {
      listener.dispose();
      terminal?.dispose();
      close();
    },
  };
}
module.exports = { colorLog, sgrFilter };
