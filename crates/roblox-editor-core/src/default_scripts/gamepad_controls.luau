-- Shared by both fallback controllers: left stick walks, ButtonA jumps, right
-- stick turns the camera, ButtonR2 activates. Each stick keeps its last value until it moves again.
local padX, padY, padLookX, padLookY = 0, 0, 0, 0
local padJump, padJumpQueued = false, false

local function readPadJump()
	local jump = padJumpQueued or padJump
	padJumpQueued = false
	return jump
end

local function installGamepadControls(inputService)
	local function isPad(input)
		return string.sub(input.UserInputType.Name, 1, 7) == "Gamepad"
	end
	local function moved(input, processed)
		if not isPad(input) then return end
		local x, y = input.Position.X, input.Position.Y
		if processed or math.sqrt(x * x + y * y) < stickDeadzone then x, y = 0, 0 end
		if input.KeyCode == Enum.KeyCode.Thumbstick1 then
			padX, padY = x, y
		elseif input.KeyCode == Enum.KeyCode.Thumbstick2 then
			padLookX, padLookY = x, y
		end
	end
	inputService.InputChanged:Connect(moved)
	inputService.InputBegan:Connect(function(input, processed)
		if not processed and isPad(input) and input.KeyCode == Enum.KeyCode.ButtonA then
			padJump, padJumpQueued = true, true
		end
	end)
	inputService.InputEnded:Connect(function(input)
		moved(input, true)
		if isPad(input) and input.KeyCode == Enum.KeyCode.ButtonA then padJump = false end
	end)
	-- ButtonR2 clicks and uses tools, as with Roblox's own controls.
	local function activate(gamepad)
		game:GetService("ContextActionService"):BindActivate(gamepad, Enum.KeyCode.ButtonR2)
	end
	for _, gamepad in inputService:GetConnectedGamepads() do activate(gamepad) end
	inputService.GamepadConnected:Connect(activate)
	local function release()
		padX, padY, padLookX, padLookY = 0, 0, 0, 0
		padJump, padJumpQueued = false, false
	end
	inputService.GamepadDisconnected:Connect(release)
	inputService.WindowFocusReleased:Connect(release)
end

