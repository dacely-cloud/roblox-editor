-- Dialog and DialogChoice (after core_ui_kit.luau): a mark over whoever can be
-- spoken to, their words in a chat bubble, and the player's choices in a card
-- over the tools. From the classes' reference pages; the look, and the choices
-- going by Name, are our own. `D` is what gui_input.luau hands over.
local D = ...
local players, run, input = game:GetService("Players"), game:GetService("RunService"), game:GetService("UserInputService")
local me = players.LocalPlayer
local MARK = {
	[Enum.DialogPurpose.Quest] = "!",
	[Enum.DialogPurpose.Help] = "?",
	[Enum.DialogPurpose.Shop] = "$",
}
local TONE = {
	[Enum.DialogTone.Neutral] = Color3.fromRGB(51, 95, 230),
	[Enum.DialogTone.Friendly] = Color3.fromRGB(45, 160, 85),
	[Enum.DialogTone.Enemy] = Color3.fromRGB(205, 55, 55),
}

local card = make("Frame", D.coregui, {
	Name = "Choices",
	AnchorPoint = Vector2.new(0.5, 1),
	Position = UDim2.new(0.5, 0, 1, -84),
	Size = UDim2.new(1, -32, 0, 0),
	AutomaticSize = Enum.AutomaticSize.Y,
	BackgroundColor3 = THEME.surface,
	BackgroundTransparency = 0.08,
	InputSink = Enum.InputSink.All,
	Visible = false,
})
round(card, 8)
make("UISizeConstraint", card, { MaxSize = Vector2.new(420, math.huge) })
make("UIPadding", card, {
	PaddingTop = UDim.new(0, 6), PaddingBottom = UDim.new(0, 6),
	PaddingLeft = UDim.new(0, 6), PaddingRight = UDim.new(0, 6),
})
make("UIListLayout", card, { Padding = UDim.new(0, 2), SortOrder = Enum.SortOrder.LayoutOrder })

local marks = {}
local talking, turn = nil, 0

local function distance(part)
	local root = me.Character and me.Character:FindFirstChild("HumanoidRootPart")
	return if root then (root.Position - part.Position).Magnitude else math.huge
end

local function clear()
	card.Visible = false
	for _, row in card:GetChildren() do
		if row:IsA("GuiButton") then row:Destroy() end
	end
end

local function finish()
	local dialog = talking
	if not dialog then return end
	talking = nil
	turn += 1
	clear()
	dialog.InUse = false
	D.rrs:WaitForChild("SetDialogInUse"):FireServer(dialog, false)
end

local function say(part, text)
	if part and text ~= "" then D.chat_local(part, text, Enum.ChatColor.White) end
end

local offer
local function row(order, text, tone, on_click)
	local button = make("TextButton", card, {
		Name = "Choice" .. order,
		LayoutOrder = order,
		Size = UDim2.fromScale(1, 0),
		AutomaticSize = Enum.AutomaticSize.Y,
		BackgroundColor3 = THEME.hover,
		BackgroundTransparency = 1,
		AutoButtonColor = false,
		Text = text,
		TextWrapped = true,
		TextSize = 18,
		FontFace = THEME.regular,
		TextColor3 = THEME.text,
		TextXAlignment = Enum.TextXAlignment.Left,
	})
	round(button, 6)
	make("UISizeConstraint", button, { MinSize = Vector2.new(0, if input.TouchEnabled then 44 else 36) })
	make("UIPadding", button, {
		PaddingTop = UDim.new(0, 6), PaddingBottom = UDim.new(0, 6),
		PaddingLeft = UDim.new(0, 14), PaddingRight = UDim.new(0, 10),
	})
	local bar = make("Frame", button, {
		Name = "Tone",
		AnchorPoint = Vector2.new(0, 0.5),
		Position = UDim2.new(0, -10, 0.5, 0),
		Size = UDim2.new(0, 3, 0, 18),
		BackgroundColor3 = tone,
	})
	round(bar)
	button.MouseEnter:Connect(function() button.BackgroundTransparency = 0.88 end)
	button.MouseLeave:Connect(function() button.BackgroundTransparency = 1 end)
	button.Activated:Connect(on_click)
end

-- What can be said now: `from` is the Dialog, or the choice made last.
function offer(from)
	clear()
	local dialog = talking
	local choices = {}
	for _, child in from:GetChildren() do
		if child:IsA("DialogChoice") then table.insert(choices, child) end
	end
	table.sort(choices, function(a, b) return a.Name < b.Name end)
	if #choices == 0 and not from.GoodbyeChoiceActive then
		return finish()
	end
	local tone = TONE[dialog.Tone]
	for order, choice in choices do
		row(order, choice.UserDialog, tone, function()
			clear()
			turn += 1
			local mine = turn
			D.signal(dialog, me, choice)
			say(me.Character and me.Character:FindFirstChild("Head"), choice.UserDialog)
			-- (time to read it before the answer: an estimate)
			task.wait(1)
			if turn ~= mine then return end
			say(dialog.Parent, choice.ResponseDialog)
			offer(choice)
		end)
	end
	if from.GoodbyeChoiceActive then
		local text = if from.GoodbyeDialog ~= "" then from.GoodbyeDialog else "Goodbye"
		row(#choices + 1, text, THEME.muted, function()
			say(me.Character and me.Character:FindFirstChild("Head"), text)
			finish()
		end)
	end
	card.Visible = true
end

local function free(dialog)
	return dialog.BehaviorType == Enum.DialogBehaviorType.MultiplePlayers or not dialog.InUse
end

local function begin(dialog)
	if talking or not free(dialog) or distance(dialog.Parent) > dialog.ConversationDistance then return end
	talking = dialog
	turn += 1
	dialog.InUse = true
	D.rrs:WaitForChild("SetDialogInUse"):FireServer(dialog, true)
	say(dialog.Parent, dialog.InitialPrompt)
	offer(dialog)
end

local function add_mark(dialog)
	if marks[dialog] then return end
	local gui = make("BillboardGui", D.coregui, {
		Name = "Mark",
		Size = UDim2.fromOffset(44, 44),
		AlwaysOnTop = true,
		Active = true,
		Enabled = false,
	})
	local button = make("TextButton", gui, {
		Name = "Talk",
		Size = UDim2.fromScale(1, 1),
		FontFace = THEME.bold,
		TextSize = 28,
		TextColor3 = THEME.text,
	})
	round(button)
	make("UIStroke", button, { Thickness = 2, Color = THEME.text, ApplyStrokeMode = Enum.ApplyStrokeMode.Border })
	button.Activated:Connect(function() begin(dialog) end)
	marks[dialog] = { gui = gui, button = button }
end

local function drop_mark(dialog)
	if talking == dialog then finish() end
	local mark = marks[dialog]
	marks[dialog] = nil
	if mark then mark.gui:Destroy() end
end

local function step()
	for dialog, mark in marks do
		local part = dialog.Parent
		local on = part ~= nil and part:IsA("BasePart") and dialog:IsDescendantOf(workspace)
		if on and talking == nil and free(dialog) then
			on = distance(part) <= math.max(dialog.TriggerDistance, dialog.ConversationDistance)
		else
			on = false
		end
		if on then
			local gui, button = mark.gui, mark.button
			gui.Adornee = part
			gui.StudsOffsetWorldSpace = dialog.TriggerOffset + Vector3.new(0, part.Size.Y / 2 + 1.5, 0)
			button.Text = MARK[dialog.Purpose]
			button.BackgroundColor3 = TONE[dialog.Tone]
		end
		if mark.gui.Enabled ~= on then mark.gui.Enabled = on end
	end
	if talking then
		local part = talking.Parent
		local human = me.Character and me.Character:FindFirstChildOfClass("Humanoid")
		if not part or not part:IsA("BasePart") or not human or human.Health <= 0
			or distance(part) > talking.ConversationDistance then
			finish()
		end
	end
end

for _, dialog in D.dialogs() do add_mark(dialog) end
D.item_added:Connect(add_mark)
D.item_removed:Connect(drop_mark)
while run.Heartbeat:Wait() do
	if next(marks) then step() end
end
