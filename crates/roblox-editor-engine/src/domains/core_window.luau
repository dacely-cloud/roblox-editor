-- Roblox's own takes "2-3 seconds" (devforum 4558256, April 2026).
local BUY_WAIT = 3

-- The window in which the player is asked something (after core_ui_kit.luau).
-- It stands in CoreGui, where no game script can reach, restyle or answer it,
-- over a dimmed screen: `width` by `height` pixels, or as large as a phone
-- allows. While it is open nothing of the game takes a press: `Active` would
-- keep that from the world alone, not from the game's own buttons. Text is
-- placed from the top and buttons from the bottom.
local function window(name, width, height)
	local gui = make("ScreenGui", nil, {
		Name = name,
		DisplayOrder = 1000,
		ResetOnSpawn = false,
		IgnoreGuiInset = true,
	})
	-- Says for as long as it is open that it waits for the person (gui_asking.rs).
	gui:SetAttribute("AsksThePerson", true)
	local shade = make("Frame", gui, {
		Name = "Shade",
		Size = UDim2.fromScale(1, 1),
		BackgroundColor3 = Color3.new(0, 0, 0),
		BackgroundTransparency = 0.5,
		InputSink = Enum.InputSink.All,
	})
	local box = make("Frame", shade, {
		Name = "Dialog",
		AnchorPoint = Vector2.new(0.5, 0.5),
		Position = UDim2.fromScale(0.5, 0.5),
		Size = UDim2.new(1, -24, 1, -24),
		BackgroundColor3 = THEME.surface,
	})
	make("UISizeConstraint", box, { MaxSize = Vector2.new(width, height) })
	round(box, 12)
	local self = { gui = gui, label = label }

	-- `look` changes the plain look of a text.
	function self.text(item, text, y, tall, look)
		local all = {
			Name = item,
			Position = UDim2.fromOffset(20, y),
			Size = UDim2.new(1, -40, 0, tall),
			TextColor3 = THEME.muted,
			TextWrapped = true,
			TextYAlignment = Enum.TextYAlignment.Top,
			Text = text,
		}
		for key, value in look or {} do all[key] = value end
		return label(box, all)
	end

	-- The first line, which leaves room for the mark that closes.
	function self.title(text, tall)
		return self.text("Title", text, 16, tall or 28, {
			Size = UDim2.new(1, -76, 0, tall or 28),
			FontFace = THEME.bold,
			TextColor3 = THEME.text,
			TextSize = 20,
		})
	end

	-- A button wherever `props` puts it; the blue one is what is asked for.
	function self.key(parent, item, text, blue, on_click, props)
		local all = {
			Name = item,
			BackgroundColor3 = if blue then Color3.fromRGB(51, 95, 255) else THEME.hover,
			BackgroundTransparency = if blue then 0 else 0.88,
			TextColor3 = THEME.text,
			FontFace = THEME.bold,
			TextSize = 16,
			Text = text,
		}
		for key, value in props do all[key] = value end
		local made = make("TextButton", parent, all)
		round(made, 8)
		made.Activated:Connect(on_click)
		return made
	end

	-- Along the bottom: on the left (0), on the right (1), or all of it (nil).
	-- `Answer` names the controller's button that presses it (gui_asking.rs).
	function self.button(item, text, side, blue, on_click)
		local made = self.key(box, item, text, blue, on_click, {
			AnchorPoint = Vector2.new(side or 0, 1),
			Position = UDim2.new(side or 0, if side == 1 then -20 else 20, 1, -20),
			Size = if side then UDim2.new(0.5, -26, 0, 40) else UDim2.new(1, -40, 0, 40),
			Modal = true,
		})
		made:SetAttribute("Answer", if blue then "A" else "B")
		return made
	end

	-- A button that spends something takes no press at first, so that a jump or
	-- a click meant for the game buys nothing; a line along it shows the wait.
	function self.later(button)
		button.Interactable = false
		button.BackgroundTransparency, button.TextTransparency = 0.6, 0.5
		local line = make("Frame", button, {
			Name = "Wait",
			AnchorPoint = Vector2.new(0, 1),
			Position = UDim2.fromScale(0, 1),
			Size = UDim2.new(0, 0, 0, 4),
			BackgroundColor3 = THEME.text,
		})
		local fill = TweenInfo.new(BUY_WAIT, Enum.EasingStyle.Linear)
		game:GetService("TweenService"):Create(line, fill, { Size = UDim2.new(1, 0, 0, 4) }):Play()
		task.delay(BUY_WAIT, function()
			line:Destroy()
			button.Interactable = true
			button.BackgroundTransparency, button.TextTransparency = 0, 0
		end)
	end

	-- The mark in the corner that closes.
	function self.corner(item, on_click)
		local made = self.key(box, item, "×", false, on_click, {
			AnchorPoint = Vector2.new(1, 0),
			Position = UDim2.new(1, -12, 0, 12),
			Size = UDim2.fromOffset(36, 36),
			TextSize = 24,
		})
		made:SetAttribute("Answer", "B")
		return made
	end

	function self.field(item, hint, y, tall)
		local made = make("TextBox", box, {
			Name = item,
			Position = UDim2.fromOffset(20, y),
			Size = UDim2.new(1, -40, 0, tall),
			BackgroundColor3 = THEME.hover,
			BackgroundTransparency = 0.88,
			TextColor3 = THEME.text,
			PlaceholderColor3 = THEME.muted,
			PlaceholderText = hint,
			Text = "",
			ClearTextOnFocus = false,
			FontFace = THEME.regular,
			TextSize = 16,
		})
		round(made, 8)
		return made
	end

	-- What scrolls between `y` and `below` pixels from the bottom.
	function self.list(item, y, below)
		return make("ScrollingFrame", box, {
			Name = item,
			Position = UDim2.fromOffset(20, y),
			Size = UDim2.new(1, -40, 1, -y - below),
			BackgroundTransparency = 1,
			ScrollBarThickness = 4,
			CanvasSize = UDim2.new(),
		})
	end

	function self.show()
		gui.Parent = game:GetService("CoreGui")
	end
	return self
end

-- A line at the top of the screen that says what happened.
local function toast(name, text)
	local gui = make("ScreenGui", nil, { Name = name, DisplayOrder = 1001, ResetOnSpawn = false })
	local box = make("Frame", gui, {
		Name = "Toast",
		AnchorPoint = Vector2.new(0.5, 0),
		Position = UDim2.new(0.5, 0, 0, 12),
		Size = UDim2.new(1, -24, 0, 60),
		BackgroundColor3 = THEME.surface,
	})
	make("UISizeConstraint", box, { MaxSize = Vector2.new(400, 60) })
	round(box, 12)
	label(box, {
		Name = "Title",
		Position = UDim2.fromOffset(16, 0),
		Size = UDim2.new(1, -32, 1, 0),
		Text = text,
		TextWrapped = true,
		TextXAlignment = Enum.TextXAlignment.Center,
	})
	gui.Parent = game:GetService("CoreGui")
	return gui
end
