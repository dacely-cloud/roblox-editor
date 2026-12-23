// node checks/nexa-preview/check.mjs checks/nexa-preview/glass.rbxlx
// See-through things over each other: one, two and many panes of glass, water
// behind a pane, particles before panes, and all three.
import {isDeepStrictEqual} from 'node:util';
import assert from 'node:assert/strict';

const scenes = [
  ['one pane', {left: 'green', middle: 'white', right: 'white', panes: 1}],
  ['two panes', {left: 'green', middle: 'white', right: 'green', panes: 2}],
  ['45 panes in three rows behind each other', {left: 'green', middle: 'green', right: 'green', panes: 15}],
  ['water behind a pane', {left: 'green', middle: 'blue', right: 'blue', panes: 1}],
  ['particles before two panes', {left: 'green', middle: 'red', right: 'green', panes: 2}],
  ['particles before a pane and water', {left: 'green', middle: 'red', right: 'blue', panes: 1}],
];

export async function checkGlass(measure, press) {
  for (const [index, [name, expected]] of scenes.entries()) {
    if (index) await press('h', 72, 'KeyH');
    // A software renderer can need seconds for the frame that shows it.
    const until = Date.now() + 60000;
    let seen;
    do {
      seen = await measure(400, `
        const most = {
          green: (r, g, b) => g > r + 25 && g > b + 25,
          red: (r, g, b) => r > g + 60 && r > b + 60,
          blue: (r, g, b) => b > r + 40 && b > g + 25,
          white: (r, g, b) => Math.min(r, g, b) > 120 && Math.max(r, g, b) - Math.min(r, g, b) < 25,
        };
        const at = (x, y) => Object.keys(most).find(name => count(x - 10, y - 10, 20, 20, most[name]) > 300) ?? 'mixed';
        let panes = 0;
        for (const y of [121, 200, 279]) for (const x of [141, 221, 300, 379, 459]) if (at(x, y) === 'green') panes++;
        return {left: at(221, 200), middle: at(300, 200), right: at(379, 200), panes};`);
    } while (!isDeepStrictEqual(seen, expected) && Date.now() < until);
    assert.deepEqual(seen, expected, name);
  }
  console.log('Glass, water and particles showed over each other:', scenes.map(([name]) => name).join(', ') + '.');
}
