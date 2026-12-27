// PREVIEW_GPU_LOSS=webgl2|webgpu|process PREVIEW_SIMULATION=apart node checks/nexa-preview/check.mjs
// A game whose canvas is lost waits for the next one and goes on: the round,
// the money, the tool in hand, a cutscene and its sound. No clock jumps, nothing
// stays held down, and nothing of the last canvas stays in memory.
import assert from 'node:assert/strict';
import {setTimeout as pause} from 'node:timers/promises';

const SOUND = 9007199254741201n;
// The cutscene and its sound last as long as the whole check: a quiet tone,
// 90 s of 3 kHz, 8 bit, played ten times as slowly.
const SCENE = 900;
function tone() {
  const rate = 3000, length = rate * SCENE / 10;
  const wav = Buffer.alloc(44 + length, 128);
  wav.write('RIFF');
  wav.writeUInt32LE(36 + length, 4);
  wav.write('WAVEfmt ', 8);
  wav.writeUInt32LE(16, 16);
  wav.writeUInt16LE(1, 20);
  wav.writeUInt16LE(1, 22);
  wav.writeUInt32LE(rate, 24);
  wav.writeUInt32LE(rate, 28);
  wav.writeUInt16LE(1, 32);
  wav.writeUInt16LE(8, 34);
  wav.write('data', 36);
  wav.writeUInt32LE(length, 40);
  for (let i = 0; i < length; i++) wav[44 + i] = 128 + Math.round(8 * Math.sin(i * 0.9));
  return wav;
}
const server = `
  local Players = game:GetService("Players")
  local ground = Instance.new("Part")
  ground.Anchored, ground.Size, ground.Position, ground.Parent = true, Vector3.new(900, 1, 900), Vector3.new(0, -0.5, 0), workspace
  local red = Instance.new("Part")
  red.Anchored, red.Size, red.Position, red.Color, red.Material = true, Vector3.new(30, 30, 2), Vector3.new(0, 15, -60), Color3.new(1, 0, 0), Enum.Material.Neon
  red.Parent = workspace
  Players.PlayerAdded:Connect(function(player)
    local stats = Instance.new("Folder")
    stats.Name = "leaderstats"
    local money = Instance.new("IntValue")
    money.Name, money.Parent, stats.Parent = "Money", stats, player
    print("SERVER START")
    player.CharacterAdded:Connect(function(character)
      character:WaitForChild("Humanoid"):EquipTool(player.Backpack:WaitForChild("Sword"))
    end)
    local last, longest = os.clock(), 0
    game:GetService("RunService").Heartbeat:Connect(function(dt)
      local now = os.clock()
      longest = math.max(longest, dt, now - last)
      last = now
      workspace:SetAttribute("ServerStep", longest)
    end)
    while task.wait(0.5) do money.Value += 5 end
  end)
`;
const client = `
  local player = game:GetService("Players").LocalPlayer
  local Run, Input = game:GetService("RunService"), game:GetService("UserInputService")
  print("CLIENT START")
  local character = player.Character or player.CharacterAdded:Wait()
  local root = character:WaitForChild("HumanoidRootPart")
  local tool = character:WaitForChild("Sword", 60)
  local put, held, pressed = 0, 0, 0
  tool.Unequipped:Connect(function() put += 1 end)
  local gui = Instance.new("ScreenGui")
  local button = Instance.new("TextButton")
  button.Size, button.Position, button.Text, button.Parent = UDim2.fromOffset(120, 60), UDim2.fromOffset(40, 200), "Hold", gui
  button.MouseButton1Down:Connect(function() pressed += 1 end)
  button.MouseButton1Up:Connect(function() pressed -= 1 end)
  gui.Parent = player:WaitForChild("PlayerGui")
  Input.InputBegan:Connect(function(input) if input.KeyCode == Enum.KeyCode.W then held += 1 end end)
  Input.InputEnded:Connect(function(input) if input.KeyCode == Enum.KeyCode.W then held -= 1 end end)
  local sound = Instance.new("Sound")
  sound.SoundId, sound.PlaybackSpeed, sound.Parent = "rbxassetid://${SOUND}", 0.1, game:GetService("SoundService")
  while not sound.IsLoaded do task.wait() end
  -- The cutscene: a camera on rails, and its sound.
  local camera = workspace.CurrentCamera
  camera.CameraType, camera.CFrame = Enum.CameraType.Scriptable, CFrame.new(-28, 15, 30)
  sound:Play()
  local began, clock = time(), os.clock()
  game:GetService("TweenService"):Create(camera, TweenInfo.new(${SCENE}, Enum.EasingStyle.Linear), {CFrame = CFrame.new(28, 15, 30)}):Play()
  local waited = 0
  task.spawn(function() while true do waited += task.wait() end end)
  local last, longest, told = clock, 0, -1
  Run.RenderStepped:Connect(function(dt)
    local now = os.clock()
    longest = math.max(longest, dt, now - last)
    last = now
    if now - told < 0.2 then return end
    told = now
    print("KEPT " .. game:GetService("HttpService"):JSONEncode({
      time = time() - began, clock = now - clock, waited = waited, scene = (camera.CFrame.X + 28) / 56 * ${SCENE},
      sound = sound.TimePosition / 0.1, longest = longest, server = workspace:GetAttribute("ServerStep"),
      money = player.leaderstats.Money.Value, x = root.Position.X, z = root.Position.Z,
      tool = tool.Parent == character, put = put, held = held, pressed = pressed,
    }))
    longest = 0
  end)
`;
const script = (kind, name, source) => `<Item class="${kind}" referent="${name}"><Properties><string name="Name">${name}</string>
  <ProtectedString name="Source"><![CDATA[${source}]]></ProtectedString></Properties></Item>`;
const place = Buffer.from(`<roblox version="4">
  <Item class="Workspace" referent="ws"><Properties><string name="Name">Workspace</string></Properties></Item>
  <Item class="ServerScriptService" referent="sss"><Properties><string name="Name">ServerScriptService</string></Properties>${script('Script', 'Round', server)}</Item>
  <Item class="StarterPack" referent="pack"><Properties><string name="Name">StarterPack</string></Properties>
    <Item class="Tool" referent="sword"><Properties><string name="Name">Sword</string></Properties>
      <Item class="Part" referent="handle"><Properties><string name="Name">Handle</string><Vector3 name="size"><X>1</X><Y>4</Y><Z>1</Z></Vector3></Properties></Item></Item></Item>
  <Item class="StarterPlayer" referent="sp"><Properties><string name="Name">StarterPlayer</string></Properties>
    <Item class="StarterPlayerScripts" referent="sps"><Properties><string name="Name">StarterPlayerScripts</string></Properties>${script('LocalScript', 'Scene', client)}</Item></Item>
</roblox>`);

/** The place with its sound, as Chat packs them. */
export function snapshot() {
  const sound = tone();
  const header = Buffer.alloc(16), entry = Buffer.alloc(12);
  header.write('NEXAPAK1');
  header.writeUInt32LE(place.length, 8);
  header.writeUInt32LE(1, 12);
  entry.writeBigUInt64LE(SOUND);
  entry.writeUInt32LE(sound.length, 8);
  return Buffer.concat([header, place, entry, sound]);
}

/**
 * Runs before the player's own code, in its page or worker: keeps the runtime's
 * memory to measure, and a weak hold on every canvas and device it draws with.
 */
export const watch = `{
  self.drawnWith = [];
  const Canvas = self.HTMLCanvasElement ?? self.OffscreenCanvas;
  const getContext = Canvas.prototype.getContext;
  Canvas.prototype.getContext = function (...args) {
    const context = getContext.apply(this, args);
    if (context && this.width > 1 && /^web/.test(args[0]) && !drawnWith.some(({of}) => of.deref() === context)) {
      drawnWith.push({kind: args[0], of: new WeakRef(context)});
    }
    return context;
  };
  if (self.GPUAdapter) {
    const requestDevice = GPUAdapter.prototype.requestDevice;
    GPUAdapter.prototype.requestDevice = async function (...args) {
      const device = await requestDevice.apply(this, args);
      drawnWith.push({kind: 'device', of: new WeakRef(device)});
      return device;
    };
  }
  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = async (...args) => {
    const made = await instantiate(...args);
    const memory = (made.instance ?? made).exports.memory;
    if (memory) self.runtimeMemory = memory;
    return made;
  };
}`;

/**
 * @param loseGpu takes the graphics away from the player that draws now
 * @param freeze stops the page as a phone does with one in the background, or lets it go on
 * @param beside evaluates where the player draws
 * @param collect frees what nothing holds any more, there
 */
export async function checkKept({backend, call, evaluate, command, expect, loseGpu, beside, collect, look, freeze, picture}) {
  const lines = async () => (await evaluate('window.output.map(([, text]) => text)'));
  const reports = async () => (await lines()).flatMap(text => /KEPT ({.*})/.exec(text)?.slice(1).map(JSON.parse) ?? []);
  // Waits for reports made after the first `count`.
  async function next(count, more = 1) {
    for (const until = Date.now() + 90_000; Date.now() < until; await pause(100)) {
      const all = await reports();
      if (all.length >= count + more) return all;
      const told = await evaluate('window.messages');
      assert.deepEqual(told, [], 'A game that is kept changes nothing for its host');
    }
    assert.fail('The game did not go on: ' + (await lines()).slice(-12).join('\n'));
  }
  const memory = async () => {
    await collect();
    return beside(`({mebibytes: Math.round(runtimeMemory.buffer.byteLength / 1048576),
      alive: drawnWith.filter(({of}) => of.deref()).map(({kind}) => kind), made: drawnWith.length})`);
  };
  const mouse = (type, buttons) => call('Input.dispatchMouseEvent', {type, x: 100, y: 285, button: 'left', buttons, clickCount: 1});
  const key = type => call('Input.dispatchKeyEvent', {type, key: 'w', code: 'KeyW', windowsVirtualKeyCode: 87, ...(type === 'keyDown' && {text: 'w'})});
  // The lightest pictures, and every new canvas has to keep to them.
  await evaluate("sendCommand('quality', {level: 1})");
  await command('play', 'playing');
  await next(0, 4);
  const before = await memory();
  console.log('Before a loss:', JSON.stringify(before));

  // `lose` takes the graphics away. The game stands still for as long as that takes.
  async function survive(name, lose) {
    await mouse('mouseMoved', 0);
    await mouse('mousePressed', 1);
    await key('keyDown');
    let old = await reports();
    for (const until = Date.now() + 20_000; !(old.at(-1).held && old.at(-1).pressed) && Date.now() < until; old = await reports()) await pause(50);
    assert.deepEqual([old.at(-1).held, old.at(-1).pressed], [1, 1], 'The game must hold W and the button before it is lost');
    const began = performance.now();
    await lose();
    const visible = performance.now();
    old = await reports();
    const all = await next(old.length, 6);
    const observed = performance.now();
    const away = (observed - began) / 1000;
    const last = old.at(-1), first = all[old.length], after = all.slice(old.length);
    // The person's fingers were on the last canvas.
    await mouse('mouseReleased', 0);
    await key('keyUp');
    const texts = await lines();
    for (const start of ['SERVER START', 'CLIENT START']) assert.equal(texts.filter(text => text.includes(start)).length, 1, 'The game must not start again');
    // A software renderer needs a second or more for a frame, and time() counts no
    // more than 1/15 s of one. So the others are held against os.clock, by frames.
    const frame = Math.max(0.25, ...old.slice(-6).map(({longest}) => longest));
    assert.ok(first.time >= last.time && first.time - last.time < 1.5, `time() went from ${last.time} to ${first.time}`);
    // Charge only time actually visible while awaiting the resumed reports.
    // A visible canvas change can finish before even a short background pause.
    const elapsed = (observed - visible) / 1000;
    const step = first.clock - last.clock;
    assert.ok(step >= 0 && step < Math.min(elapsed, 3 * frame + 1), `os.clock went from ${last.clock} to ${first.clock}, ${elapsed} s visible of ${away} s, ${frame} s a frame`);
    const server = Math.max(0.5, 2 * last.server);
    for (const now of after) {
      assert.ok(now.longest < 2 * frame + 0.5 && now.server < server, 'No step may be long: ' + JSON.stringify({frame, last, now}));
      for (const [of, what] of [['waited', 'task.wait'], ['scene', 'The cutscene'], ['sound', 'The sound']]) {
        const ahead = now[of] - last[of] - (now.clock - last.clock);
        assert.ok(Math.abs(ahead) < 2 * frame + 0.5, `${what} is ${ahead} s ahead of os.clock, ${frame} s a frame`);
      }
      assert.ok(now.tool && now.put === 0, 'The tool stays in the hand');
      assert.ok(now.money >= last.money, 'The money stays');
    }
    const {held, pressed} = after.at(-1);
    assert.deepEqual([held, pressed], [0, 0], 'What was held on the last canvas is let go');
    const [from, to] = after.slice(-2);
    assert.ok(Math.hypot(to.x - from.x, to.z - from.z) < 0.5, 'Nobody walks on by themselves');
    assert.ok(await picture(), 'The new canvas must show the game');
    assert.equal(await evaluate('window.reopenings'), 0);
    const now = await memory();
    console.log(`${name}: went on after ${away.toFixed(1)} s, game clock ${last.clock.toFixed(2)} -> ${first.clock.toFixed(2)} s, ${frame.toFixed(2)} s a frame.`, JSON.stringify(now));
    const wanted = backend === 'webgpu' ? 2 : 1;
    assert.ok(now.alive.length <= wanted, 'Nothing of a lost canvas may stay: ' + now.alive);
    return now;
  }

  // While nobody looks, as phones do. That is no fault of the game.
  if (backend !== 'process') {
    await survive('Lost while hidden', async () => {
      await look(true);
      await loseGpu();
      await pause(4000);
      const hidden = (await reports()).length;
      await pause(1000);
      assert.equal((await reports()).length, hidden, 'Nothing may go on unseen');
      await look(false);
    });
    // A phone in a pocket: the browser stops the whole page for minutes, and
    // takes its graphics away.
    await survive('Back after minutes', async () => {
      await look(true);
      await loseGpu();
      await freeze(true);
      await pause(150_000);
      await freeze(false);
      await look(false);
    });
  }
  const once = await survive('Lost once', loseGpu);
  if (backend === 'process') return;
  const twice = await survive('Lost twice in a row', async () => {
    const {made} = await beside('({made: drawnWith.length})');
    await loseGpu();
    // The next canvas is lost as soon as it is there.
    for (let i = 0; i < 400 && (await beside('drawnWith.length')) === made; i++) await pause(25);
    await loseGpu();
  });
  assert.ok(twice.mebibytes <= once.mebibytes * 1.1, 'Memory must not grow with every loss');
  await loseGpu();
  const told = await expect('error');
  assert.match(told, /took the picture of the game away four times in a row/);
  await pause(1500);
  assert.deepEqual(await evaluate('window.messages'), [], 'One message ends it');
  console.log('A fourth loss ended the game with one message.');
}
