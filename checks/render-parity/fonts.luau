-- camera: [0, 5, 20, 0, 5, 0, 70]
-- expect: each Enum.Font item's name in its own face, none in a plain stand-in; the bar under a line is its TextBounds
local gui = Instance.new("ScreenGui")
gui.IgnoreGuiInset = true
gui.Parent = game:GetService("StarterGui")
local back = Instance.new("Frame")
back.Size = UDim2.fromScale(1, 1)
back.BackgroundColor3 = Color3.fromRGB(24, 26, 31)
back.BorderSizePixel = 0
back.Parent = gui
local at = 0
for _, font in Enum.Font:GetEnumItems() do
	if font == Enum.Font.Unknown then
		continue
	end
	local label = Instance.new("TextLabel")
	label.Name = font.Name
	label.Position = UDim2.fromOffset(20 + (at // 18) * 420, 20 + (at % 18) * 38)
	label.Size = UDim2.fromOffset(410, 34)
	label.BackgroundTransparency = 1
	label.TextColor3 = Color3.new(1, 1, 1)
	label.TextXAlignment = Enum.TextXAlignment.Left
	label.TextSize = 26
	label.Font = font
	label.Text = `{font.Name} 1,234 Żółw`
	label.Parent = back
	at += 1
end
local measure = Instance.new("LocalScript")
measure.Source = [[
for _, label in script.Parent:GetChildren() do
	if label:IsA("TextLabel") then
		local bar = Instance.new("Frame")
		bar.BorderSizePixel = 0
		bar.BackgroundColor3 = Color3.fromRGB(255, 170, 0)
		bar.Position = UDim2.new(0, 0, 1, -1)
		bar.Parent = label
		local function size()
			bar.Size = UDim2.fromOffset(label.TextBounds.X, 1)
		end
		label:GetPropertyChangedSignal("TextBounds"):Connect(size)
		size()
	end
end
]]
measure.Parent = back
local camera = Instance.new("LocalScript")
camera.Source = [[
local cam = workspace.CurrentCamera
cam.CameraType = Enum.CameraType.Scriptable
cam.CFrame = CFrame.lookAt(Vector3.new(0, 5, 20), Vector3.new(0, 5, 0))
]]
camera.Parent = game:GetService("StarterPlayer").StarterPlayerScripts
