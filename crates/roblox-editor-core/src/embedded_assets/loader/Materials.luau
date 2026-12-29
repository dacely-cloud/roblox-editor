
-- Materials of the copy of a place for Roblox Studio. Studio shows no picture from a file through a saved
-- SurfaceAppearance (devforum.roblox.com/t/4638719), so that copy names each material in
-- ReplicatedStorage.NexaMaterials, and its parts carry the tag NexaMaterial, the attribute NexaMaterial and
-- the colour picture as their own texture. This builds the materials from the pictures in NexaMaterials.Images
-- and puts one on every tagged part. It runs in the plugin while editing and in a LocalScript in Play, each
-- after its own Codec.
do
	local AssetService = game:GetService("AssetService")
	local CollectionService = game:GetService("CollectionService")
	local ContentProvider = game:GetService("ContentProvider")
	local ReplicatedStorage = game:GetService("ReplicatedStorage")
	local ServerStorage = game:GetService("ServerStorage")
	local MARK = "NexaMaterial"
	-- Restore only authored values and only after the maps have been accepted.
	-- Older Studios may not expose the optional coat and occlusion controls.
	local controls = {
		"Color", "EmissiveStrength", "EmissiveTint", "SurfaceSlot",
		"Roughness", "RoughnessScale", "Metalness", "MetalnessScale", "SpecularWeight",
		"CoatWeight", "CoatFlattenNormal", "CoatRoughness", "CoatColor", "CoatDarkening",
		"OcclusionStrength", "MicroOcclusionStrength",
	}
	local TABLE_SCHEMA = "nexa.roblox.files.v1"
	-- Studio gives a client in Play 50 MiB for all its EditableImages, four bytes a pixel (measured in Studio
	-- 0.750), and no limit while editing. What is left stays for the game's own.
	local IMAGE_BUDGET = 40 * 1024 * 1024
	-- Files asked for in the check that Studio finds them.
	local CHECKED = 40
	local editing = plugin ~= nil
	local pace = Codec.newPacer(if editing then 0.01 else 0.008)
	local function pieces(module)
		if not editing then
			return require(module)
		end
		local found = {}
		for piece in string.gmatch(module.Source, '"([^"]*)"') do
			table.insert(found, piece)
		end
		return found
	end

	local function run(folder)
		local started = os.clock()
		local stored = folder:FindFirstChild("Images") or folder:WaitForChild("Images", 60)
		local images, materials = {}, {}
		local wetSources = if not editing and Codec.startWetMaterials then {} else nil
		-- Older kits and kits with only unique map sets take the direct path.
		-- The export hint never substitutes for checking the maps in use.
		local duplicates = folder:GetAttribute("SharedMapRows")
		local shared
		if type(duplicates) == "string" then
			shared = { names = {}, [true] = {}, [false] = {} }
			for name in string.gmatch(duplicates, "%d+") do shared.names[name] = true end
		end
		local spare = IMAGE_BUDGET
		local counts = { built = 0, failed = 0, parts = 0, pictures = 0 }
		-- Largest side of a colour picture; the other maps get half of it once EditableImages have to fit.
		local side, others = 1024, 1024
		-- Baked pictures cost no such budget, but only newer Studios take them for a material.
		local baked, bakes = not editing, false

		-- Sides that keep every picture of the place inside the budget.
		local function fitBudget()
			-- A file serving both roles gets two cache entries at distinct
			-- sizes. Repeated instances of either role still count just once.
			local colors, maps = {}, {}
			local colorCount, mapCount = 0, 0
			for _, row in folder:GetChildren() do
				for _, pair in Codec.SURFACE_MAPS do
					local address = row:GetAttribute(pair[1])
					if not address then continue end
					if pair[1] == "ColorMap" then
						if not colors[address] then colorCount += 1 end
						colors[address] = true
					else
						if not maps[address] then mapCount += 1 end
						maps[address] = true
					end
				end
			end
			local bytes
			repeat
				side //= 2
				others = side // 2
				bytes = (colorCount * side * side + mapCount * others * others) * 4
			until bytes <= IMAGE_BUDGET or side <= 64
			-- Reserve the dry materials first, including those yet to stream in.
			spare = math.max(0, IMAGE_BUDGET - bytes)
		end

		local function pixels(address, limit, step)
			local id = string.match(address, "(%d+)%-") or ""
			local module = stored and stored:FindFirstChild(id)
			if not module then
				error("the place does not hold it", 0)
			end
			local small = module:FindFirstChild("Small")
			if small and math.max(module:GetAttribute("Width"), module:GetAttribute("Height")) > limit then
				module = small
			end
			local w, h = module:GetAttribute("Width"), module:GetAttribute("Height")
			local payload = Codec.decodePayload(
				pieces(module),
				game:GetService("EncodingService"),
				Enum.CompressionAlgorithm.Zstd,
				module:GetAttribute("Bytes")
			)
			local rgba = Codec.decodeImage(payload, module:GetAttribute("Format"), w, h, step)
			while math.max(w, h) > limit do
				rgba, w, h = Codec.downscale2x(rgba, w, h, step)
			end
			return rgba, w, h
		end

		local function upload(rgba, w, h, bake)
			if bake then
				local content, err = bakeMaterialImage(AssetService, rgba, w, h)
				if content then
					counts.pictures += 1
				end
				return content, err
			end
			local image, err = Codec.newEditableImage(AssetService, w, h)
			if not image then
				error(err, 0)
			end
			local ok, problem = pcall(image.WritePixelsBuffer, image, Vector2.zero, Vector2.new(w, h), rgba)
			if not ok then
				image:Destroy()
				error(problem, 0)
			end
			counts.pictures += 1
			return Content.fromObject(image)
		end

		local function imageFor(address, color, bake)
			local limit = if color then side else others
			return Codec.singleFlight(images, address .. "/" .. limit .. tostring(bake), function()
				local rgba, w, h = pixels(address, limit, pace)
				return upload(rgba, w, h, bake)
			end)
		end

		local function surfaceOf(row, slots)
			-- Concurrent material requests may switch the loader to live mode
			-- during an async upload. Use one mode for the entire map set.
			local bake = baked
			local maps, order = {}, {}
			local sources = if wetSources and not slots then {} else nil
			local problem
			for _, pair in Codec.SURFACE_MAPS do
				local address = if slots then slots[pair[1]] else row:GetAttribute(pair[1])
				if address then
					local content, err = imageFor(address, pair[1] == "ColorMap", bake)
					if content then
						maps[pair[1]] = content
						if sources then sources[pair[1]] = address end
						table.insert(order, 1, pair[1])
					else
						problem = problem or err
						Codec.warnOnce("material" .. address, "picture " .. address .. ": " .. tostring(err))
					end
				end
			end
			if next(maps) == nil then
				return nil, {}, problem or "it has no picture"
			end
			-- A Studio that does not take baked pictures must say so with every map, not lose them one by one.
			local surface, leftOut, err = Codec.createSurfaceAppearance(AssetService, maps, if bake then {} else order)
			if surface and maps.ColorMap and not Codec.hasContent(surface.ColorMapContent) then
				return nil, leftOut, "Studio left the pictures out"
			end
			-- Only a complete loader-owned surface may supply a wet variant.
			if wetSources and surface and not problem and #leftOut == 0 then
				return surface, leftOut, err, slots or sources
			end
			return surface, leftOut, err
		end

		-- Capture exactly the addresses the decoder will use, including empty
		-- slots. An edited row can never pick up a different row's maps.
		local function sharedSurface(row)
			local cache, slots = shared[baked], {}
			for _, pair in Codec.SURFACE_MAPS do
				local address = row:GetAttribute(pair[1])
				slots[pair[1]] = address
				local key = address or false
				if not cache[key] then cache[key] = {} end
				cache = cache[key]
			end
			local made, problem = Codec.singleFlight(cache, "template", function()
				local surface, leftOut, err, sources = surfaceOf(row, slots)
				if not surface then return nil, err end
				return { surface = surface, leftOut = leftOut, complete = sources ~= nil }
			end)
			if not made then return nil, {}, problem end
			-- Controls, lighting metadata and tags belong only to the row.
			-- The pristine map-only prototype never enters the DataModel.
			return made.surface:Clone(), made.leftOut, nil, if made.complete then slots else nil
		end

		local function build(name)
			local row = folder:FindFirstChild(name) or folder:WaitForChild(name, 60)
			if not row then
				error("material " .. name .. " is not in the place", 0)
			end
			local compose = if shared and shared.names[name] then sharedSurface else surfaceOf
			local surface, leftOut, err, sources
			if baked then
				surface, leftOut, err, sources = compose(row)
				if surface then
					bakes = true
				elseif baked and not bakes then
					baked = false
					fitBudget()
				end
			end
			if not surface and not baked then
				surface, leftOut, err, sources = compose(row)
			end
			if not surface then
				error(err, 0)
			end
			if sources then
				sources.Roughness = row:GetAttribute("Roughness")
				wetSources[surface] = sources
			end
			if #leftOut > 0 then
				Codec.warnOnce("materialmaps", "materials without " .. table.concat(leftOut, ", "))
			end
			for _, property in controls do
				local value = row:GetAttribute(property)
				if value ~= nil then
					pcall(function()
						surface[property] = value
					end)
				end
			end
			-- TexturePack is Studio-managed and stays in the row for repacks.
			local occlusion = row:GetAttribute("OcclusionMap")
			if type(occlusion) == "string" then
				pcall(function()
					surface.OcclusionMapContent = Content.fromUri(occlusion)
				end)
			end
			for property, enum in { AlphaMode = Enum.AlphaMode, ResampleMode = Enum.ResamplerMode } do
				local value = row:GetAttribute(property)
				if value ~= nil then
					pcall(function()
						surface[property] = enum:FromValue(value)
					end)
				end
			end
			surface.Name = row:GetAttribute("Title") or "SurfaceAppearance"
			restoreMaterialMetadata(row, surface)
			surface.Archivable = true
			return surface
		end

		-- LampCloth reads its links as soon as the tagged surface enters the
		-- DataModel. Keep each part's links off the shared material prototype.
		local function attachClothLamps(part, name, copy)
			if not copy:HasTag("LampCloth") then return end
			local stage = part:FindFirstChild("NexaClothLamps")
			if not stage or not stage:IsA("Folder") or stage:GetAttribute("Schema") ~= "nexa.cloth-lamps.v1"
				or stage:GetAttribute("Row") ~= name then return end
			for _, link in stage:GetChildren() do
				if link.Name == "ClothLamp" and link:IsA("ObjectValue")
					and typeof(link:GetAttribute("Was")) == "Vector3" and #link:GetChildren() == 0 then
					-- Edit previews are omitted on Save. In Play move the live
					-- ObjectValue so a target that streams in later still updates it.
					local owned = if editing then link:Clone() else link
					if owned then owned.Parent = copy end
				end
			end
			if not editing and #stage:GetChildren() == 0 then stage:Destroy() end
		end

		local function finished(name)
			local surface, err = Codec.singleFlight(materials, name, function()
				local ok, made = pcall(build, name)
				counts[if ok then "built" else "failed"] += 1
				if not ok then
					Codec.warnOnce("material" .. name, "material " .. name .. ": " .. tostring(made))
					return nil
				end
				return made
			end)
			if err then
				Codec.warnOnce("material" .. name, tostring(err))
			end
			return surface
		end

		-- Scripts clone a SurfaceAppearance that lies in a folder and keep hold of the clone, but Studio lets
		-- none write its maps. So the full material takes its place, and does what the script does to its own.
		local followed = setmetatable({}, { __mode = "k" })
		local function follow(given)
			local name = given:GetAttribute(MARK)
			if editing or followed[given] or type(name) ~= "string" then
				return
			end
			followed[given] = true
			local copy, gone
			local links = {}
			local function finish()
				gone = true
				for _, link in links do link:Disconnect() end
				if copy then copy:Destroy() end
			end
			table.insert(links, given.Destroying:Connect(finish))
			local surface = finished(name)
			if not surface or gone then
				for _, link in links do link:Disconnect() end
				return
			end
			copy = surface:Clone()
			copy.Name = given.Name
			for _, property in controls do
				pcall(function() copy[property] = given[property] end)
			end
			for key, value in given:GetAttributes() do
				if key ~= MARK then copy:SetAttribute(key, value) end
			end
			local function move()
				local home = given.Parent
				if home and not gone then
					given.Parent = nil
					copy.Parent = home
				end
			end
			table.insert(links, copy.Destroying:Connect(finish))
			table.insert(links, given.Changed:Connect(function(property)
				if gone then return end
				if property == "Parent" then
					-- The engine refuses a second move inside the first.
					task.defer(move)
				else
					pcall(function() copy[property] = given[property] end)
				end
			end))
			move()
		end

		local function apply(part)
			if part:IsA("SurfaceAppearance") then
				task.spawn(follow, part)
				return
			end
			local name = part:GetAttribute(MARK)
			if type(name) ~= "string" or not part:IsA("MeshPart") or part:FindFirstChildWhichIsA("SurfaceAppearance") then
				return
			end
			local surface = finished(name)
			if surface and part.Parent and part:GetAttribute(MARK) == name and not part:FindFirstChildWhichIsA("SurfaceAppearance") then
				local copy = surface:Clone()
				copy.Archivable = not editing
				attachClothLamps(part, name, copy)
				copy.Parent = part
				counts.parts += 1
			end
		end

		-- PreloadAsync assumes a bare content ID is an image. Use one unparented
		-- instance per file so Studio selects the right loader for each format.
		-- https://devforum.roblox.com/t/how-to-properly-use-requestqueuesize/350665/4
		local function check()
			local list = ServerStorage:FindFirstChild("NexaAssets")
			if not list or list:GetAttribute("Schema") ~= TABLE_SCHEMA then
				return "files not checked"
			end
			local rows = list:GetChildren()
			table.sort(rows, function(a, b)
				local first, second = a:GetAttribute("Kind") == "sound", b:GetAttribute("Kind") == "sound"
				return if first ~= second then first else a.Name < b.Name
			end)
			local total = math.min(#rows, CHECKED)
			local classes = { image = "Decal", mesh = "SpecialMesh", sound = "Sound" }
			local asked, addresses, answers = {}, {}, {}
			for index = 1, total do
				local kind, file = rows[index]:GetAttribute("Kind"), rows[index]:GetAttribute("File")
				if not classes[kind] or type(file) ~= "string" or file == "" then
					continue
				end
				local address = "rbxasset://nexa/" .. file
				local probe
				local ok = pcall(function()
					probe = Instance.new(classes[kind])
					if kind == "sound" then
						probe.SoundId = address
					elseif kind == "mesh" then
						probe.MeshType = Enum.MeshType.FileMesh
						probe.MeshId = address
					else
						probe.ColorMapContent = Content.fromUri(address)
					end
				end)
				if ok then
					table.insert(asked, probe)
					table.insert(addresses, address)
				elseif probe then
					probe:Destroy()
				end
			end
			if #asked == 0 then
				return if total == 0 then "no files to check" else string.format("%d sampled files unsupported", total)
			end
			local done = false
			task.spawn(function()
				local ok, err = pcall(ContentProvider.PreloadAsync, ContentProvider, asked, function(address, status)
					if answers[address] == nil then
						answers[address] = status
					end
				end)
				if not ok then
					Codec.warnOnce("filecheck", "file check: " .. tostring(err))
				end
				done = true
			end)
			local limit = os.clock() + 20
			while not done and os.clock() < limit do
				task.wait(0.1)
			end
			local loaded, failed, timedOut, unconfirmed = 0, 0, 0, 0
			local firstFailure
			for index, probe in asked do
				probe:Destroy()
				local address = addresses[index]
				local status = answers[address]
				if status == Enum.AssetFetchStatus.Success then
					loaded += 1
				elseif status == Enum.AssetFetchStatus.Failure then
					failed += 1
					firstFailure = firstFailure or address
				elseif status == Enum.AssetFetchStatus.TimedOut or not done then
					timedOut += 1
				else
					unconfirmed += 1
				end
			end
			local report = { string.format("loaded %d of %d sampled files", loaded, total) }
			if failed > 0 then
				table.insert(report, string.format("%d failed (%s)", failed, string.sub(firstFailure, 1, 96)))
			end
			if timedOut > 0 then
				table.insert(report, string.format("%d timed out", timedOut))
			end
			if total > #asked then
				table.insert(report, string.format("%d unsupported", total - #asked))
			end
			if unconfirmed > 0 then
				table.insert(report, string.format("%d unconfirmed", unconfirmed))
			end
			return table.concat(report, ", ")
		end

		CollectionService:GetInstanceAddedSignal(MARK):Connect(apply)
		local parts = CollectionService:GetTagged(MARK)
		for _, part in parts do
			local ok, err = pcall(apply, part)
			if not ok then
				Codec.warnOnce("materialpart", "a part kept its colour picture only: " .. tostring(err))
			end
			pace()
		end
		if wetSources then
			Codec.startWetMaterials({
				materials = materials, sources = wetSources, controls = controls,
				pixels = pixels, upload = upload, settings = function() return baked, others, spare end,
			})
		end
		print(
			string.format(
				"%s %s: %d of %d materials on %d parts, %d pictures up to %d (%s), %s, %.1f s",
				Codec.LOG,
				if editing then "Edit" else "Play",
				counts.built,
				counts.built + counts.failed,
				counts.parts,
				counts.pictures,
				side,
				if baked then "baked" else "live",
				if editing then check() else "files are checked while editing",
				os.clock() - started
			)
		)
	end

	local function begin(folder)
		if folder.Name == "NexaMaterials" and folder:GetAttribute("Schema") == TABLE_SCHEMA then
			task.spawn(run, folder)
			return true
		end
		return false
	end
	local folder = ReplicatedStorage:FindFirstChild("NexaMaterials")
	if not (folder and begin(folder)) then
		local waiting
		waiting = ReplicatedStorage.ChildAdded:Connect(function(child)
			if begin(child) then
				waiting:Disconnect()
			end
		end)
	end
end
