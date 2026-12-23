// What a visitor hears: every source has a pitch of its own, so one recording
// of the page's output tells their levels, sides and muffling apart. Synthetic
// tones only. Nobody listens: levels are measured.
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {setTimeout as pause} from 'node:timers/promises';
import {wave} from './audio-snapshot.mjs';

const clip = name => readFile(new URL('../../crates/roblox-editor-engine/testdata/audio/' + name, import.meta.url));
const files = [
  [9007199254741101n, wave], // 512 Hz
  [9007199254741102n, await clip('tone.mp3')], // 440 Hz, as are the next
  [9007199254741103n, await clip('tone.ogg')],
];
const [wav, mp3, ogg] = files.map(([id]) => `rbxassetid://${id}`);
const source = `
  local camera = workspace.CurrentCamera
  local function look() camera.CameraType = Enum.CameraType.Scriptable camera.CFrame = CFrame.new(0, 200, 0) end
  look() game:GetService("RunService").RenderStepped:Connect(look)
  local function part(x, z, size)
    local p = Instance.new("Part") p.Anchored = true p.Size = size or Vector3.one p.CFrame = CFrame.new(x, 200, z) p.Parent = workspace
    return p
  end
  local function sound(id, speed, parent, simulated)
    local s = Instance.new("Sound") s.SoundId = id s.PlaybackSpeed = speed s.Looped = true s.Volume = 0.4 s.RollOffMinDistance = 100
    s.AcousticSimulationEnabled = simulated == true s.Parent = parent s:Play()
    return s
  end
  local left = sound("${wav}", 1, part(-20, 0))
  sound("${mp3}", 1.6, game:GetService("SoundService"))
  part(0, -15, Vector3.new(200, 200, 2)).Material = Enum.Material.Concrete
  sound("${wav}", 3, part(0, -30))
  sound("${wav}", 2.5, part(0, -30.5), true)
  local ambient = game:GetService("SoundService")
  sound("${wav}", 4, ambient)
  local duck = Instance.new("CompressorSoundEffect")
  duck.SideChain = left duck.Threshold = -50 duck.Ratio = 10 duck.Attack = 0.01 duck.GainMakeup = 0 duck.Parent = sound("${wav}", 4.5, ambient)
  local echoed, dry = sound("${wav}", 1.3, ambient), sound("${wav}", 1.15, ambient)
  local echo = Instance.new("EchoSoundEffect") echo.Delay = 0.3 echo.Feedback = 0.95 echo.DryLevel = 0 echo.WetLevel = 0 echo.Parent = echoed
  task.spawn(function()
    while task.wait(4) do
      local stop = dry.IsPlaying
      for _, s in {echoed, dry} do if stop then s:Stop() else s:Play() end end
    end
  end)
  local function wire(a, b) local w = Instance.new("Wire") w.SourceInstance = a w.TargetInstance = b w.Parent = a end
  local player, emitter = Instance.new("AudioPlayer"), Instance.new("AudioEmitter")
  local listener, output = Instance.new("AudioListener"), Instance.new("AudioDeviceOutput")
  player.Asset = "${ogg}" player.Looping = true player.PlaybackSpeed = 2
  emitter.Parent = part(5, 0) player.Parent = emitter listener.Parent = camera output.Parent = listener
  wire(player, emitter) wire(listener, output)
  while not player.IsReady do task.wait() end
  player:Play()
`;
export const dynamicDocument = Buffer.from(`<roblox version="4">
  <Item class="Workspace" referent="ws"><Properties><string name="Name">Workspace</string></Properties>
    <Item class="SpawnLocation" referent="spawn"><Properties><bool name="Anchored">true</bool></Properties></Item></Item>
  <Item class="SoundService" referent="ss"><Properties><string name="Name">SoundService</string>
    <bool name="AcousticSimulationEnabled">true</bool></Properties></Item>
  <Item class="StarterGui" referent="gui"><Properties><string name="Name">StarterGui</string></Properties>
    <Item class="LocalScript" referent="start"><Properties>
      <ProtectedString name="Source"><![CDATA[${source}]]></ProtectedString></Properties></Item></Item>
</roblox>`);
const header = Buffer.alloc(16);
header.write('NEXAPAK1');
header.writeUInt32LE(dynamicDocument.length, 8);
header.writeUInt32LE(files.length, 12);
export const assetSnapshot = Buffer.concat([header, dynamicDocument, ...files.flatMap(([id, bytes]) => {
  const entry = Buffer.alloc(12);
  entry.writeBigUInt64LE(id);
  entry.writeUInt32LE(bytes.length, 8);
  return [entry, bytes];
})]);

/** Runs in the player's page before its scripts: keeps what reaches the speakers. */
export const microphone = `(() => {
  const connect = AudioNode.prototype.connect;
  self.heard = [];
  let tap;
  AudioNode.prototype.connect = function (to, ...rest) {
    if (to instanceof AudioDestinationNode && this !== tap && to.context instanceof AudioContext) {
      self.heardIn = to.context;
      if (!tap) {
        tap = to.context.createScriptProcessor(4096, 2, 2);
        tap.onaudioprocess = event => {
          self.heard.push([event.playbackTime, new Float32Array(event.inputBuffer.getChannelData(0)), new Float32Array(event.inputBuffer.getChannelData(1))]);
          if (self.heard.length > 64) self.heard.shift();
        };
        connect.call(tap, to);
      }
      connect.call(this, tap);
    }
    return connect.call(this, to, ...rest);
  };
})()`;

/** The level in dB of each pitch at each side, block by block over the last two seconds: [middle, loudest]. */
const levels = pitches => `(() => {
  const rate = self.heardIn.sampleRate;
  const blocks = self.heard.slice(-24);
  return ${JSON.stringify(pitches)}.map(pitch => [1, 2].map(side => {
    const found = blocks.map(block => {
      let re = 0, im = 0;
      block[side].forEach((x, i) => {
        const w = x * (1 - Math.cos(2 * Math.PI * i / 4096)), a = 2 * Math.PI * pitch * i / rate;
        re += w * Math.cos(a); im -= w * Math.sin(a);
      });
      return 20 * Math.log10(Math.max(2 * Math.hypot(re, im) / 4096, 1e-6));
    }).sort((a, b) => a - b);
    return [found[found.length >> 1], found.at(-1)].map(x => Math.round(x * 10) / 10);
  }));
})()`;

export async function checkHearing({call, command, page, layout}) {
  const quiet = await page('self.heardIn?.state ?? "none"');
  assert.notEqual(quiet, 'running', 'A page nobody clicked may not play');
  await pause(1500);
  for (const type of ['mousePressed', 'mouseReleased']) {
    await call('Input.dispatchMouseEvent', {type, x: 528, y: 370, button: 'left', clickCount: 1});
  }
  const pitches = {left: 512, mp3: 704, open: 1536, walled: 1280, graph: 880, alone: 2048, ducked: 2304, echoed: 665.6, dry: 588.8};
  // The Audio* graph is rendered with the frames. Software drawing on a busy
  // machine can take over a second for one, which leaves gaps between blocks,
  // so its level is the loudest block's. Everything else plays by itself.
  const hear = async () => Object.fromEntries((await page(levels(Object.values(pitches)))).map((sides, k) => {
    const name = Object.keys(pitches)[k];
    return [name, sides.map(([middle, loudest]) => name === 'graph' ? loudest : middle)];
  }));
  let heard;
  // Two sounds that a script plays and stops together: the one with an echo has to go on.
  let played = false;
  let rung;
  const steady = ({echoed, dry, ...others}) => Object.entries(others);
  for (let i = 0; i < 60; i++) {
    await pause(1000);
    if (await page('self.heardIn?.state') !== 'running' || await page('self.heard.length') < 30) continue;
    heard = await hear();
    played ||= heard.dry[0] > -40;
    if (played && heard.dry[0] < -60) rung = Math.max(rung ?? -120, heard.echoed[0]);
    if (rung > -50 && steady(heard).every(([name, sides]) => name === 'walled' || name === 'ducked' || Math.max(...sides) > -40)) break;
  }
  console.log('Heard, dB left and right:', JSON.stringify(heard));
  assert.ok(heard.left[0] > -30 && heard.left[1] < heard.left[0] - 20, 'A sound at the left must come from the left');
  assert.ok(Math.abs(heard.mp3[0] - heard.mp3[1]) < 1 && heard.mp3[0] > -30, 'An MP3 must play on both sides');
  assert.ok(heard.open[0] > -35 && heard.walled[0] < heard.open[0] - 12, 'Concrete must muffle the sound that is simulated');
  assert.ok(heard.graph[1] > -45 && heard.graph[0] < heard.graph[1] - 20, 'An AudioPlayer must be heard through emitter, listener and output');
  assert.ok(heard.ducked[0] > -90 && heard.ducked[0] < heard.alone[0] - 12, 'A side chain must duck the sound that has the compressor');
  assert.ok(rung > -50, `An echo must ring on after its sound stops, heard ${rung} dB`);
  await command('stop', 'stopped');
  await pause(1500);
  await pause(2500);
  const silent = await page(levels(Object.values(pitches)));
  assert.ok(silent.flat(2).every(x => x < -70), 'Stop must silence the place: ' + JSON.stringify(silent));
  console.log('Sound started with the first click and ended with Stop, scripts', layout);
}
