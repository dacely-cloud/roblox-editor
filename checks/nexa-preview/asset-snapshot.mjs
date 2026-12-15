import {assetFrame} from './asset-frame.mjs';

// A 16×16 red/green checkerboard. A script can draw red only if the original
// ID survives the whole transport and the image is still available on Restart.
const checkerboard = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAIElEQVR4nGNg+M8AR0hMBpzig1ADyYoGoYZBGKwjMR4AEXn/AdsTRNYAAAAASUVORK5CYII=',
  'base64',
);
export const id = 9007199254741027n;
export const dynamicDocument = Buffer.from(`<roblox version="4">
  <Item class="Workspace" referent="ws">
    <Properties><string name="Name">Workspace</string></Properties>
    <Item class="Part" referent="floor">
      <Properties>
        <bool name="Anchored">true</bool>
        <Vector3 name="size"><X>75</X><Y>1</Y><Z>40</Z></Vector3>
      </Properties>
    </Item>
    <Item class="SpawnLocation" referent="spawn">
      <Properties><bool name="Anchored">true</bool></Properties>
    </Item>
  </Item>
  <Item class="StarterGui" referent="gui">
    <Properties><string name="Name">StarterGui</string></Properties>
    <Item class="LocalScript" referent="test">
      <Properties>
        <ProtectedString name="Source"><![CDATA[
          local gui = Instance.new("ScreenGui")
          gui.Parent = game:GetService("Players").LocalPlayer:WaitForChild("PlayerGui")
          local image = Instance.new("ImageLabel")
          image.BackgroundTransparency = 1
          image.Position = UDim2.fromScale(0.28, 0.28)
          image.Size = UDim2.fromScale(0.44, 0.44)
          image.Image = "rbxassetid://" .. "900719925474" .. tostring(1027)
          image.Parent = gui
          while task.wait(0.05) do image.Rotation += 1 end
        ]]></ProtectedString>
      </Properties>
    </Item>
  </Item>
</roblox>`);

export const assetSnapshot = assetFrame(dynamicDocument, id, checkerboard);

// Keep the last texture behind a burst of script-only lookups. No content
// links can be found by a static place scan.
export function crowdedScene() {
  const source = dynamicDocument.toString().replace('local image =', `
          for i = 1, 127 do
            local icon = Instance.new("ImageLabel")
            icon.BackgroundTransparency = 1
            icon.Size = UDim2.fromOffset(4, 4)
            icon.Position = UDim2.fromOffset(i * 4, 85)
            icon.Image = "rbxassetid://" .. tostring(5000 + i)
            icon.Parent = gui
          end
          task.wait(0.8)
          local image =`);
  const document = Buffer.from(source);
  return {
    id, dynamicDocument: document, assetSnapshot: assetFrame(document, id, checkerboard),
    expected: [...Array.from({length: 127}, (_, i) => String(5001 + i)), id.toString()]
  };
}
