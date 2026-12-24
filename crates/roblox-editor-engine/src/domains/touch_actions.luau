-- The on-screen buttons of ContextActionService:BindAction(.., true, ..) on a
-- client with a touchscreen, also in the editor beside Roblox's core scripts,
-- whose own script for them is not started (AddCoreScriptLocal). The tree, its
-- names and the limit of seven are documented (ContextActionService reference);
-- the frame, the sizes and the seven places are those of Roblox's published
-- Core-Scripts. The circles are our own drawings.
local pictures, call = ...
local input, players -- (services; this file is read before there is a game)
local PLACES = {
	Vector2.new(123, 70), Vector2.new(30, 60), Vector2.new(180, 160), Vector2.new(85, -25),
	Vector2.new(185, -25), Vector2.new(185, 260), Vector2.new(216, 65),
}
local slots = {} -- [place] = the action whose button is there
local gui, frame
local up, down
local waiting -- the connection that waits for a touchscreen

local function text(value)
	return if type(value) == "string" then value else ""
end

-- One gui for the whole game: a button lasts as long as its action, which a
-- new character does not end. A game may delete the gui; the next button makes
-- another.
local function buttons_frame()
	if gui and gui.Parent then return frame end
	local player = players.LocalPlayer
	local home = player and player:FindFirstChildOfClass("PlayerGui")
	if not home then return nil end
	table.clear(slots)
	up, down = pictures()
	gui = Instance.new("ScreenGui")
	gui.Name = "ContextActionGui"
	gui.ResetOnSpawn = false
	frame = Instance.new("Frame")
	frame.Name = "ContextButtonFrame"
	frame.BackgroundTransparency = 1
	frame.Position = UDim2.fromScale(0.7, 0.5)
	frame.Size = UDim2.fromScale(0.3, 0.5)
	frame.Visible = not input.ModalEnabled
	frame.Parent = gui
	local shown = frame
	local modal = input:GetPropertyChangedSignal("ModalEnabled"):Connect(function()
		shown.Visible = not input.ModalEnabled
	end)
	gui.Destroying:Once(function() modal:Disconnect() end)
	gui.Parent = home
	return frame
end

-- The finger that pressed the button holds the action until it lifts, wherever it goes.
local function listen(action, button)
	local finger
	local moved, lifted
	local function release()
		finger = nil
		moved:Disconnect()
		lifted:Disconnect()
		if button.Image == down then button.Image = up end
	end
	local function lift(touch)
		if touch ~= finger or touch.UserInputState ~= Enum.UserInputState.End then return end
		release()
		call(action, Enum.UserInputState.End, touch)
	end
	button.InputBegan:Connect(function(touch)
		if finger or touch.UserInputType ~= Enum.UserInputType.Touch
			or touch.UserInputState ~= Enum.UserInputState.Begin then
			return
		end
		finger = touch
		if button.Image == up then button.Image = down end
		moved = input.InputChanged:Connect(function(other)
			if other == finger then call(action, Enum.UserInputState.Change, other) end
		end)
		lifted = input.InputEnded:Connect(lift)
		call(action, Enum.UserInputState.Begin, touch)
	end)
	-- (a tap within one frame has ended everywhere else before it begins here)
	button.InputEnded:Connect(lift)
	button.Destroying:Once(function()
		if finger then release() end
	end)
end

local function build(action)
	local parent = buttons_frame()
	if not parent then return end
	local place = 1
	while slots[place] do place += 1 end
	if not PLACES[place] then return end
	slots[place] = action
	local button = Instance.new("ImageButton")
	button.Name = "ContextActionButton"
	button.BackgroundTransparency = 1
	button.Image = up
	button.Position = action.position or UDim2.fromOffset(PLACES[place].X, PLACES[place].Y)
	local size = if workspace.CurrentCamera.ViewportSize.Y <= 320 then 35 else 45
	button.Size = UDim2.fromOffset(size, size)
	local icon = Instance.new("ImageLabel")
	icon.Name = "ActionIcon"
	icon.BackgroundTransparency = 1
	icon.Image = text(action.image)
	icon.Position = UDim2.fromScale(0.175, 0.175)
	icon.Size = UDim2.fromScale(0.65, 0.65)
	icon.Parent = button
	local title = Instance.new("TextLabel")
	title.Name = "ActionTitle"
	title.BackgroundTransparency = 1
	title.Font = Enum.Font.SourceSansBold
	title.Size = UDim2.fromScale(1, 1)
	title.Text = text(action.title)
	title.TextColor3 = Color3.new(1, 1, 1)
	title.TextSize = 18
	title.TextStrokeTransparency = 0
	title.TextWrapped = true
	title.Parent = button
	action.button = button
	listen(action, button)
	button.Parent = parent
end

local M = {}

-- `actions`: every bound action, for the ones bound before there was a touchscreen.
function M.add(action, actions)
	if not input then
		input, players = game:GetService("UserInputService"), game:GetService("Players")
	end
	if input.TouchEnabled then return build(action) end
	waiting = waiting or input:GetPropertyChangedSignal("TouchEnabled"):Connect(function()
		if not input.TouchEnabled then return end
		waiting:Disconnect()
		waiting = nil
		for _, bound in actions() do
			if bound.touch and not bound.button then build(bound) end
		end
	end)
end

function M.remove(action)
	local button = action.button
	if not button then return end
	action.button = nil
	for place, other in slots do
		if other == action then slots[place] = nil end
	end
	button:Destroy()
end

function M.change(action, key)
	local button = action.button
	if not button then return end
	local icon, title = button:FindFirstChild("ActionIcon"), button:FindFirstChild("ActionTitle")
	if key == "position" then
		button.Position = action.position
	elseif key == "image" and icon then
		icon.Image = text(action.image)
	elseif key == "title" and title then
		title.Text = text(action.title)
	end
end

return M
