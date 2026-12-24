-- SetCore("SendNotification"): cards at the bottom right, the newest on top.
-- Title and Text are required, Duration is 5 seconds unless given, Callback is
-- invoked with the text of the button that was pressed
-- (create.roblox.com/docs/reference/engine/classes/StarterGui#SetCore).
local function mount_notifications(core)
	local MOST = 3
	local gui = make("ScreenGui", core, {
		Name = "Notifications",
		ResetOnSpawn = false,
		DisplayOrder = 8,
		ZIndexBehavior = Enum.ZIndexBehavior.Sibling,
		Enabled = false,
	})
	local stack = make("Frame", gui, {
		Name = "Stack",
		AnchorPoint = Vector2.new(1, 1),
		Position = UDim2.new(1, -8, 1, -8),
		Size = UDim2.new(0, 232, 1, -16),
		BackgroundTransparency = 1,
	})
	make("UIListLayout", stack, {
		Padding = UDim.new(0, 8),
		VerticalAlignment = Enum.VerticalAlignment.Bottom,
		SortOrder = Enum.SortOrder.LayoutOrder,
	})
	local waiting, shown, order = {}, 0, 0

	local show_next
	local function add_buttons(texts, info, close)
		local names = {}
		for _, text in { info.Button1 or "", info.Button2 or "" } do
			if type(text) == "string" and text ~= "" then table.insert(names, text) end
		end
		if #names == 0 then return end
		local bar = make("Frame", texts, { Name = "Buttons", LayoutOrder = 3, Size = UDim2.new(1, 0, 0, 38), BackgroundTransparency = 1 })
		for index, text in names do
			local button = make("TextButton", bar, {
				Name = "Button" .. index,
				Position = UDim2.new((index - 1) / #names, if index > 1 then 3 else 0, 0, 8),
				Size = UDim2.new(1 / #names, if #names > 1 then -3 else 0, 0, 30),
				BackgroundColor3 = THEME.hover,
				BackgroundTransparency = 0.88,
				Text = text,
				TextTruncate = Enum.TextTruncate.AtEnd,
				TextSize = 15,
				FontFace = THEME.bold,
				TextColor3 = THEME.text,
			})
			round(button, 6)
			button.Activated:Connect(function()
				local callback = info.Callback
				if close() and typeof(callback) == "Instance" and callback:IsA("BindableFunction") then
					callback:Invoke(text)
				end
			end)
		end
	end
	local function show(info)
		order += 1
		shown += 1
		gui.Enabled = true
		local card = make("Frame", stack, {
			Name = "Notification",
			LayoutOrder = -order,
			Size = UDim2.new(1, 0, 0, 0),
			AutomaticSize = Enum.AutomaticSize.Y,
			BackgroundColor3 = THEME.surface,
			BackgroundTransparency = 0.08,
			InputSink = Enum.InputSink.All,
		})
		round(card, 8)
		make("UIPadding", card, {
			PaddingTop = UDim.new(0, 10), PaddingBottom = UDim.new(0, 10),
			PaddingLeft = UDim.new(0, 12), PaddingRight = UDim.new(0, 12),
		})
		local pictured = type(info.Icon) == "string" and info.Icon ~= ""
		local left = if pictured then 48 else 0
		if pictured then
			make("ImageLabel", card, { Name = "Image", Size = UDim2.fromOffset(40, 40), BackgroundTransparency = 1, Image = info.Icon })
		end
		local texts = make("Frame", card, {
			Name = "Texts",
			Position = UDim2.fromOffset(left, 0),
			Size = UDim2.new(1, -left, 0, if pictured then 40 else 0),
			AutomaticSize = Enum.AutomaticSize.Y,
			BackgroundTransparency = 1,
		})
		make("UIListLayout", texts, { Padding = UDim.new(0, 2), SortOrder = Enum.SortOrder.LayoutOrder })
		for index, text in { info.Title, info.Text } do
			label(texts, {
				Name = if index == 1 then "Title" else "Text",
				LayoutOrder = index,
				Size = UDim2.fromScale(1, 0),
				AutomaticSize = Enum.AutomaticSize.Y,
				TextWrapped = true,
				Text = text,
				TextSize = if index == 1 then 17 else 15,
				FontFace = if index == 1 then THEME.bold else THEME.regular,
				TextColor3 = if index == 1 then THEME.text else THEME.muted,
			})
		end
		local open = true
		local function close()
			if not open then return false end
			open = false
			card:Destroy()
			shown -= 1
			show_next()
			return true
		end
		add_buttons(texts, info, close)
		task.delay(tonumber(info.Duration) or 5, close)
	end
	function show_next()
		while shown < MOST and #waiting > 0 do show(table.remove(waiting, 1)) end
		if shown == 0 then gui.Enabled = false end
	end
	return {
		send = function(info)
			table.insert(waiting, info)
			show_next()
		end,
		destroy = function()
			table.clear(waiting)
			gui:Destroy()
		end,
	}
end
