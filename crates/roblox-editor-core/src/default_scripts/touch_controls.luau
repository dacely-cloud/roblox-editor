-- Shared by both fallback controllers. Keep each finger's InputObject
-- until release, even if it crosses a different control or leaves the HUD.
local touchX, touchY = 0, 0
local touchEnabled, jumpQueued = true, false
local thumbTouch, jumpTouch, camTouch, camTouchLast
local touchGui, knob

local function releaseStick()
	thumbTouch = nil
	touchX, touchY = 0, 0
	if knob then knob.Position = UDim2.fromScale(0.5, 0.5) end
end

local function releaseTouches()
	releaseStick()
	jumpTouch, camTouch, camTouchLast = nil, nil, nil
	jumpQueued = false
end

local function enableTouchControls(enabled)
	touchEnabled = enabled
	if not enabled then releaseTouches() end
	if touchGui then touchGui.Enabled = enabled end
end

-- Retain a tap whose start and end arrived within one render frame.
local function readTouchJump()
	local jump = jumpQueued or jumpTouch ~= nil
	jumpQueued = false
	return jump
end

local function installTouchControls(player, UserInputService)
	if not player or not UserInputService.TouchEnabled then return end
	local function setupTouchGui()
		local pg = player:FindFirstChildOfClass("PlayerGui") or player:WaitForChild("PlayerGui", 10)
		if not pg then
			return
		end
		if pg:FindFirstChild("TouchGui") then
			return
		end
		local sg = Instance.new("ScreenGui")
		sg.Name = "TouchGui"
		sg.ResetOnSpawn = false
		sg.DisplayOrder = 0
		sg.Enabled = touchEnabled

		local outer = Instance.new("Frame")
		outer.Name = "DynamicThumbstickFrame"
		outer.Size = UDim2.fromOffset(120, 120)
		outer.Position = UDim2.new(0, 24, 1, -144)
		outer.BackgroundColor3 = Color3.new(0, 0, 0)
		outer.BackgroundTransparency = 0.65
		outer.BorderSizePixel = 0
		outer.Active = true
		outer.Parent = sg

		local outerCorner = Instance.new("UICorner")
		outerCorner.CornerRadius = UDim.new(0.5, 0)
		outerCorner.Parent = outer

		knob = Instance.new("Frame")
		knob.Name = "ThumbstickKnob"
		knob.Size = UDim2.fromOffset(52, 52)
		knob.AnchorPoint = Vector2.new(0.5, 0.5)
		knob.Position = UDim2.fromScale(0.5, 0.5)
		knob.BackgroundColor3 = Color3.new(1, 1, 1)
		knob.BackgroundTransparency = 0.35
		knob.BorderSizePixel = 0
		knob.Parent = outer

		local knobCorner = Instance.new("UICorner")
		knobCorner.CornerRadius = UDim.new(0.5, 0)
		knobCorner.Parent = knob

		local maxR = 44
		local function updateStick(pos)
			local center = outer.AbsolutePosition + outer.AbsoluteSize * 0.5
			local dx = pos.X - center.X
			local dy = pos.Y - center.Y
			local mag = math.sqrt(dx * dx + dy * dy)
			if mag > maxR then
				dx = dx * (maxR / mag)
				dy = dy * (maxR / mag)
			end
			knob.Position = UDim2.new(0.5, dx, 0.5, dy)
			touchX = dx / maxR
			touchY = -dy / maxR
		end

		outer.InputBegan:Connect(function(input)
			if input.UserInputType == Enum.UserInputType.Touch and not thumbTouch and touchEnabled then
				thumbTouch = input
				updateStick(input.Position)
			end
		end)
		UserInputService.TouchMoved:Connect(function(input)
			if input == thumbTouch then
				updateStick(input.Position)
			end
		end)

		local jumpBtn = Instance.new("TextButton")
		jumpBtn.Name = "JumpButton"
		jumpBtn.Size = UDim2.fromOffset(72, 72)
		jumpBtn.Position = UDim2.new(1, -96, 1, -112)
		jumpBtn.BackgroundColor3 = Color3.new(0, 0, 0)
		jumpBtn.BackgroundTransparency = 0.5
		jumpBtn.TextColor3 = Color3.new(1, 1, 1)
		jumpBtn.Text = "Jump"
		jumpBtn.TextSize = 15
		jumpBtn.Font = Enum.Font.GothamMedium
		jumpBtn.BorderSizePixel = 0
		jumpBtn.AutoButtonColor = false
		jumpBtn.Parent = sg

		local jumpCorner = Instance.new("UICorner")
		jumpCorner.CornerRadius = UDim.new(0.5, 0)
		jumpCorner.Parent = jumpBtn

		jumpBtn.InputBegan:Connect(function(input)
			if input.UserInputType == Enum.UserInputType.Touch and not jumpTouch and touchEnabled then
				jumpTouch = input
				jumpQueued = true
			end
		end)
		sg.Parent = pg
		touchGui = sg
	end
	task.spawn(setupTouchGui)

	UserInputService.TouchStarted:Connect(function(input, processed)
		if not processed and not camTouch then
			camTouch = input
			camTouchLast = input.Position
		end
	end)
	UserInputService.TouchMoved:Connect(function(input)
		if input ~= camTouch or not camTouchLast then return end
		local delta = input.Position - camTouchLast
		camTouchLast = input.Position
		camYaw -= delta.X * 0.008
		camPitch = math.clamp(camPitch + delta.Y * 0.008, -pitchLimit, pitchLimit)
	end)
	UserInputService.TouchEnded:Connect(function(input)
		if input == thumbTouch then
			releaseStick()
		elseif input == jumpTouch then
			jumpTouch = nil
		elseif input == camTouch then
			camTouch, camTouchLast = nil, nil
		end
	end)
	UserInputService.WindowFocusReleased:Connect(releaseTouches)
	UserInputService.TextBoxFocused:Connect(releaseTouches)
	game:GetService("GuiService").MenuOpened:Connect(releaseTouches)
end
