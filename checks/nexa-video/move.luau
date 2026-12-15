-- A local, texture-free foreground marker with known motion at 20 Hz.
local camera = workspace.CurrentCamera
camera.CameraType = Enum.CameraType.Scriptable
camera.CFrame = CFrame.new(0, 500, 18)
camera.FieldOfView = 45

local marker = Instance.new("Part")
marker.Anchored = true
marker.CanCollide = false
marker.Size = Vector3.new(4, 4, 1)
marker.Material = Enum.Material.Neon
marker.Color = Color3.fromRGB(255, 0, 0)
marker.Position = Vector3.new(-8, 500, 0)
marker.Parent = workspace

local elapsed = 0
game:GetService("RunService").RenderStepped:Connect(function(dt)
    elapsed += dt
    marker.Position = Vector3.new(-8 + 16 * elapsed, 500, 0)
end)
