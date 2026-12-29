-- Shared by the classic and Server Authority fallback controllers.
local camYaw, camPitch, camDist = 0, initialPitch, initialZoom
local followedRoot, actualDistance
local zoomVelocity = 0
local query = RaycastParams.new()
query.IgnoreWater = true
query.RespectCanCollide = true
local excluded = {}

-- Sweep the width and height of the near plane, so a corner can't cut through
-- a wall even when the centre ray passes beside it. Keep the requested zoom
-- separate from the distance allowed by this frame's geometry.
local function clearDistance(cam, character, focus, rot)
	local near = -cam.NearPlaneZ
	local viewport = cam.ViewportSize
	local height = 2 * near * math.tan(math.rad(cam.FieldOfView) / 2)
	local width = height * viewport.X / math.max(1, viewport.Y)
	local size = Vector3.new(width, height, 2 * near)
	local start = CFrame.new(focus) * rot
	local direction = -rot.LookVector * camDist
	table.clear(excluded)
	excluded[1] = character
	-- (each pass leaves one more see-through part out, so it ends)
	while true do
		query.FilterDescendantsInstances = excluded
		local hit
		if camDist < maxCast and width <= maxSize then
			hit = workspace:Blockcast(start, size, direction, query)
		else
			-- A place can allow zoom beyond the engine's shapecast limits.
			hit = workspace:Raycast(focus, direction, query)
		end
		if not hit then return camDist end
		local part = hit.Instance
		local opaque = part:IsA("Terrain") or (1 - part.Transparency) * (1 - part.LocalTransparencyModifier) > 1 - transparencyLimit
		if opaque and not part:IsA("TrussPart") then
			return hit.Distance
		end
		table.insert(excluded, part)
	end
end

local function followRoot(cam, root, character, dt)
	-- Sample the replicated spawn heading once. Following the moving root's
	-- rotation every frame would turn the camera when the player strafes.
	if root ~= followedRoot then
		followedRoot = root
		actualDistance, zoomVelocity = camDist, 0
		local look = root.CFrame.LookVector
		if look.X ~= 0 or look.Z ~= 0 then
			camYaw = math.atan2(-look.X, -look.Z)
		end
	end
	local focus = root.Position + Vector3.new(0, focusHeight, 0)
	local humanoid = character:FindFirstChildOfClass("Humanoid")
	if humanoid then
		focus += root.CFrame:VectorToWorldSpace(humanoid.CameraOffset)
	end
	local rot = CFrame.Angles(0, camYaw, 0) * CFrame.Angles(-camPitch, 0, 0)
	local limit = clearDistance(cam, character, focus, rot)
	-- Critically damped zoom. Collapse immediately for a new obstacle, but
	-- ease back to the user's zoom instead of jumping out when it clears.
	local omega = 2 * math.pi * springHz
	local decay = math.exp(-omega * dt)
	local offset = actualDistance - camDist
	local step = (zoomVelocity + omega * offset) * dt
	actualDistance = camDist + (offset + step) * decay
	zoomVelocity = (zoomVelocity - omega * step) * decay
	if actualDistance > limit then
		actualDistance, zoomVelocity = limit, 0
	end
	cam.Focus = CFrame.new(focus)
	cam.CFrame = CFrame.new(focus) * rot * CFrame.new(0, 0, actualDistance)
end

local function installFollowCamera(player, inputService, runService)
	installGamepadControls(inputService)
	local dragging = false
	local firstPerson = false
	local unlockedZoom
	local hidden = {}
	local function restoreCharacter()
		for part, previous in hidden do
			if part.Parent and part.LocalTransparencyModifier == 1 then
				part.LocalTransparencyModifier = previous
			end
		end
		table.clear(hidden)
	end
	inputService.InputBegan:Connect(function(input, processed)
		if not processed and input.UserInputType == Enum.UserInputType.MouseButton2 then
			dragging = true
		end
	end)
	inputService.InputEnded:Connect(function(input)
		if input.UserInputType == Enum.UserInputType.MouseButton2 then
			dragging = false
		end
	end)
	inputService.InputChanged:Connect(function(input, processed)
		local camera = workspace.CurrentCamera
		if not camera or camera.CameraType ~= Enum.CameraType.Custom then return end
		if (dragging or firstPerson) and input.UserInputType == Enum.UserInputType.MouseMovement then
			camYaw -= math.rad(input.Delta.X * degreesPerPixel)
			camPitch = math.clamp(camPitch + math.rad(input.Delta.Y * degreesPerPixel * verticalScale), -pitchLimit, pitchLimit)
		elseif not processed and input.UserInputType == Enum.UserInputType.MouseWheel then
			local delta = -input.Position.Z * wheelScale
			if delta > 0 then
				camDist += delta * (1 + camDist / 2)
			else
				camDist = (camDist + delta) / (1 - delta / 2)
			end
			if camDist < firstThreshold then camDist = firstZoom end
		end
	end)
	runService:BindToRenderStep("cameraRenderUpdate", Enum.RenderPriority.Camera.Value, function(dt)
		local cam = workspace.CurrentCamera
		local ch = player.Character
		local root = ch and (ch:FindFirstChild("HumanoidRootPart") or ch.PrimaryPart or ch:FindFirstChild("Torso") or ch:FindFirstChild("UpperTorso"))
		local active = root and cam and cam.CameraType == Enum.CameraType.Custom
		if active then
			camYaw -= math.rad(padLookX * stickDegreesPerSecond) * dt
			camPitch = math.clamp(camPitch - math.rad(padLookY * stickDegreesPerSecond * verticalScale) * dt, -pitchLimit, pitchLimit)
			camDist = math.clamp(camDist, player.CameraMinZoomDistance, player.CameraMaxZoomDistance)
			if player.CameraMode == Enum.CameraMode.LockFirstPerson then
				unlockedZoom = unlockedZoom or camDist
				camDist = firstZoom
			elseif unlockedZoom then
				camDist = math.clamp(unlockedZoom, player.CameraMinZoomDistance, player.CameraMaxZoomDistance)
				unlockedZoom = nil
			end
		end
		local lock = active and camDist < firstThreshold or false
		if lock ~= firstPerson then
			firstPerson = lock
			if lock then
				inputService.MouseBehavior = Enum.MouseBehavior.LockCenter
			elseif inputService.MouseBehavior == Enum.MouseBehavior.LockCenter then
				inputService.MouseBehavior = Enum.MouseBehavior.Default
			end
		end
		if not active or root ~= followedRoot then
			if next(hidden) then restoreCharacter() end
			followedRoot = nil
			if not active then return end
		end
		followRoot(cam, root, ch, dt)
		if actualDistance < firstThreshold then
			if not next(hidden) then
				for _, part in ch:GetDescendants() do
					if part:IsA("BasePart") and not part:FindFirstAncestorOfClass("Tool") then
						hidden[part] = part.LocalTransparencyModifier
						part.LocalTransparencyModifier = 1
					end
				end
			end
		elseif next(hidden) then
			restoreCharacter()
		end
	end)
end
