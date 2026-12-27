-- Play only, included in kits with exported rain geometry. Map properties are
-- plugin-write-only. Build a whole replacement and keep the original clone
-- visible until every requested map has been accepted.
function Codec.startWetMaterials(ctx)
	local service = game:GetService("AssetService")
	local collection = game:GetService("CollectionService")
	local tag = "NexaWetFinish"
	local pace = Codec.newPacer(0.002)
	local grain, spread = WET_GRAIN * 255, WET_LIMIT - WET_GRAIN
	-- The player's shallow film retains (1 - wet)^2 of the normal variation.
	-- A full pool leaves only a small residual of the same grain.
	local film = (1 - WET_DEFAULT) ^ 2
	local images = { NormalMap = {}, RoughnessMap = {} }
	local prototypes = {}
	local baked, side, spare, waves

	-- Blend the authored tangent-space normal toward (0, 0, 1), then
	-- normalize. Even a nearly horizontal normal settles under the film.
	local function normal(x, y, z, amount)
		local nx, ny, nz = x * amount, y * amount, 127.5 + z * amount
		local scale = 127.5 / math.sqrt(nx * nx + ny * ny + nz * nz)
		return 0xff000000 + math.round(127.5 + nx * scale)
			+ math.round(127.5 + ny * scale) * 256 + math.round(127.5 + nz * scale) * 65536
	end

	local function mapPair(key, source)
		return Codec.singleFlight(images[key], source, function()
			if not baked and spare <= 0 then return nil end
			local rgba, w, h
			-- A scalar roughness needs just one texel, shared by value.
			if type(source) == "number" then
				rgba, w, h = buffer.create(4), 1, 1
				buffer.writeu8(rgba, 0, source)
			else
				rgba, w, h = ctx.pixels(source, side, pace)
			end
			local bytes = w * h * 4
			local live = key == "NormalMap" and waves
			if not baked and (if live then bytes else 2 * bytes) > spare then return nil end
			-- The decoder returns private scratch. Use it for one destination,
			-- without touching a creator image or retaining CPU-side pixels.
			local pool = if live then nil else buffer.create(bytes)
			for y = 0, h - 1 do
				for at = y * w * 4, (y + 1) * w * 4 - 4, 4 do
					local r = buffer.readu8(rgba, at)
					if key == "RoughnessMap" then
						local wet = math.min(r, grain + spread * r)
						buffer.writeu32(rgba, at, 0xff000000 + math.round(wet) * 0x010101)
						buffer.writeu32(pool, at, 0xff000000 + math.round(wet * film) * 0x010101)
					else
						local x, v, z = r - 127.5, buffer.readu8(rgba, at + 1) - 127.5, buffer.readu8(rgba, at + 2) - 255
						buffer.writeu32(rgba, at, normal(x, v, z, film))
						if pool then buffer.writeu32(pool, at, normal(x, v, z, film * film)) end
					end
				end
				pace()
			end
			local function upload(pixels)
				local content = ctx.upload(pixels, w, h, baked)
				if content and not baked then spare -= bytes end
				return content
			end
			return { [false] = upload(rgba), [true] = if live then live.normal else upload(pool) }
		end)
	end

	local function roughness(skin, source)
		if source.RoughnessMap then return source.RoughnessMap end
		local ok, value = pcall(function() return skin.Roughness end)
		local rough = if ok and type(value) == "number" then value else source.Roughness or 0.5
		return math.round(math.clamp(rough, 0, 1) * 255)
	end

	local function build(dry, source, rough, water)
		local maps = {}
		for _, pair in Codec.SURFACE_MAPS do
			local key = pair[1]
			local address = if key == "RoughnessMap" then rough else source[key]
			if water and key == "NormalMap" and waves then
				maps[key] = waves.normal
			elseif images[key] and address then
				local variants = mapPair(key, address)
				if not variants or not variants[water] then return nil end
				maps[key] = variants[water]
			elseif address then
				maps[key] = dry[pair[2]]
			end
		end
		local made = Codec.createSurfaceAppearance(service, maps, {})
		-- A Studio client may accept baked maps and reject a live map
		-- mixed with them. Keep the authored normal in that case.
		if water and waves and (not made or not Codec.hasContent(made.NormalMapContent)) then
			if made then made:Destroy() end
			maps.NormalMap = if source.NormalMap then dry.NormalMapContent else nil
			made = Codec.createSurfaceAppearance(service, maps, {})
		end
		if not made then return nil end
		for _, pair in Codec.SURFACE_MAPS do
			if maps[pair[1]] and not Codec.hasContent(made[pair[2]]) then
				made:Destroy()
				return nil
			end
		end
		return made
	end

	local function sameMaps(dry, skin, source)
		if dry:GetAttribute("NexaPBRSource") ~= skin:GetAttribute("NexaPBRSource") then return false end
		for _, pair in Codec.SURFACE_MAPS do
			local content = skin[pair[2]]
			if content ~= dry[pair[2]] or (source[pair[1]] ~= nil) ~= Codec.hasContent(content) then return false end
		end
		return true
	end

	-- Read the visible clone after async work. Its tint already includes
	-- absorption and it may have per-instance controls or emission.
	local supported
	local function transfer(skin, copy)
		copy.Name, copy.Archivable = skin.Name, skin.Archivable
		if not supported then
			supported = table.clone(ctx.controls)
			table.insert(supported, "AlphaMode")
			table.insert(supported, "ResampleMode")
			table.insert(supported, "OcclusionMapContent")
			for i = #supported, 1, -1 do
				if not pcall(function() return skin[supported[i]] end) then table.remove(supported, i) end
			end
		end
		for _, key in supported do
			local value = skin[key]
			if copy[key] ~= value then copy[key] = value end
		end
		Codec.copyAttributesAndTags(skin, copy)
	end

	local function apply(part)
		local name, water = part:GetAttribute("NexaWetMaterial"), part:GetAttribute("NexaWetPool")
		local slot = ctx.materials[name]
		local dry = slot and slot.value
		local source = ctx.sources[dry]
		if not source or type(water) ~= "boolean" or not part:IsA("MeshPart") then return end
		local skin = part:FindFirstChildOfClass("SurfaceAppearance")
		if not skin then return end
		if side == nil then
			-- The first dry material may itself arrive via streaming, after
			-- installation. Only then is Studio's accepted image mode known.
			baked, side, spare = ctx.settings()
			side = math.min(side, WET_SIDE)
			waves = Codec.poolWaves(service, collection, tag, if baked then math.huge else spare)
			if waves and not baked then spare -= waves.bytes end
		end
		local rough = roughness(skin, source)
		local function current()
			return skin.Parent == part and part:FindFirstChildOfClass("SurfaceAppearance") == skin
				and part:IsDescendantOf(workspace) and part:HasTag(tag)
				and part:GetAttribute("Mirrored") == true and part:GetAttribute("NexaWetMaterial") == name
				and part:GetAttribute("NexaWetPool") == water and sameMaps(dry, skin, source)
				and roughness(skin, source) == rough
		end
		if not current() then return end
		-- The loader's prototype is unique to the complete set of authored
		-- settings. Only an unmapped roughness can vary the map key at runtime.
		local variants = prototypes[dry]
		if not variants then
			variants = { [false] = {}, [true] = {} }
			prototypes[dry] = variants
		end
		local look = Codec.singleFlight(variants[water], rough, function() return build(dry, source, rough, water) end)
		if not look or not current() then return end
		local copy = look:Clone()
		if not pcall(transfer, skin, copy) then
			copy:Destroy()
			return
		end
		copy.Parent = part
		skin:Destroy()
		if water and waves and copy.NormalMapContent == waves.normal then waves.use(part) end
	end

	-- One queue for all streamed masks. Only one map pair uses scratch at
	-- a time. The worker exits when the last request has been serviced.
	local pending, running = {}, false
	local function drain()
		while next(pending) do
			local part = next(pending)
			pending[part] = nil
			pcall(apply, part)
			pace()
		end
		running = false
	end
	local function request(part)
		pending[part] = true
		if running then return end
		running = true
		task.defer(drain)
	end
	collection:GetInstanceAddedSignal(tag):Connect(request)
	for _, part in collection:GetTagged(tag) do request(part) end
end
