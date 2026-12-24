-- The top bar: the menu button, and a pill with the controls menu and the
-- chat button. A row of the controls menu leaves when its CoreGuiType is off,
-- Report always stays (DevForum, "Updated Experience Controls Now Live",
-- 2024-10-15).
local function mount_top_bar(R, svc, topbar, player_list, backpack, toggle_chat)
	local ROW_HEIGHT = 44
	-- (a mark of our own: this is not the Roblox client)
	local menu_button = make("Frame", topbar, {
		Name = "MenuButton",
		Position = UDim2.fromOffset(16, 12),
		Size = UDim2.fromOffset(44, 44),
		BackgroundColor3 = THEME.surface,
		BackgroundTransparency = 0.08,
	})
	round(menu_button)
	local menu_light = highlight(menu_button, UDim2.fromScale(1, 1))
	icon(R, menu_button, "cube", 24)

	local pill = make("Frame", topbar, {
		Name = "Controls",
		Position = UDim2.fromOffset(68, 12),
		Size = UDim2.fromOffset(96, 44),
		BackgroundColor3 = THEME.surface,
		BackgroundTransparency = 0.08,
	})
	round(pill)
	local function slot(name, x, icon_name)
		local frame = make("Frame", pill, { Name = name, Position = UDim2.fromOffset(x, 0), Size = UDim2.fromOffset(44, 44), BackgroundTransparency = 1 })
		return frame, highlight(frame, UDim2.fromOffset(36, 36)), icon(R, frame, icon_name, 24)
	end
	local more, more_light, more_icon = slot("More", 4, "menu-2")
	local chat, chat_light, chat_icon = slot("Chat", 48, "message")
	local badge = make("Frame", chat, {
		Name = "Unread",
		Size = UDim2.fromOffset(9, 9),
		Position = UDim2.new(1, -13, 0, 8),
		BackgroundColor3 = Color3.fromRGB(255, 72, 72),
		Visible = false,
		ZIndex = 4,
	})
	round(badge)

	local menu = make("Frame", topbar, {
		Name = "ControlsMenu",
		Position = UDim2.fromOffset(68, 62),
		BackgroundColor3 = THEME.surface,
		BackgroundTransparency = 0.04,
		Visible = false,
		ZIndex = 10,
		InputSink = Enum.InputSink.All,
	})
	round(menu, 12)
	local rows = {}
	local open = false
	local function set_open(on)
		if open == on then return end
		open = on
		menu.Visible = on
		more_icon.Text = R.icon(if on then "x" else "menu-2")
		if not on then return end
		local y = 6
		for _, row in rows do
			row.frame.Visible = row.shown()
			if row.frame.Visible then
				row.frame.Position = UDim2.fromOffset(6, y)
				y += ROW_HEIGHT
				local dim = if row.ready() then 0 else 0.6
				row.icon.TextTransparency = dim
				row.label.TextTransparency = dim
			end
		end
		menu.Size = UDim2.fromOffset(212, y + 6)
	end
	local function add(icon_name, text, shown, ready, on_click)
		local frame = make("Frame", menu, { Name = text, Size = UDim2.new(1, -12, 0, ROW_HEIGHT), BackgroundTransparency = 1 })
		local light = highlight(frame, UDim2.fromScale(1, 1), 8)
		local holder = make("Frame", frame, { Name = "IconHolder", Size = UDim2.fromOffset(44, ROW_HEIGHT), BackgroundTransparency = 1 })
		table.insert(rows, {
			frame = frame, shown = shown, ready = ready,
			icon = icon(R, holder, icon_name, 22),
			label = label(frame, { Name = "Label", Position = UDim2.fromOffset(46, 0), Size = UDim2.new(1, -50, 1, 0), Text = text, TextSize = 17 }),
		})
		hit_area(frame, "Button", light, function()
			if not ready() then return end
			set_open(false)
			on_click()
		end)
	end
	local function always() return true end
	local function when(core_gui) return function() return R.core_gui_enabled(core_gui) end end
	local function ask(request) return function() R.core_request(request) end end
	add("flag", "Report", always, always, ask("Report"))
	add("list-numbers", "Leaderboard", when("PlayerList"), always, player_list.toggle)
	add("mood-smile", "Emotes", when("EmotesMenu"), always, ask("Emotes"))
	add("backpack", "Inventory", when("Backpack"), always, backpack.toggle)
	add("refresh", "Respawn", always, R.reset_enabled, ask("Respawn"))

	hit_area(menu_button, "MenuHitArea", menu_light, function()
		set_open(false)
		R.core_request("Menu")
	end)
	hit_area(more, "MoreHitArea", more_light, function() set_open(not open) end)
	hit_area(chat, "ChatHitArea", chat_light, function()
		set_open(false)
		toggle_chat()
	end)

	-- A press anywhere else closes the menu, and still reaches the game.
	local function inside(frame, at)
		local corner, size = frame.AbsolutePosition, frame.AbsoluteSize
		return at.X >= corner.X and at.Y >= corner.Y and at.X < corner.X + size.X and at.Y < corner.Y + size.Y
	end
	local pressed = svc.UserInputService.InputBegan:Connect(function(input)
		local kind = input.UserInputType
		if not open or (kind ~= Enum.UserInputType.MouseButton1 and kind ~= Enum.UserInputType.Touch) then return end
		if not inside(menu, input.Position) and not inside(pill, input.Position) then set_open(false) end
	end)

	local chat_was = nil
	return {
		-- The chat button: there at all, its window open, messages unread.
		show_chat = function(available, visible, unread)
			local state = (if available then 1 else 0) + (if visible then 2 else 0) + (if unread then 4 else 0)
			if state == chat_was then return end
			chat_was = state
			chat.Visible = available
			pill.Size = UDim2.fromOffset(if available then 96 else 52, 44)
			chat_icon.TextTransparency = if visible then 0 else 0.45
			badge.Visible = unread and not visible
		end,
		destroy = function() pressed:Disconnect() end,
	}
end
