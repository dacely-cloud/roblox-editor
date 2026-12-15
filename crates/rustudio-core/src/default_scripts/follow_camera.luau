-- Shared by the classic and Server Authority fallback controllers.
local camYaw, camPitch, camDist = 0, 0.35, 12
local followedRoot = nil

local function followRoot(cam, root)
	-- Sample the replicated spawn heading once. Following the moving root's
	-- rotation every frame would turn the camera when the player strafes.
	if root ~= followedRoot then
		followedRoot = root
		local look = root.CFrame.LookVector
		if look.X ~= 0 or look.Z ~= 0 then
			camYaw = math.atan2(-look.X, -look.Z)
		end
	end
	local focus = root.Position + Vector3.new(0, 1.5, 0)
	local rot = CFrame.Angles(0, camYaw, 0) * CFrame.Angles(-camPitch, 0, 0)
	local pos = focus + (rot * Vector3.new(0, 0, camDist))
	cam.Focus = CFrame.new(focus)
	cam.CFrame = CFrame.lookAt(pos, focus)
end
