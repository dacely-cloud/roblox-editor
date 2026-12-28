-- The backpack: a bar of numbered tool slots, and a panel above it with the
-- other tools and a search box (the ` key, or Inventory in the controls menu).
-- A tool keeps its slot until it leaves; slots can be dragged onto each other.
local BAR_KEYS = {
	Enum.KeyCode.One, Enum.KeyCode.Two, Enum.KeyCode.Three, Enum.KeyCode.Four, Enum.KeyCode.Five,
	Enum.KeyCode.Six, Enum.KeyCode.Seven, Enum.KeyCode.Eight, Enum.KeyCode.Nine, Enum.KeyCode.Zero,
}

-- One square: a tool's picture or name, its number, a border while it is held.
local function backpack_slot(parent)
	local SIZE = 60
	local button = make("TextButton", parent, {
		Name = "Slot",
		Size = UDim2.fromOffset(SIZE, SIZE),
		BackgroundColor3 = THEME.surface,
		BackgroundTransparency = 0.3,
		Text = "",
		AutoButtonColor = false,
	})
	round(button, 8)
	local border = make("UIStroke", button, {
		Color = Color3.fromRGB(84, 140, 245),
		Thickness = 2,
		ApplyStrokeMode = Enum.ApplyStrokeMode.Border,
		Enabled = false,
	})
	local picture = make("ImageLabel", button, {
		Name = "Picture",
		Position = UDim2.fromOffset(6, 6),
		Size = UDim2.new(1, -12, 1, -12),
		BackgroundTransparency = 1,
	})
	local title = label(button, {
		Name = "ToolName",
		Position = UDim2.fromOffset(3, 3),
		Size = UDim2.new(1, -6, 1, -6),
		TextSize = 14,
		TextWrapped = true,
		TextTruncate = Enum.TextTruncate.AtEnd,
		TextXAlignment = Enum.TextXAlignment.Center,
	})
	local number = label(button, {
		Name = "Number",
		Position = UDim2.fromOffset(5, 2),
		Size = UDim2.fromOffset(16, 16),
		TextSize = 13,
		FontFace = THEME.bold,
		ZIndex = 2,
	})
	local tip = label(button, {
		Name = "ToolTip",
		AnchorPoint = Vector2.new(0.5, 1),
		Position = UDim2.new(0.5, 0, 0, -6),
		Size = UDim2.fromOffset(0, 24),
		AutomaticSize = Enum.AutomaticSize.X,
		BackgroundColor3 = THEME.surface,
		BackgroundTransparency = 0.08,
		TextSize = 14,
		Visible = false,
		ZIndex = 6,
	})
	round(tip, 6)
	make("UIPadding", tip, { PaddingLeft = UDim.new(0, 8), PaddingRight = UDim.new(0, 8) })
	local slot = { button = button, index = 0, tool = nil }
	local shown = {}
	local function put(item, property, value)
		local key = item.Name .. property
		if shown[key] == value then return end
		shown[key] = value
		item[property] = value
	end
	-- A script can change or clear ToolTip while the pointer stays still.
	local hovered = false
	function slot.hover(on)
		hovered = on
		local text = if on and slot.tool then slot.tool.ToolTip else ""
		put(tip, "Text", text)
		put(tip, "Visible", text ~= "")
	end
	function slot.show(tool, held, text)
		slot.tool = tool
		local image = if tool then tool.TextureId else ""
		put(picture, "Image", image)
		put(title, "Text", if tool and image == "" then tool.Name else "")
		put(number, "Text", text)
		put(button, "BackgroundTransparency", if tool then 0.3 else 0.65)
		put(border, "Enabled", held)
		if hovered then slot.hover(true) end
	end
	button.MouseEnter:Connect(function() slot.hover(true) end)
	button.MouseLeave:Connect(function() slot.hover(false) end)
	return slot
end

local function mount_backpack(R, svc, core)
	local PITCH, GAP, SEARCH = 65, 5, 40
	local input = svc.UserInputService
	local gui = make("ScreenGui", core, {
		Name = "Backpack",
		ResetOnSpawn = false,
		DisplayOrder = 2,
		ZIndexBehavior = Enum.ZIndexBehavior.Sibling,
	})
	local bar = make("Frame", gui, {
		Name = "Hotbar",
		-- (its tooltips lie over the open inventory)
		ZIndex = 2,
		AnchorPoint = Vector2.new(0.5, 1),
		Position = UDim2.new(0.5, 0, 1, -GAP),
		BackgroundTransparency = 1,
	})
	local panel = make("Frame", gui, {
		Name = "Inventory",
		AnchorPoint = Vector2.new(0.5, 1),
		Position = UDim2.new(0.5, 0, 1, -PITCH - 2 * GAP),
		BackgroundColor3 = THEME.surface,
		BackgroundTransparency = 0.2,
		Visible = false,
		InputSink = Enum.InputSink.All,
	})
	round(panel, 8)
	local search = make("TextBox", panel, {
		Name = "Search",
		AnchorPoint = Vector2.new(1, 0),
		Position = UDim2.new(1, -GAP, 0, GAP),
		Size = UDim2.fromOffset(200, SEARCH - 2 * GAP),
		BackgroundColor3 = THEME.hover,
		BackgroundTransparency = 0.88,
		Text = "",
		PlaceholderText = "Search",
		PlaceholderColor3 = THEME.muted,
		TextColor3 = THEME.text,
		TextSize = 15,
		FontFace = THEME.regular,
		TextXAlignment = Enum.TextXAlignment.Left,
		ClearTextOnFocus = false,
	})
	round(search, 6)
	make("UIPadding", search, { PaddingLeft = UDim.new(0, 8), PaddingRight = UDim.new(0, 8) })
	local grid = make("ScrollingFrame", panel, {
		Name = "Tools",
		Position = UDim2.fromOffset(0, SEARCH),
		Size = UDim2.new(1, 0, 1, -SEARCH),
		BackgroundTransparency = 1,
		ScrollBarThickness = 4,
		ScrollingDirection = Enum.ScrollingDirection.Y,
	})
	local ghost = make("ImageLabel", gui, {
		Name = "Dragged",
		AnchorPoint = Vector2.new(0.5, 0.5),
		Size = UDim2.fromOffset(48, 48),
		BackgroundColor3 = THEME.hover,
		BackgroundTransparency = 0.6,
		Visible = false,
		ZIndex = 20,
	})
	round(ghost, 8)

	local tools = {} -- slot number → tool
	local last = 0 -- the highest number in use
	local size = 10 -- slots on the bar
	local open = false
	local dirty = true
	local waited = 0
	local bar_slots, grid_slots = {}, {}
	local connections, watching = {}, {}
	local pack, character = nil, nil
	-- A press on a slot: { slot, from, moved }.
	local press = nil

	local function holder(item) return item ~= nil and item.Parent == character end
	local function toggle_tool(tool)
		local human = character and character:FindFirstChildOfClass("Humanoid")
		if not tool or not human or human.Health <= 0 then return end
		if holder(tool) then human:UnequipTools() else human:EquipTool(tool) end
	end

	local function changed() dirty = true end
	local function watch()
		local player = svc.Players.LocalPlayer
		local new_pack = player and player:FindFirstChildOfClass("Backpack")
		local new_character = player and player.Character
		if new_pack == pack and new_character == character then return end
		pack, character = new_pack, new_character
		for _, connection in watching do connection:Disconnect() end
		watching = {}
		for _, from in { pack or false, character or false } do
			if from then
				table.insert(watching, from.ChildAdded:Connect(changed))
				table.insert(watching, from.ChildRemoved:Connect(changed))
			end
		end
		dirty = true
	end

	-- Gives new tools the first free numbers and frees those of tools gone.
	local function collect()
		local present, fresh, known = {}, {}, {}
		for index = 1, last do
			if tools[index] then known[tools[index]] = true end
		end
		for _, from in { character or false, pack or false } do
			for _, item in if from then from:GetChildren() else {} do
				if item:IsA("BackpackItem") then
					present[item] = true
					if not known[item] then table.insert(fresh, item) end
				end
			end
		end
		for index = 1, last do
			if tools[index] and not present[tools[index]] then tools[index] = nil end
		end
		local free = 1
		for _, item in fresh do
			while tools[free] do free += 1 end
			tools[free] = item
			last = math.max(last, free)
		end
		while last > 0 and not tools[last] do last -= 1 end
	end

	local function pressed(slot, at)
		if at.UserInputType == Enum.UserInputType.MouseButton1 or at.UserInputType == Enum.UserInputType.Touch then
			press = { slot = slot, from = at.Position, moved = false }
		end
	end
	local function new_slot(parent)
		local slot = backpack_slot(parent)
		slot.button.InputBegan:Connect(function(at) pressed(slot, at) end)
		slot.button.Activated:Connect(function()
			if not (press and press.moved) then toggle_tool(slot.tool) end
		end)
		return slot
	end
	local function place(slots, count, parent, columns, choose)
		for at = 1, math.max(count, #slots) do
			local slot = slots[at]
			if not slot then
				slot = new_slot(parent)
				slots[at] = slot
			end
			local on = at <= count
			if slot.button.Visible ~= on then
				if not on then slot.hover(false) end
				slot.button.Visible = on
			end
			if on then
				local index = choose(at)
				slot.index = index
				slot.button.Position = UDim2.fromOffset(GAP + (at - 1) % columns * PITCH, GAP + (at - 1) // columns * PITCH)
				local keyed = index <= size and not input.TouchEnabled
				slot.show(tools[index], holder(tools[index]), if keyed then tostring(index % 10) else "")
			end
		end
	end

	local function draw()
		local width, height = R.viewport_size()
		size = math.clamp((width - 16 - GAP) // PITCH, 1, if input.TouchEnabled and width < 1024 then 6 else 10)
		local on_bar = {}
		for index = 1, size do
			if tools[index] or open then table.insert(on_bar, index) end
		end
		bar.Size = UDim2.fromOffset(#on_bar * PITCH + GAP, PITCH + GAP)
		place(bar_slots, #on_bar, bar, size, function(at) return on_bar[at] end)
		if not open then return end
		local wanted = search.Text:lower()
		local found = {}
		for index = if wanted == "" then size + 1 else 1, last do
			local tool = tools[index]
			if tool and (wanted == "" or tool.Name:lower():find(wanted, 1, true)) then table.insert(found, index) end
		end
		local rows = math.max(1, math.ceil(#found / size))
		local fitting = math.clamp((height - 58 - 2 * PITCH - SEARCH) // PITCH, 1, 4)
		panel.Size = UDim2.fromOffset(size * PITCH + GAP, SEARCH + math.min(rows, fitting) * PITCH + GAP)
		grid.CanvasSize = UDim2.fromOffset(0, rows * PITCH + GAP)
		place(grid_slots, #found, grid, size, function(at) return found[at] end)
	end

	local function set_open(on)
		if open == on then return end
		open = on
		panel.Visible = on
		if not on then
			search:ReleaseFocus()
			search.Text = ""
		end
		dirty = true
	end

	local function over(item, at)
		local corner, extent = item.AbsolutePosition, item.AbsoluteSize
		return at.X >= corner.X and at.Y >= corner.Y and at.X < corner.X + extent.X and at.Y < corner.Y + extent.Y
	end
	local function drop(from, at)
		local target = nil
		for _, slots in { bar_slots, grid_slots } do
			for _, slot in slots do
				if slot.button.Visible and over(slot.button, at) then target = slot.index end
			end
		end
		if not target and open and over(panel, at) and from <= size then
			target = size + 1
			while tools[target] do target += 1 end
		end
		if not target or target == from then return end
		tools[from], tools[target] = tools[target], tools[from]
		last = math.max(last, target)
		dirty = true
	end

	local function step_tool(by)
		local filled = {}
		local held = 0
		for index = 1, size do
			if tools[index] then
				table.insert(filled, tools[index])
				if holder(tools[index]) then held = #filled end
			end
		end
		if #filled == 0 then return end
		-- (past either end the hands are empty)
		local next_tool = (held + by) % (#filled + 1)
		toggle_tool(filled[if next_tool == 0 then held else next_tool])
	end

	table.insert(connections, search:GetPropertyChangedSignal("Text"):Connect(changed))
	table.insert(connections, input.InputBegan:Connect(function(at, processed)
		if processed or not gui.Enabled or input:GetFocusedTextBox() then return end
		local key = at.KeyCode
		local index = table.find(BAR_KEYS, key)
		if index then
			if index <= size then toggle_tool(tools[index]) end
		elseif key == Enum.KeyCode.Backquote then
			set_open(not open)
		elseif key == Enum.KeyCode.ButtonR1 then
			step_tool(1)
		elseif key == Enum.KeyCode.ButtonL1 then
			step_tool(-1)
		end
	end))
	table.insert(connections, input.InputChanged:Connect(function(at)
		if not press or not press.slot.tool then return end
		if at.UserInputType ~= Enum.UserInputType.MouseMovement and at.UserInputType ~= Enum.UserInputType.Touch then return end
		if not press.moved and (at.Position - press.from).Magnitude < 8 then return end
		press.moved = true
		ghost.Image = press.slot.tool.TextureId
		ghost.Position = UDim2.fromOffset(at.Position.X, at.Position.Y)
		ghost.Visible = true
	end))
	table.insert(connections, input.InputEnded:Connect(function(at)
		if not press or (at.UserInputType ~= Enum.UserInputType.MouseButton1 and at.UserInputType ~= Enum.UserInputType.Touch) then return end
		ghost.Visible = false
		if press.moved then drop(press.slot.index, at.Position) end
		-- (Activated of the same release still asks whether it was a drag)
		local done = press
		task.defer(function() if press == done then press = nil end end)
	end))

	local view_was = nil
	return {
		toggle = function() set_open(not open) end,
		step = function(dt, menu_open)
			local on = R.core_gui_enabled("Backpack") and not menu_open
			if gui.Enabled ~= on then
				gui.Enabled = on
				if not on then set_open(false) end
			end
			if not on then return end
			watch()
			waited += dt
			local width, height = R.viewport_size()
			local view = width * 10000 + height
			-- (a tool's own name, picture and tip can change at any time)
			if dirty or view ~= view_was or (last > 0 and waited >= 0.5) then
				if dirty then collect() end
				dirty, view_was, waited = false, view, 0
				draw()
			end
		end,
		destroy = function()
			for _, connection in connections do connection:Disconnect() end
			for _, connection in watching do connection:Disconnect() end
			gui:Destroy()
		end,
	}
end
