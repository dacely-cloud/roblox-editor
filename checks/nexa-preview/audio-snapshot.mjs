// Synthetic PCM, never a remote sound or user recording. The test monitors
// this frequency only on a dedicated virtual sink or a Web Audio analyser.
import {assetFrame} from './asset-frame.mjs';

const rate = 16000;
const samples = rate / 2;
export const wave = Buffer.alloc(44 + samples * 2);
wave.write('RIFF');
wave.writeUInt32LE(wave.length - 8, 4);
wave.write('WAVEfmt ', 8);
wave.writeUInt32LE(16, 16);
wave.writeUInt16LE(1, 20);
wave.writeUInt16LE(1, 22);
wave.writeUInt32LE(rate, 24);
wave.writeUInt32LE(rate * 2, 28);
wave.writeUInt16LE(2, 32);
wave.writeUInt16LE(16, 34);
wave.write('data', 36);
wave.writeUInt32LE(samples * 2, 40);
for (let i = 0; i < samples; ++i) {
  wave.writeInt16LE(Math.round(6000 * Math.sin(2 * Math.PI * 512 * i / rate)), 44 + i * 2);
}
export const id = 9007199254741025n;
const service = `  <Item class="SoundService" referent="ss">
    <Properties><string name="Name">SoundService</string></Properties>
    <Item class="Sound" referent="sound">
      <Properties>
        <string name="Name">Tone</string>
        <Content name="SoundId"><url>rbxassetid://${id}</url></Content>
        <bool name="Looped">true</bool>
        <float name="Volume">0.5</float>
      </Properties>
    </Item>
  </Item>
`;
export function scriptedPlace(source, audio) {
  return Buffer.from(`<roblox version="4">
  <Item class="StarterPlayer" referent="starter">
    <Properties><token name="GameSettingsAvatar">0</token></Properties>
  </Item>
  <Item class="Workspace" referent="ws">
    <Properties><string name="Name">Workspace</string></Properties>
    <Item class="SpawnLocation" referent="spawn">
      <Properties><bool name="Anchored">true</bool></Properties>
    </Item>
  </Item>
  ${audio ? service : ''}
  <Item class="StarterGui" referent="gui">
    <Properties><string name="Name">StarterGui</string></Properties>
    <Item class="LocalScript" referent="start">
      <Properties>
        <ProtectedString name="Source"><![CDATA[${source}]]></ProtectedString>
      </Properties>
    </Item>
  </Item>
</roblox>`);
}

const place = scriptedPlace('game:GetService("SoundService"):WaitForChild("Tone"):Play()', true);
export const audioSnapshot = assetFrame(place, id, wave);
