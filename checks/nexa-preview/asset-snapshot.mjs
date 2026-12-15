// A 16×16 red/green checkerboard. A script can draw red only if the original
// ID survives the whole transport and the image is still available on Restart.
const checkerboard = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAIElEQVR4nGNg+M8AR0hMBpzig1ADyYoGoYZBGKwjMR4AEXn/AdsTRNYAAAAASUVORK5CYII=',
  'base64',
);
const id = 9007199254741027n;
const document = Buffer.from(`<roblox version="4">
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
          image.Image = "rbxassetid://${id}"
          image.Parent = gui
          while task.wait(0.05) do image.Rotation += 1 end
        ]]></ProtectedString>
      </Properties>
    </Item>
  </Item>
</roblox>`);

const header = Buffer.alloc(16);
header.write('NEXAPAK1');
header.writeUInt32LE(document.length, 8);
header.writeUInt32LE(1, 12);
const entry = Buffer.alloc(12);
entry.writeBigUInt64LE(id);
entry.writeUInt32LE(checkerboard.length, 8);
export const assetSnapshot = Buffer.concat([header, document, entry, checkerboard]);
