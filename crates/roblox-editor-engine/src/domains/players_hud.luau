-- The health bar at the top right: shown only while the character is hurt.
local function mount_health(R, svc, topbar)
	local WIDTH = 124
	local bar = make("Frame", topbar, {
		Name = "HealthBar",
		AnchorPoint = Vector2.new(1, 0),
		Position = UDim2.new(1, -12, 0, 26),
		Size = UDim2.fromOffset(WIDTH + 4, 14),
		BackgroundColor3 = THEME.surface,
		BackgroundTransparency = 0.14,
		Visible = false,
		ZIndex = 8,
	})
	round(bar, 7)
	local fill = make("Frame", bar, { Name = "Fill", Position = UDim2.fromOffset(2, 2), ZIndex = 9 })
	round(fill, 5)
	local shown = nil

	return function()
		local player = svc.Players.LocalPlayer
		local character = player and player.Character
		local hum = character and character:FindFirstChildOfClass("Humanoid")
		local fraction = nil
		if hum and hum.MaxHealth > 0 and hum.Health < hum.MaxHealth and R.core_gui_enabled("Health") then
			fraction = math.clamp(hum.Health / hum.MaxHealth, 0, 1)
		end
		if fraction == shown then return end
		shown = fraction
		bar.Visible = fraction ~= nil
		if fraction then
			fill.Size = UDim2.fromOffset(math.round(WIDTH * fraction), 10)
			fill.BackgroundColor3 = Color3.fromHSV(fraction * 0.36, 0.79, 0.96)
		end
	end
end
