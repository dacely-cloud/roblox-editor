-- Shared pieces of the player's fallback interface (the files after this one
-- in players_chat.rs's LUAU_UI). Drawn from public pictures and documentation;
-- the icons are Tabler's (assets/tabler, MIT).
local THEME = {
	surface = Color3.fromRGB(18, 18, 21),
	text = Color3.fromRGB(247, 247, 248),
	muted = Color3.fromRGB(190, 195, 205),
	hover = Color3.fromRGB(208, 217, 251),
	regular = Font.new("rbxasset://fonts/families/BuilderSans.json", Enum.FontWeight.Medium),
	bold = Font.new("rbxasset://fonts/families/BuilderSans.json", Enum.FontWeight.Bold),
	icons = Font.new("rbxasset://fonts/families/CoreIcons.json"),
}

local function make(class, parent, props)
	local item = Instance.new(class)
	if item:IsA("GuiObject") then item.BorderSizePixel = 0 end
	for name, value in props do item[name] = value end
	item.Parent = parent
	return item
end

-- Rounded by `radius` pixels, or fully.
local function round(parent, radius)
	return make("UICorner", parent, { CornerRadius = if radius then UDim.new(0, radius) else UDim.new(1, 0) })
end

local function label(parent, props)
	local all = {
		BackgroundTransparency = 1,
		TextColor3 = THEME.text,
		TextSize = 16,
		FontFace = THEME.regular,
		TextXAlignment = Enum.TextXAlignment.Left,
	}
	for name, value in props do all[name] = value end
	return make("TextLabel", parent, all)
end

-- One of Tabler's outline icons, centred in `size` pixels.
local function icon(R, parent, name, size)
	return label(parent, {
		Name = "Icon",
		AnchorPoint = Vector2.new(0.5, 0.5),
		Position = UDim2.fromScale(0.5, 0.5),
		Size = UDim2.fromOffset(size, size),
		FontFace = THEME.icons,
		TextSize = size,
		Text = R.icon(name),
		TextXAlignment = Enum.TextXAlignment.Center,
	})
end

local function highlight(parent, size, radius)
	local item = make("Frame", parent, {
		Name = "Highlighter",
		AnchorPoint = Vector2.new(0.5, 0.5),
		Position = UDim2.fromScale(0.5, 0.5),
		Size = size,
		BackgroundColor3 = THEME.hover,
		BackgroundTransparency = 0.9,
		Visible = false,
	})
	round(item, radius)
	return item
end

-- A clickable area whose `light` shows while the pointer is on it.
local function hit_area(parent, name, light, on_click)
	local button = make("TextButton", parent, {
		Name = name,
		Size = UDim2.fromScale(1, 1),
		BackgroundTransparency = 1,
		Text = "",
		AutoButtonColor = false,
		ZIndex = 5,
	})
	button.MouseEnter:Connect(function() light.Visible = true end)
	button.MouseLeave:Connect(function() light.Visible = false end)
	button.Activated:Connect(on_click)
	return button
end
