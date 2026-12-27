-- One 4 KiB tile for standing water. Its samples live in the original
-- tangent frame, so turning the camera never moves the pattern. Impacts
-- stay in world space in AirRain and don't repeat across this tile.
local WAVE_SIDE = 32
function Codec.poolWaves(service, collection, tag, spare)
	local side = WAVE_SIDE
	local bytes, mask = side * side * 4, side - 1
	if spare < bytes then return nil end
	local size = Vector2.new(side, side)
	local image = Codec.newEditableImage(service, side, side)
	if not image then return nil end
	local pixels = buffer.create(bytes)
	local along, cross, slant = table.create(side, 0), table.create(side, 0), table.create(side, 0)
	local phase, energy, idle = 0, 0, false
	local showing, connection = {}, nil
	local heartbeat = game:GetService("RunService").Heartbeat

	-- Add three oblique trains with different dispersion. Pack each
	-- contribution as signed red and green deltas about a flat normal.
	-- Six short sine sums keep trigonometry out of the texel loop.
	local function write(dt)
		local rain = workspace:GetAttribute("Rain")
		local fall = if type(rain) == "number" and rain > 0 then rain else 0
		local wind = workspace:GetAttribute("Wind")
		if typeof(wind) ~= "Vector3" then wind = workspace.GlobalWind end
		local speed = math.sqrt(wind.X * wind.X + wind.Z * wind.Z)
		local gust = speed / (speed + 12)
		local target = math.min(1, math.sqrt(fall / (fall + 1)) + gust * 0.58)
		if target == 0 and energy < 0.005 then
			if idle then return end
			energy, idle = 0, true
		else
			idle = false
			energy += (target - energy) * (1 - math.exp(-dt * 4))
		end
		phase += dt * (1 + 0.48 * gust)
		local a = phase
		for i = 0, side - 1 do
			local u = i * (2 * math.pi / side)
			local x = math.round(energy * (3.4 * math.sin(u * 2 - a * 6.1) + 1.6 * math.sin(u * 3 - a * 8.5)))
			local y = math.round(energy * (2.7 * math.sin(u * 2 + a * 7.4) + 1.5 * math.sin(u * 4 + a * 10.2)))
			local z = math.round(energy * (2.4 * math.sin(u * 3 - a * 5.8) + 1.6 * math.sin(u * 5 - a * 9.1)))
			along[i + 1] = x * (2 + 256)
			cross[i + 1] = y * (1 - 512)
			slant[i + 1] = z * (1 + 256)
		end
		for y = 0, side - 1 do
			for x = 0, side - 1 do
				local value = 0xffff8080 + along[bit32.band(2 * x + y, mask) + 1]
					+ cross[bit32.band(x - 2 * y, mask) + 1] + slant[bit32.band(x + y, mask) + 1]
				buffer.writeu32(pixels, (y * side + x) * 4, value)
			end
		end
		image:WritePixelsBuffer(Vector2.zero, size, pixels)
	end
	local profile = debug and debug.profilebegin and debug.profileend
	local function upload(dt)
		if profile then debug.profilebegin("Nexa.PoolWaves") end
		local ok = pcall(write, dt)
		if profile then debug.profileend() end
		if not ok and connection then
			connection:Disconnect()
			connection = nil
		end
		return ok
	end
	if not upload(0) then image:Destroy() return nil end

	local function use(part)
		showing[part] = true
		if not connection then connection = heartbeat:Connect(upload) end
	end
	collection:GetInstanceRemovedSignal(tag):Connect(function(part)
		showing[part] = nil
		if connection and not next(showing) then
			connection:Disconnect()
			connection = nil
		end
	end)
	return { normal = Content.fromObject(image), use = use, bytes = bytes }
end
