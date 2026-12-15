-- rustudio built-in fallback PlayerModule when Studio content is unavailable.
local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local UserInputService = game:GetService("UserInputService")

local player = Players.LocalPlayer
local controlsEnabled = true
local moveVector = Vector3.zero
local touchX, touchY = 0, 0
local touchJump = false
local thumbTouch = nil
local touchGui = nil

local function getHumanoid()
	local ch = player and player.Character
	return ch and ch:FindFirstChildOfClass("Humanoid") or nil
end

local Controls = {}
function Controls:GetMoveVector()
	if not controlsEnabled then
		return Vector3.zero
	end
	return moveVector
end
function Controls:IsEnabled()
	return controlsEnabled
end
function Controls:Enable(enablePlayerControls)
	if enablePlayerControls == false then
		self:Disable()
		return
	end
	controlsEnabled = true
	if touchGui then
		touchGui.Enabled = true
	end
end
function Controls:Disable()
	if controlsEnabled then
		controlsEnabled = false
		moveVector = Vector3.zero
		touchX, touchY = 0, 0
		touchJump = false
		thumbTouch = nil
		local hum = getHumanoid()
		if hum then
			hum:Move(Vector3.zero, false)
		end
	end
	if touchGui then
		touchGui.Enabled = false
	end
end
function Controls:GetActiveController()
	return self
end
function Controls:GetClickToMoveController()
	return self
end

local Cameras = {}
function Cameras:GetActiveCameraController()
	return self
end
function Cameras:GetActiveTransparencyController()
	return nil
end

local PlayerModule = {}
function PlayerModule.new()
	return setmetatable({ controls = Controls, cameras = Cameras }, { __index = PlayerModule })
end
function PlayerModule:GetControls()
	return self.controls
end
function PlayerModule:GetCameras()
	return self.cameras
end
function PlayerModule:GetClickToMoveController()
	return self.controls
end

if player then
	local function setupTouchGui()
		if not UserInputService.TouchEnabled then
			return
		end
		local pg = player:FindFirstChildOfClass("PlayerGui") or player:WaitForChild("PlayerGui", 10)
		if not pg then
			return
		end
		if pg:FindFirstChild("TouchGui") then
			touchGui = pg:FindFirstChild("TouchGui")
			return
		end
		local sg = Instance.new("ScreenGui")
		sg.Name = "TouchGui"
		sg.ResetOnSpawn = false
		sg.DisplayOrder = 0
		sg.Enabled = controlsEnabled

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

		local knob = Instance.new("Frame")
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
			if input.UserInputType == Enum.UserInputType.Touch and not thumbTouch and controlsEnabled then
				thumbTouch = input
				updateStick(input.Position)
			end
		end)
		UserInputService.InputChanged:Connect(function(input)
			if input == thumbTouch then
				if controlsEnabled then
					updateStick(input.Position)
				end
			end
		end)
		UserInputService.InputEnded:Connect(function(input)
			if input == thumbTouch then
				thumbTouch = nil
				touchX, touchY = 0, 0
				knob.Position = UDim2.fromScale(0.5, 0.5)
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
			if (input.UserInputType == Enum.UserInputType.Touch or input.UserInputType == Enum.UserInputType.MouseButton1) and controlsEnabled then
				touchJump = true
			end
		end)
		jumpBtn.InputEnded:Connect(function(input)
			if input.UserInputType == Enum.UserInputType.Touch or input.UserInputType == Enum.UserInputType.MouseButton1 then
				touchJump = false
			end
		end)

		sg.Parent = pg
		touchGui = sg
	end
	task.spawn(setupTouchGui)

	local mouseDrag = false
	local camTouch = nil
	local camTouchLast = nil

	UserInputService.InputBegan:Connect(function(input, gpe)
		if gpe then return end
		if input.UserInputType == Enum.UserInputType.MouseButton2 then
			mouseDrag = true
		elseif input.UserInputType == Enum.UserInputType.Touch and input ~= thumbTouch and not camTouch then
			camTouch = input
			camTouchLast = input.Position
		end
	end)
	UserInputService.InputEnded:Connect(function(input)
		if input.UserInputType == Enum.UserInputType.MouseButton2 then
			mouseDrag = false
		elseif input == camTouch then
			camTouch = nil
			camTouchLast = nil
		end
	end)
	UserInputService.InputChanged:Connect(function(input, gpe)
		if mouseDrag and input.UserInputType == Enum.UserInputType.MouseMovement then
			camYaw -= input.Delta.X * 0.006
			camPitch = math.clamp(camPitch + input.Delta.Y * 0.006, -1.2, 1.35)
		elseif input == camTouch and camTouchLast then
			local delta = input.Position - camTouchLast
			camTouchLast = input.Position
			camYaw -= delta.X * 0.008
			camPitch = math.clamp(camPitch + delta.Y * 0.008, -1.2, 1.35)
		elseif not gpe and input.UserInputType == Enum.UserInputType.MouseWheel then
			camDist = math.clamp(camDist - input.Position.Z * 1.5, 4, 40)
		end
	end)

	RunService:BindToRenderStep("ControlScriptRenderstep", Enum.RenderPriority.Input.Value, function()
		local ch = player.Character
		local hum = ch and ch:FindFirstChildOfClass("Humanoid")
		if controlsEnabled and hum then
			local kx, ky = 0, 0
			local jump = touchJump
			if not UserInputService:GetFocusedTextBox() then
				if UserInputService:IsKeyDown(Enum.KeyCode.W) or UserInputService:IsKeyDown(Enum.KeyCode.Up) then ky += 1 end
				if UserInputService:IsKeyDown(Enum.KeyCode.S) or UserInputService:IsKeyDown(Enum.KeyCode.Down) then ky -= 1 end
				if UserInputService:IsKeyDown(Enum.KeyCode.D) or UserInputService:IsKeyDown(Enum.KeyCode.Right) then kx += 1 end
				if UserInputService:IsKeyDown(Enum.KeyCode.A) or UserInputService:IsKeyDown(Enum.KeyCode.Left) then kx -= 1 end
				if UserInputService:IsKeyDown(Enum.KeyCode.Space) then jump = true end
			end
			local mx = kx + touchX
			local my = ky + touchY
			local mag = math.sqrt(mx * mx + my * my)
			if mag > 1 then
				mx /= mag
				my /= mag
			end
			moveVector = Vector3.new(mx, 0, -my)
			hum:Move(moveVector, true)
			if jump then
				hum.Jump = true
			end
		end

		local cam = workspace.CurrentCamera
		if not cam or cam.CameraType ~= Enum.CameraType.Custom then
			return
		end
		local root = ch and (ch:FindFirstChild("HumanoidRootPart") or ch.PrimaryPart or ch:FindFirstChild("Torso") or ch:FindFirstChild("UpperTorso"))
		if not root then
			return
		end
		followRoot(cam, root)
	end)
end

return PlayerModule.new()
