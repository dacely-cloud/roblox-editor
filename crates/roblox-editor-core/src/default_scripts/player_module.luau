-- Roblox editor built-in fallback PlayerModule when Studio content is unavailable.
local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local UserInputService = game:GetService("UserInputService")

local player = Players.LocalPlayer
local controlsEnabled = true
local moveVector = Vector3.zero
installTouchControls(player, UserInputService)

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
	enableTouchControls(true)
end
function Controls:Disable()
	if controlsEnabled then
		controlsEnabled = false
		moveVector = Vector3.zero
		local hum = getHumanoid()
		if hum then
			hum:Move(Vector3.zero, false)
		end
	end
	enableTouchControls(false)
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
	local mouseDrag = false

	UserInputService.InputBegan:Connect(function(input, gpe)
		if gpe then return end
		if input.UserInputType == Enum.UserInputType.MouseButton2 then
			mouseDrag = true
		end
	end)
	UserInputService.InputEnded:Connect(function(input)
		if input.UserInputType == Enum.UserInputType.MouseButton2 then
			mouseDrag = false
		end
	end)
	UserInputService.InputChanged:Connect(function(input, gpe)
		if mouseDrag and input.UserInputType == Enum.UserInputType.MouseMovement then
			camYaw -= input.Delta.X * 0.006
			camPitch = math.clamp(camPitch + input.Delta.Y * 0.006, -1.2, 1.35)
		elseif not gpe and input.UserInputType == Enum.UserInputType.MouseWheel then
			camDist = math.clamp(camDist - input.Position.Z * 1.5, 4, 40)
		end
	end)

	RunService:BindToRenderStep("ControlScriptRenderstep", Enum.RenderPriority.Input.Value, function()
		local ch = player.Character
		local hum = ch and ch:FindFirstChildOfClass("Humanoid")
		if controlsEnabled and hum then
			local kx, ky = 0, 0
			local jump = readTouchJump()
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
