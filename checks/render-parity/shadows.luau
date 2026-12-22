-- camera: [-4, 13, 34, 0, 2, -6, 70]
-- expect: smooth sun shadow edges near and far on the sunlit side; in the dark room the posts and the ball cast shadows away from the PointLight, SpotLight and SurfaceLight
local lighting = game:GetService("Lighting")
lighting.ClockTime = 14.5
lighting.GeographicLatitude = 35
lighting.Brightness = 3
lighting.Ambient = Color3.fromRGB(30, 32, 38)
lighting.ShadowSoftness = 0.2
lighting.LightingStyle = Enum.LightingStyle.Realistic
lighting.PrioritizeLightingQuality = true
local function part(name, size, at, colour, shape)
	local p = Instance.new("Part")
	p.Name = name
	p.Anchored = true
	p.Size = size
	p.CFrame = at
	p.Color = colour
	p.Material = Enum.Material.SmoothPlastic
	p.TopSurface = Enum.SurfaceType.Smooth
	p.BottomSurface = Enum.SurfaceType.Smooth
	if shape then
		p.Shape = shape
	end
	p.Parent = workspace
	return p
end
local grey = Color3.fromRGB(150, 150, 150)
part("Ground", Vector3.new(400, 1, 400), CFrame.new(0, -0.5, 0), grey)
-- The sunlit side: casters turned off the shadow map's axes, near and far.
for i, z in { 18, 2, -25, -70, -130 } do
	part("Van", Vector3.new(6, 5, 12), CFrame.new(-22 - i * 4, 2.5, z) * CFrame.Angles(0, math.rad(25 + i * 7), 0), Color3.fromRGB(200, 60, 40))
	part("Pole", Vector3.new(0.5, 14, 0.5), CFrame.new(-12 - i * 3, 7, z), grey)
end
-- The room, open towards the camera.
local dark = Color3.fromRGB(120, 120, 125)
part("Back", Vector3.new(30, 14, 1), CFrame.new(10, 7, -14), dark)
part("Left", Vector3.new(1, 14, 28), CFrame.new(-5, 7, 0), dark).Transparency = 0
part("Right", Vector3.new(1, 14, 28), CFrame.new(25, 7, 0), dark)
part("Roof", Vector3.new(32, 1, 30), CFrame.new(10, 14.5, 0), dark)
local bulb = part("Bulb", Vector3.new(0.6, 0.6, 0.6), CFrame.new(3, 6, -4), Color3.new(1, 1, 1))
bulb.Material = Enum.Material.Neon
bulb.CastShadow = false
local point = Instance.new("PointLight")
point.Range = 24
point.Brightness = 3
point.Shadows = true
point.Color = Color3.fromRGB(255, 190, 120)
point.Parent = bulb
for i = 0, 3 do
	local a = i * math.pi / 2 + 0.4
	part("Post", Vector3.new(0.6, 5, 0.6), CFrame.new(3 + math.cos(a) * 3.5, 2.5, -4 + math.sin(a) * 3.5), grey)
end
local lamp = part("Lamp", Vector3.new(1, 1, 1), CFrame.new(16, 12, -2), Color3.new(1, 1, 1))
lamp.CastShadow = false
local spot = Instance.new("SpotLight")
spot.Face = Enum.NormalId.Bottom
spot.Angle = 80
spot.Range = 30
spot.Brightness = 6
spot.Shadows = true
spot.Color = Color3.fromRGB(120, 170, 255)
spot.Parent = lamp
part("Ball", Vector3.new(3, 3, 3), CFrame.new(16, 5, -2), grey, Enum.PartType.Ball)
local panel = part("Panel", Vector3.new(0.4, 4, 4), CFrame.new(24, 4, 8), Color3.new(1, 1, 1))
local surface = Instance.new("SurfaceLight")
surface.Face = Enum.NormalId.Left
surface.Angle = 90
surface.Range = 20
surface.Brightness = 4
surface.Shadows = true
surface.Color = Color3.fromRGB(140, 255, 150)
surface.Parent = panel
part("Slat", Vector3.new(0.5, 6, 1), CFrame.new(19, 3, 8), grey)
local camera = Instance.new("LocalScript")
camera.Source = [[
game:GetService("RunService").RenderStepped:Connect(function()
	local cam = workspace.CurrentCamera
	cam.CameraType = Enum.CameraType.Scriptable
	cam.FieldOfView = 70
	cam.CFrame = CFrame.lookAt(Vector3.new(-4, 13, 34), Vector3.new(0, 2, -6))
end)
]]
camera.Parent = game:GetService("StarterPlayer").StarterPlayerScripts
