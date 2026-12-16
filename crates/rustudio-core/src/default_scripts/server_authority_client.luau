local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local UserInputService = game:GetService("UserInputService")

local player = Players.LocalPlayer
if not player then return end
installTouchControls(player, UserInputService)

local function declareFields(cs)
	cs:AddVector3Field("Move", Vector3.zero, 1)
	cs:AddBoolField("Jump", false)
	cs:AddBoolField("RotateToLookDirection", false)
	cs:AddUnitVector3Field("LookDirection", Vector3.new(0, 0, -1))
end

local declared = setmetatable({}, { __mode = "k" })
local function ensureDeclared(cs)
	if cs and not declared[cs] then
		declared[cs] = true
		declareFields(cs)
	end
end

local function readMove2D()
	local ctxFolder = player:FindFirstChild("InputContexts")
	local charCtx = ctxFolder and ctxFolder:FindFirstChild("CharacterContext")
	local moveAct = charCtx and charCtx:FindFirstChild("MoveAction")
	if moveAct and moveAct:IsA("InputAction") then
		local v = moveAct:GetState()
		if typeof(v) == "Vector2" and v.Magnitude > 1e-3 then
			return v.X, v.Y
		end
	end
	if UserInputService:GetFocusedTextBox() then
		return 0, 0
	end
	local x, y = 0, 0
	if UserInputService:IsKeyDown(Enum.KeyCode.W) or UserInputService:IsKeyDown(Enum.KeyCode.Up) then y += 1 end
	if UserInputService:IsKeyDown(Enum.KeyCode.S) or UserInputService:IsKeyDown(Enum.KeyCode.Down) then y -= 1 end
	if UserInputService:IsKeyDown(Enum.KeyCode.D) or UserInputService:IsKeyDown(Enum.KeyCode.Right) then x += 1 end
	if UserInputService:IsKeyDown(Enum.KeyCode.A) or UserInputService:IsKeyDown(Enum.KeyCode.Left) then x -= 1 end
	return x, y
end

local function readJump()
	local ctxFolder = player:FindFirstChild("InputContexts")
	local charCtx = ctxFolder and ctxFolder:FindFirstChild("CharacterContext")
	local jumpAct = charCtx and charCtx:FindFirstChild("JumpAction")
	if jumpAct and jumpAct:IsA("InputAction") and jumpAct:GetState() == true then
		return true
	end
	if UserInputService:GetFocusedTextBox() then
		return false
	end
	return UserInputService:IsKeyDown(Enum.KeyCode.Space)
end

-- Simulation callbacks cannot inspect UI focus or keyboard state.
-- Stage input in the render step. The simulation reads ControlState.
RunService:BindToRenderStep("ServerAuthorityInput", Enum.RenderPriority.Input.Value, function()
	local ch = player.Character
	if not ch then return end
	local cs = ch:FindFirstChildWhichIsA("ControlState")
	if not cs then return end
	ensureDeclared(cs)
	local mx, my = readMove2D()
	mx, my = mx + touchX, my + touchY
	local cam = workspace.CurrentCamera
	local look = Vector3.new(0, 0, -1)
	if cam then
		local lv = cam.CFrame.LookVector
		local flat = Vector3.new(lv.X, 0, lv.Z)
		if flat.Magnitude > 1e-4 then
			look = flat.Unit
		end
	end
	local right = Vector3.new(-look.Z, 0, look.X)
	local moveWorld = right * mx + look * my
	if moveWorld.Magnitude > 1 then
		moveWorld = moveWorld.Unit
	end
	cs:UpdateFields({
		Move = moveWorld,
		Jump = readTouchJump() or readJump(),
		RotateToLookDirection = false,
		LookDirection = look,
	})
end)

-- Minimal follow camera when CameraType is Custom and no Studio CameraModule is installed.
local dragging = false
UserInputService.InputBegan:Connect(function(input, gpe)
	if not gpe and input.UserInputType == Enum.UserInputType.MouseButton2 then
		dragging = true
	end
end)
UserInputService.InputEnded:Connect(function(input)
	if input.UserInputType == Enum.UserInputType.MouseButton2 then
		dragging = false
	end
end)
UserInputService.InputChanged:Connect(function(input, gpe)
	if gpe then return end
	if dragging and input.UserInputType == Enum.UserInputType.MouseMovement then
		camYaw -= input.Delta.X * 0.006
		camPitch = math.clamp(camPitch + input.Delta.Y * 0.006, -1.2, 1.35)
	elseif input.UserInputType == Enum.UserInputType.MouseWheel then
		camDist = math.clamp(camDist - input.Position.Z * 1.5, 4, 40)
	end
end)
RunService:BindToRenderStep("cameraRenderUpdate", Enum.RenderPriority.Camera.Value, function()
	local cam = workspace.CurrentCamera
	if not cam or cam.CameraType ~= Enum.CameraType.Custom then return end
	local ch = player.Character
	local root = ch and (ch:FindFirstChild("HumanoidRootPart") or ch.PrimaryPart)
	if not root then return end
	followRoot(cam, root)
end)
