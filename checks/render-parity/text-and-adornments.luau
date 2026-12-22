-- TextDirection on both kinds of text, and DoubleSided handle adornments.
local StarterGui = game:GetService("StarterGui")
local gui = Instance.new("ScreenGui")
gui.Name = "Directions"
local row = 0
for _, text in { "Hello, world! (1)", "Hello שלום עולם 42!", "שלום עולם Hello 42!" } do
    for _, direction in { "Auto", "LeftToRight", "RightToLeft" } do
        local label = Instance.new("TextLabel")
        label.Size = UDim2.fromOffset(420, 34)
        label.Position = UDim2.fromOffset(20, 90 + row * 38)
        label.BackgroundColor3 = Color3.fromRGB(30, 34, 44)
        label.TextColor3 = Color3.new(1, 1, 1)
        label.TextSize = 24
        label.FontFace = Font.fromEnum(Enum.Font.Arimo)
        label.Text = text
        label.TextXAlignment = Enum.TextXAlignment.Left
        label.TextDirection = Enum.TextDirection[direction]
        label.Parent = gui
        row += 1
    end
end
gui.Parent = StarterGui
local part = Instance.new("Part")
part.Name = "Host"
part.Anchored = true
part.Size = Vector3.new(1, 1, 1)
part.Position = Vector3.new(6, 5, 0)
part.Parent = workspace
for i, double in { false, true } do
    for j, class in { "BoxHandleAdornment", "PyramidHandleAdornment", "CylinderHandleAdornment" } do
        for k, top in { false, true } do
            local a = Instance.new(class)
            a.Adornee = part
            a.AlwaysOnTop = top
            a.ZIndex = if top then 1 else -1
            a.Transparency = 0.5
            a.Color3 = Color3.fromRGB(255, 120, 40)
            a.DoubleSided = double
            a.CFrame = CFrame.new((j - 2) * 5 + (i - 1) * 2.4 - 1, 6 - k * 4, 0) * CFrame.Angles(0.5, 0.6, 0)
            if class == "BoxHandleAdornment" then
                a.Size = Vector3.new(1.4, 1.4, 1.4)
            elseif class == "PyramidHandleAdornment" then
                a.Size, a.Height = 1.6, 1.8
            else
                a.Radius, a.Height = 0.8, 1.6
            end
            a.Parent = part
        end
    end
end
