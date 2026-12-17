// node checks/nexa-preview/check.mjs checks/nexa-preview/typing.rbxlx
// The fixture prints what its TextBox holds, so these are the game's own values.
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';

export async function checkTyping(call, evaluate, command) {
  // Output names the side and the script around each printed line.
  const printed = async () => (await evaluate('window.output.map(([, text]) => text)'))
    .map(text => text.replace(/^\[Client\] /, '').replace(/ {2}\u2014 {2}\S+$/, ''));
  let read = 0;
  // Waits for the next line that matches exactly, after those already read.
  const next = async line => {
    const until = Date.now() + 25000;
    let lines = [];
    while (Date.now() < until) {
      lines = await printed();
      const at = lines.indexOf(line, read);
      if (at >= 0) {
        read = at + 1;
        return;
      }
      await pause(100);
    }
    assert.fail(`Expected "${line}" after line ${read} of ${JSON.stringify(lines)}`);
  };
  const press = async (key, code, windowsVirtualKeyCode, text, modifiers = 0) => {
    await call('Input.dispatchKeyEvent', {type: text ? 'keyDown' : 'rawKeyDown', key, code, windowsVirtualKeyCode, text, modifiers});
    await pause(60);
    await call('Input.dispatchKeyEvent', {type: 'keyUp', key, code, windowsVirtualKeyCode, modifiers});
    await pause(60);
  };
  const click = async (x, y) => {
    for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
      await call('Input.dispatchMouseEvent', {type, x, y, button: 'left', buttons: type === 'mousePressed' ? 1 : 0, clickCount: 1});
      await pause(90);
    }
  };
  await next('box ready');
  await pause(1500);
  await click(300, 200);
  await next('focused');
  await pause(300);
  await press('H', 'KeyH', 72, 'H', 8);
  await next('text=H');
  await press('i', 'KeyI', 73, 'i');
  await next('text=Hi');
  await press('Backspace', 'Backspace', 8);
  await next('text=H');
  await press('ArrowLeft', 'ArrowLeft', 37);
  await press('a', 'KeyA', 65, 'a');
  await next('text=aH');
  await press('End', 'End', 35);
  // Text without a key, as an emoji picker sends it.
  await call('Input.insertText', {text: '\u00e9'});
  await next('text=aH\u00e9');
  // A Japanese keyboard drafts text before committing it.
  await call('Input.imeSetComposition', {text: '\u306b', selectionStart: 1, selectionEnd: 1});
  await pause(200);
  await call('Input.imeSetComposition', {text: '\u306b\u307b', selectionStart: 2, selectionEnd: 2});
  await pause(200);
  await call('Input.insertText', {text: '\u65e5\u672c'});
  await next('text=aH\u00e9\u65e5\u672c');
  // A key typed into the box is not a game key.
  await press('j', 'KeyJ', 74, 'j');
  await next('text=aH\u00e9\u65e5\u672cj');
  await press('Enter', 'Enter', 13, '\r');
  await next('done=aH\u00e9\u65e5\u672cj enter=true');
  assert.ok(!(await printed()).includes('game key'), 'Typing must not reach the game as key presses');
  await press('j', 'KeyJ', 74, 'j');
  await next('game key');
  await command('stop', 'stopped');
  console.log('A text box took typing, editing, inserted and composed text, then returned keys to the game.');
}
