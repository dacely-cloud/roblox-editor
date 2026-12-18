-- Part of Roblox editor's fallback CoreGui. Use only replicated game state:
-- there is no account lookup or separate HUD in the embedding page.
local function mount_hud(R, svc, topbar, background)
	local function frame(parent, name, radius)
		local item = Instance.new("Frame")
		item.Name = name
		item.BorderSizePixel = 0
		item.BackgroundColor3 = background
		item.BackgroundTransparency = 0.14
		item.ZIndex = 8
		local corner = Instance.new("UICorner")
		corner.CornerRadius = UDim.new(0, radius)
		corner.Parent = item
		item.Parent = parent
		return item
	end

	local bar = frame(topbar, "HealthBar", 7)
	bar.AnchorPoint = Vector2.new(1, 0)
	bar.Position = UDim2.new(1, -12, 0, 26)
	bar.Size = UDim2.fromOffset(128, 14)
	bar.Visible = false
	local fill = frame(bar, "Fill", 5)
	fill.Position = UDim2.fromOffset(2, 2)
	fill.BackgroundTransparency = 0
	fill.ZIndex = 9
	local previous_health = nil

	local function update_health()
		local player = svc.Players.LocalPlayer
		local character = player and player.Character
		local hum = character and character:FindFirstChildOfClass("Humanoid")
		local fraction = nil
		if hum and hum.MaxHealth > 0 and hum.Health < hum.MaxHealth and R.core_gui_enabled("Health") then
			fraction = math.clamp(hum.Health / hum.MaxHealth, 0, 1)
		end
		if fraction == previous_health then return end
		previous_health = fraction
		bar.Visible = fraction ~= nil
		if fraction then
			fill.Size = UDim2.fromOffset(math.round(124 * fraction), 10)
			fill.BackgroundColor3 = Color3.fromHSV(fraction * 0.36, 0.79, 0.96)
		end
	end

	-- Retain the fallback's compact leaderboard, sharing the same toggle
	-- between the topbar and Tab. Reuse rows so an idle list stays idle.
	local card = frame(topbar, "PlayerListCard", 10)
	card.AnchorPoint = Vector2.new(1, 0)
	card.Position = UDim2.new(1, -12, 0, 64)
	card.Size = UDim2.fromOffset(200, 66)
	card.Visible = false
	local rows = {}
	local requested = nil
	local elapsed = 0

	local function label(name, y)
		local item = Instance.new("TextLabel")
		item.Name = name
		item.Position = UDim2.fromOffset(10, y)
		item.Size = UDim2.new(1, -20, 0, 22)
		item.BackgroundTransparency = 1
		item.TextColor3 = Color3.fromRGB(247, 247, 248)
		item.TextSize = 14
		item.TextXAlignment = Enum.TextXAlignment.Left
		item.TextTruncate = Enum.TextTruncate.AtEnd
		item.Font = Enum.Font.BuilderSansMedium
		item.ZIndex = 9
		item.Parent = card
		return item
	end
	local header = label("Header", 6)
	header.Text = "People"
	header.TextColor3 = Color3.fromRGB(190, 195, 205)
	header.TextSize = 13
	header.Font = Enum.Font.BuilderSansBold

	local function row_text(player)
		local name = player.DisplayName ~= "" and player.DisplayName or player.Name
		local stats = player:FindFirstChild("leaderstats")
		if stats then
			for _, stat in stats:GetChildren() do
				if stat:IsA("ValueBase") and stat.Value ~= nil then
					return name .. "  " .. stat.Name .. "  " .. tostring(stat.Value)
				end
			end
		end
		return name
	end

	local function refresh()
		local players = svc.Players:GetPlayers()
		for index, player in players do
			local row = rows[index] or label("P" .. index, 30 + (index - 1) * 24)
			local text = row_text(player)
			if row.Text ~= text then row.Text = text end
			rows[index] = row
		end
		for index = #rows, #players + 1, -1 do
			rows[index]:Destroy()
			rows[index] = nil
		end
		local size = UDim2.fromOffset(200, math.max(66, 38 + #rows * 24))
		if card.Size ~= size then card.Size = size end
	end

	local function toggle()
		if topbar.Enabled and R.core_gui_enabled("PlayerList") then
			requested = not card.Visible
		end
	end

	local function step(dt)
		if not topbar.Enabled then return end
		update_health()
		local visible = requested
		if visible == nil then
			local width = R.viewport_size()
			-- Narrow panels need space for game-authored HUD and controls.
			visible = R.offline_preview and width >= 800
		end
		visible = visible and R.core_gui_enabled("PlayerList")
		if visible then
			elapsed += dt
			if not card.Visible or elapsed >= 0.5 then
				elapsed = 0
				refresh()
			end
		end
		if card.Visible ~= visible then card.Visible = visible end
	end
	return { step = step, toggle = toggle }
end
