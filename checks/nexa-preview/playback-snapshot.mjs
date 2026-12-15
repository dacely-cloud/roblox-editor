import {assetFrame} from './asset-frame.mjs';
import * as tone from './audio-snapshot.mjs';

// A single, original one-second shoulder motion. A fresh track created
// after delivery would mask a dropped request, so Play is called only once.
const animationId = 9007199254741029n;
function frame(time, height) {
  return `<Item class="Keyframe" referent="frame${time}">
    <Properties><float name="Time">${time}</float></Properties>
    <Item class="Pose" referent="root${time}">
      <Properties><string name="Name">HumanoidRootPart</string></Properties>
      <Item class="Pose" referent="torso${time}">
        <Properties><string name="Name">Torso</string></Properties>
        <Item class="Pose" referent="arm${time}">
          <Properties><string name="Name">Right Arm</string>
            <CoordinateFrame name="CFrame"><X>0</X><Y>${height}</Y><Z>0</Z>
            <R00>1</R00><R01>0</R01><R02>0</R02>
            <R10>0</R10><R11>1</R11><R12>0</R12>
            <R20>0</R20><R21>0</R21><R22>1</R22></CoordinateFrame>
          </Properties>
        </Item>
      </Item>
    </Item>
  </Item>`;
}
export const clip = Buffer.from(`<roblox version="4"><Item class="KeyframeSequence" referent="motion">
  <Properties><bool name="Loop">true</bool></Properties>
  ${frame(0, 0)}${frame(0.5, 2)}${frame(1, 0)}
</Item></roblox>`);
const motion = `
  local character = player.Character or player.CharacterAdded:Wait()
  local animator = character:WaitForChild("Humanoid"):WaitForChild("Animator")
  local shoulder = character:WaitForChild("Torso"):WaitForChild("Right Shoulder")
  local animation = Instance.new("Animation")
  animation.AnimationId = "rbxassetid://${animationId}"
  local track = animator:LoadAnimation(animation)
  track.Priority = Enum.AnimationPriority.Action
  track.Looped = true
  track:Play(0)
  local function ready()
    return track.IsPlaying and track.Length == 1 and track.TimePosition > 0
      and shoulder.Transform.Position.Y > 0.5
  end`;
const sound = `
  local tone = game:GetService("SoundService"):WaitForChild("Tone")
  tone:Play()
  local function ready()
    return tone.IsLoaded and tone.IsPlaying and tone.TimeLength > 0 and tone.TimePosition > 0
  end`;
export function playback(kind) {
  const audio = kind === 'sound';
  const id = audio ? tone.id : animationId;
  const source = `
    local player = game:GetService("Players").LocalPlayer
    ${audio ? sound : motion}
    repeat task.wait() until ready()
    local screen = Instance.new("ScreenGui")
    screen.Parent = player:WaitForChild("PlayerGui")
    local marker = Instance.new("Frame")
    marker.Size = UDim2.fromOffset(100, 100)
    marker.Position = UDim2.fromScale(0.55, 0.55)
    marker.BackgroundColor3 = Color3.new(1,0,0)
    marker.Parent = screen
    local green = Instance.new("Frame")
    green.BackgroundColor3 = Color3.new(0,1,0)
    green.Size = UDim2.fromScale(0.5,1)
    green.Parent = marker
    while task.wait(0.05) do marker.Rotation += 1 end
  `;
  const document = tone.scriptedPlace(source, audio);
  return {dynamicDocument: document, id: String(id), assetSnapshot: assetFrame(document, id, audio ? tone.wave : clip)};
}
