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
function colorLog() {
  let terminal,
    events,
    buffer = '',
    opened = false,
    filter = sgrFilter();
  function write(text) {
    if (opened) events.fire(text);
    else buffer += text;
  }
  return {
    show() {
      if (!terminal) {
        events = new vscode.EventEmitter();
        terminal = vscode.window.createTerminal({
          name: 'Runfader · Color Log',
          isTransient: true,
          pty: {
            onDidWrite: events.event,
            open() {
              opened = true;
              events.fire(buffer);
              buffer = '';
            },
            close() {
              opened = false;
              terminal = undefined;
              events.dispose();
              buffer = '';
            },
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
      terminal?.dispose();
    },
  };
}
module.exports = { colorLog, sgrFilter };
