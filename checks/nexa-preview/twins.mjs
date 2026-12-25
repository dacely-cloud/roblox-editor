// node checks/nexa-preview/check.mjs checks/nexa-preview/twins.rbxlx
// Parts without a UniqueId that stand in one place. The page rebuilds the tree
// that the scripts' worker sends, and two parts with one id would end the game.
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';

export async function checkTwins(evaluate, command) {
  for (const start of ['Play', 'Restart']) {
    if (start === 'Restart') {
      await evaluate('window.output = []');
      await command('restart', 'playing');
    }
    const until = Date.now() + 60000;
    while (!(await evaluate('window.output.some(([, text]) => text.includes("all there"))'))) {
      assert.ok(Date.now() < until, `${start}: ${JSON.stringify(await evaluate('[window.output, window.messages]'))}`);
      await pause(200);
    }
    await pause(1000);
    assert.deepEqual(await evaluate('window.messages'), []);
  }
  console.log('Parts that stand in one place played, also after Restart.');
}
