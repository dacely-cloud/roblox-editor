-- Humanoid:ApplyDescription / ApplyDescriptionReset (and their *Async
-- names), AccessoryDescription / MakeupDescription:GetAppliedInstance.
-- The character is really rebuilt: body colours, R15 scales (parts,
-- attachments, joints, HipHeight, the scale NumberValues), classic
-- clothing, face, rigid and layered accessories (downloaded with the
-- session through InsertService:LoadAsset, attached with an AccessoryWeld
-- like Humanoid:AddAccessory), the Animate script's animations; then the
-- applied copy becomes the Humanoid's HumanoidDescription child and
-- ApplyDescriptionFinished fires.
-- ApplyDescription changes only what differs from the description applied
-- before (accessories a game added itself stay); ApplyDescriptionReset
-- removes everything the description doesn't list. Body parts (Head /
-- Torso / limbs, as properties or BodyPartDescription children) are put
-- on: R15 swaps the rig's MeshParts, R6 its CharacterMeshes and head mesh.
-- See checks/parity/avatar.md.

local server_made, fire, load_start, load_poll, wrap_deform, wrap_bind, set_spawn_effect_played, spawn_effects_enabled, SPAWN_EFFECT_LIFETIME_S, SPAWN_EFFECT_DESTROY_DELAY_S, wrap_prepare, wrap_cage, wrap_target, delivers_late, scales_done, host = ...
local host_delivers, mesh_coming = host.delivers, host.mesh_coming
local M = __rs_lua_methods

local applied = setmetatable({}, { __mode = "k" }) -- AccessoryDescription / MakeupDescription → instance
local loaded = {} -- asset id → Model (a template, cloned per use)

-- Downloads yield (the worker fetches, this polls each frame), as Studio's
-- ApplyDescription yields while it loads the character's assets. `now`: what
-- a Nexa preview's host has not delivered yet counts as missing.
local function fetch(id, format, now)
	local job = load_start(id, format, not now)
	while true do
		local m, err = load_poll(job)
		if m then
			return m
		elseif m == nil then
			return nil, err
		elseif err then
			return nil, "the file has not come"
		end
		task.wait()
	end
end
__rs_avatar_load = fetch

local coming = {} -- asset id → its download, asked of a Nexa preview's host
local overdue = {} -- the ones that no script waits for any longer

-- Whether a model is still on its way from a Nexa preview's host. The
-- character is dressed with what is here, and the rest joins it (`join`).
local function awaited(id, format)
	if not host_delivers() or id == nil or id <= 0 then
		return false
	end
	local key = tostring(id) .. "|" .. (format or "")
	if loaded[key] ~= nil then
		return false
	end
	coming[key] = coming[key] or load_start(id, format, true)
	local m, err = load_poll(coming[key])
	if m == false then
		if err and not overdue[key] then
			overdue[key] = true
			warn(string.format("Humanoid::ApplyDescription() asset %d has not come yet", id))
		end
		return true
	end
	coming[key], overdue[key] = nil, nil
	loaded[key] = m or false
	if not m then
		warn(string.format("Humanoid::ApplyDescription() could not load asset %d: %s", id, tostring(err)))
	end
	return false
end

-- `quiet` when the caller shows the asset without its model.
local function load(id, format, quiet)
	if id == nil or id <= 0 or (not quiet and awaited(id, format)) then
		return nil
	end
	local key = tostring(id) .. "|" .. (format or "")
	local m = loaded[key]
	if m == nil then
		local r, err = fetch(id, format, quiet)
		m = r or false
		loaded[key] = m
		if not r and not quiet then
			warn(string.format("Humanoid::ApplyDescription() could not load asset %d: %s", id, tostring(err)))
		end
	end
	return m and m:Clone() or nil
end

local function first(model, class)
	if model == nil then
		return nil
	end
	for _, d in model:GetDescendants() do
		if d:IsA(class) then
			return d
		end
	end
	return nil
end

local COLORS = {
	HeadColor = { "Head" },
	TorsoColor = { "Torso", "UpperTorso", "LowerTorso" },
	LeftArmColor = { "Left Arm", "LeftUpperArm", "LeftLowerArm", "LeftHand" },
	RightArmColor = { "Right Arm", "RightUpperArm", "RightLowerArm", "RightHand" },
	LeftLegColor = { "Left Leg", "LeftUpperLeg", "LeftLowerLeg", "LeftFoot" },
	RightLegColor = { "Right Leg", "RightUpperLeg", "RightLowerLeg", "RightFoot" },
}

local function apply_colors(char, d)
	local bc = char:FindFirstChildOfClass("BodyColors")
	if bc == nil then
		bc = Instance.new("BodyColors")
		bc.Name = "Body Colors"
		bc.Parent = char
	end
	for prop, parts in COLORS do
		local c = d[prop]
		bc[prop .. "3"] = c
		for _, n in parts do
			local p = char:FindFirstChild(n)
			if p and p:IsA("BasePart") then
				p.Color = c
			end
		end
	end
end

-- (in the order a server makes the values: REE rigs.luau Dress; loopback/
-- character_load "NumberValue:BodyTypeScale NumberValue:BodyProportionScale ...")
local SCALES = {
	{ "BodyTypeScale", "BodyTypeScale" },
	{ "ProportionScale", "BodyProportionScale" },
	{ "WidthScale", "BodyWidthScale" },
	{ "HeightScale", "BodyHeightScale" },
	{ "DepthScale", "BodyDepthScale" },
	{ "HeadScale", "HeadScale" },
}

-- Studio's R15 body-type factors relative to Classic, measured part by part
-- (Players:CreateHumanoidModelFromDescription, Studio 0.744): BodyType 1
-- with Proportion 0 (ProportionsNormal) and with Proportion 1
-- (ProportionsSlender). A part's size is its OriginalSize times
-- lerp(1, lerp(Normal, Slender, Proportion), BodyType) over its own
-- AvatarPartScaleType's factor, times Width/Height/Depth (HeadScale for the
-- head); checked against every measured mix.
local KIND = {
	UpperTorso = "UpperTorso", LowerTorso = "LowerTorso", Head = "Head",
	LeftUpperArm = "Arm", LeftLowerArm = "Arm", RightUpperArm = "Arm", RightLowerArm = "Arm",
	LeftHand = "Hand", RightHand = "Hand",
	LeftUpperLeg = "UpperLeg", RightUpperLeg = "UpperLeg", LeftLowerLeg = "LowerLeg", RightLowerLeg = "LowerLeg",
	LeftFoot = "Foot", RightFoot = "Foot",
}
local NORMAL, SLENDER
local function tables()
	if NORMAL then return end
	NORMAL = {
	UpperTorso = Vector3.new(1.033, 1.309, 1.14), LowerTorso = Vector3.new(1.033, 1.309, 1.14),
	Head = Vector3.new(0.942, 0.942, 0.942), Arm = Vector3.new(1.129, 1.342, 1.132),
	Hand = Vector3.new(1.066, 1.174, 1.231), UpperLeg = Vector3.new(1.023, 1.506, 1.023),
	LowerLeg = Vector3.new(1.023, 1.506, 1.023), Foot = Vector3.new(1.079, 1.267, 1.129),
}
SLENDER = {
	UpperTorso = Vector3.new(0.905346, 1.204232, 1.013333), LowerTorso = Vector3.new(0.985687, 1.004605, 1.013333),
	Head = Vector3.new(0.896289, 0.942, 0.896289), Arm = Vector3.new(1.003556, 1.207921, 1.006222),
	Hand = Vector3.new(0.947556, 1.174, 1.094222), UpperLeg = Vector3.new(0.976145, 1.40093, 0.909333),
	LowerLeg = Vector3.new(0.976145, 1.300518, 0.909333), Foot = Vector3.new(1.02958, 1.133274, 1.003556),
}
end

local function scale_value(h, name, default)
	local v = h:FindFirstChild(name)
	if v and v:IsA("NumberValue") then
		return v.Value
	end
	return default
end

-- The part's factor for scale values `sv` (relative to its unscaled asset).
local function part_factor(part, sv)
	local kind = KIND[part.Name]
	if kind == nil then
		return Vector3.one
	end
	tables()
	local n, sl = NORMAL[kind], SLENDER[kind]
	local target = Vector3.one:Lerp(n:Lerp(sl, sv.p), sv.b)
	local st = part:FindFirstChild("AvatarPartScaleType")
	local native = Vector3.one
	if st and st:IsA("StringValue") then
		if st.Value == "ProportionsNormal" then
			native = n
		elseif st.Value == "ProportionsSlender" then
			native = sl
		end
	end
	local hwd = part.Name == "Head" and Vector3.one * sv.head or Vector3.new(sv.w, sv.h, sv.d)
	return target / native * hwd
end

local function values_of(h)
	return {
		h = scale_value(h, "BodyHeightScale", 1), w = scale_value(h, "BodyWidthScale", 1),
		d = scale_value(h, "BodyDepthScale", 1), head = scale_value(h, "HeadScale", 1),
		p = scale_value(h, "BodyProportionScale", 0), b = scale_value(h, "BodyTypeScale", 0),
	}
end

-- The unscaled value kept in a Vector3Value child (OriginalSize /
-- OriginalPosition, as Roblox's rigs carry), made from `now / factor` the
-- first time.
local function original(inst, name, now, factor)
	local v = inst:FindFirstChild(name)
	if v == nil or not v:IsA("Vector3Value") then
		v = Instance.new("Vector3Value")
		v.Name = name
		v.Value = now / factor
		v.Parent = inst
	end
	return v.Value
end

local function rig_att(part, joint)
	local a = part and part:FindFirstChild(joint .. "RigAttachment")
	return a and a:IsA("Attachment") and a or nil
end

-- HipHeight from the rig's attachments: root centre down the left leg to the
-- sole, less half the root's height (how Roblox derives it for R15).
local function hip_from_rig(char)
	local root = char:FindFirstChild("HumanoidRootPart")
	local lt, ul, ll, ft = char:FindFirstChild("LowerTorso"), char:FindFirstChild("LeftUpperLeg"), char:FindFirstChild("LeftLowerLeg"), char:FindFirstChild("LeftFoot")
	local chain = {
		{ rig_att(root, "Root"), rig_att(lt, "Root") },
		{ rig_att(lt, "LeftHip"), rig_att(ul, "LeftHip") },
		{ rig_att(ul, "LeftKnee"), rig_att(ll, "LeftKnee") },
		{ rig_att(ll, "LeftAnkle"), rig_att(ft, "LeftAnkle") },
	}
	local y = 0
	for _, pair in chain do
		if pair[1] == nil or pair[2] == nil then
			return nil
		end
		y += pair[1].Position.Y - pair[2].Position.Y
	end
	y -= ft.Size.Y / 2
	return -y - root.Size.Y / 2
end

-- What a body part's unscaled size is multiplied by.
local function body_factor(part, sv)
	if part.Name == "HumanoidRootPart" then
		return Vector3.new(sv.w, sv.h, sv.d)
	end
	return KIND[part.Name] and part_factor(part, sv)
end

-- A rigid accessory on the head grows with it (avatar.rs
-- scale_rigid_accessory, the same rule for a spawned character).
local function scale_accessory(acc, head, ratio)
	local handle = acc:FindFirstChild("Handle")
	local weld = handle and handle:FindFirstChild("AccessoryWeld")
	if weld == nil or weld.Part1 ~= head or handle:FindFirstChildOfClass("WrapLayer") then
		return
	end
	original(handle, "OriginalSize", handle.Size, Vector3.one)
	handle.Size *= ratio
	for _, c in handle:GetChildren() do
		if c:IsA("Attachment") then
			original(c, "OriginalPosition", c.Position, Vector3.one)
			c.Position *= ratio
		elseif c:IsA("DataModelMesh") then
			c.Scale *= ratio
			c.Offset *= ratio
		end
	end
	weld.C0 = weld.C0.Rotation + weld.C0.Position * ratio
	weld.C1 = weld.C1.Rotation + weld.C1.Position * ratio
end

-- Resizes an R15 body from scale values `old` to `new`, or only keeps its
-- unscaled sizes when `new` is nil. `fresh` parts are at their asset's size.
local function resize(char, h, old, new, fresh, height)
	local head = char:FindFirstChild("Head")
	local head_before = head and head:IsA("BasePart") and not fresh[head] and head.Size
	for _, p in char:GetChildren() do
		local f_old = p:IsA("BasePart") and body_factor(p, old)
		if f_old then
			if fresh[p] then
				f_old = Vector3.one
			end
			local before = p.Size
			local f_new = new and body_factor(p, new)
			local unscaled = original(p, "OriginalSize", before, f_old)
			if f_new then
				p.Size = unscaled * f_new
			end
			local grown = p.Size / before
			for _, a in p:GetChildren() do
				if a:IsA("Attachment") then
					local at = original(a, "OriginalPosition", a.Position, f_old)
					if f_new then
						a.Position = at * f_new
					end
				elseif a:IsA("BallSocketConstraint") then
					a.MaxFrictionTorque *= grown.X * grown.Y * grown.Z
				end
			end
		end
	end
	if new == nil then
		return
	end
	if head_before and head.Size ~= head_before then
		for _, acc in char:GetChildren() do
			if acc:IsA("Accoutrement") then
				scale_accessory(acc, head, head.Size / head_before)
			end
		end
	end
	-- Joints sit on the rig attachments again (BuildRigFromAttachments).
	for _, j in char:GetDescendants() do
		if j:IsA("Motor6D") and j.Name ~= "" then
			local a0, a1 = rig_att(j.Part0, j.Name), rig_att(j.Part1, j.Name)
			if a0 and a1 then
				j.C0 = a0.CFrame
				j.C1 = a1.CFrame
			end
		end
	end
	local hip = height and hip_from_rig(char)
	if hip and hip > 0 then
		h.HipHeight = hip
	end
end

-- A script or a tween changed the Humanoid's scale values: `before` has what
-- each of them was, under "" when AutomaticScalingEnabled changed.
local VALUE_KEY = {
	BodyHeightScale = "h", BodyWidthScale = "w", BodyDepthScale = "d", HeadScale = "head",
	BodyProportionScale = "p", BodyTypeScale = "b",
}
local function rescale(h, before)
	local char = h.Parent
	if char == nil or h.RigType ~= Enum.HumanoidRigType.R15 then
		return
	end
	local new = values_of(h)
	local old = table.clone(new)
	for name, v in before do
		if name ~= "" then
			old[VALUE_KEY[name]] = v
		end
	end
	local height = before[""] ~= nil or old.h ~= new.h or old.b ~= new.b or old.p ~= new.p
	resize(char, h, old, if h.AutomaticScalingEnabled then new else nil, {}, height)
end

local function apply_scales(char, h, d, fresh)
	local old = values_of(h)
	for _, s in SCALES do
		local v = h:FindFirstChild(s[2])
		if v == nil then
			v = Instance.new("NumberValue")
			v.Name = s[2]
			v.Parent = h
		end
		v.Value = d[s[1]]
	end
	scales_done(h)
	if h.RigType == Enum.HumanoidRigType.R15 then
		resize(char, h, old, if h.AutomaticScalingEnabled then values_of(h) else nil, fresh, true)
	end
end

-- A body part's asset id: its BodyPartDescription child's AssetId (how the
-- avatar editor sets them: BodyPart and AssetId, the property left 0; Studio's
-- description models carry all six), else the property.
local function body_part_id(d, prop)
	local want = Enum.BodyPart[prop]
	for _, c in d:GetChildren() do
		if c:IsA("BodyPartDescription") and c.BodyPart == want and c.AssetId ~= 0 then
			return c.AssetId
		end
	end
	return d[prop]
end

-- Body parts: a Torso / Left Arm … asset holds the R15 MeshParts in a
-- folder (R15ArtistIntent, else R15Fixed, else R15); a head asset is fetched
-- in Studio's MeshPart-head format. Each replaces its part through
-- Humanoid:ReplaceBodyPartR15 (joints rebuilt on the rig attachments).
-- R6 takes the same packages' R6 forms, as a spawned character's do
-- (avatar.rs put_on_body): the R6 folder's CharacterMeshes replace those for
-- the same BodyPart; a head asset's root SpecialMesh replaces the Head's
-- mesh, and one tagged NoFace takes the face away.
local BODY = {
	{ "Torso", { "UpperTorso", "LowerTorso" } },
	{ "LeftArm", { "LeftUpperArm", "LeftLowerArm", "LeftHand" } },
	{ "RightArm", { "RightUpperArm", "RightLowerArm", "RightHand" } },
	{ "LeftLeg", { "LeftUpperLeg", "LeftLowerLeg", "LeftFoot" } },
	{ "RightLeg", { "RightUpperLeg", "RightLowerLeg", "RightFoot" } },
	{ "Head", { "Head" } },
}

local unworn = setmetatable({}, { __mode = "k" }) -- Humanoid → the body parts of its description that are not on yet

local function body_format(prop, r15)
	return r15 and prop == "Head" and "avatar_meshpart_head" or nil
end

local function r15_folder(m)
	return m:FindFirstChild("R15ArtistIntent") or m:FindFirstChild("R15Fixed") or m:FindFirstChild("R15") or m
end

-- Whether a body part is still on its way from a Nexa preview's host, and
-- whether that is overdue. Its model only names its meshes, and a part without
-- its mesh is drawn as nothing: the part it replaces stays until both are here.
local function limb_coming(d, b, r15)
	local prop, parts = b[1], b[2]
	local id, format = body_part_id(d, prop), body_format(b[1], r15)
	local key = tostring(id) .. "|" .. (format or "")
	if awaited(id, format) then
		return true, overdue[key] ~= nil
	end
	local m, meshes, pictures = loaded[key], {}, {}
	if not host_delivers() or not m then
		return false, false
	end
	if r15 then
		for _, name in parts do
			local src = r15_folder(m):FindFirstChild(name, true)
			if src and src:IsA("MeshPart") then
				table.insert(meshes, src.MeshId)
			end
		end
	elseif prop == "Head" then
		local sm, part = m:FindFirstChildOfClass("SpecialMesh"), m:FindFirstChildOfClass("MeshPart")
		table.insert(meshes, if sm then sm.MeshId elseif part then part.MeshId else "")
	else
		local folder = m:FindFirstChild("R6")
		for _, cm in folder and folder:GetChildren() or {} do
			if cm:IsA("CharacterMesh") then
				for _, file in { cm.MeshId, cm.BaseTextureId, cm.OverlayTextureId } do
					if file ~= 0 then
						local uri = "rbxassetid://" .. file
						table.insert(meshes, uri)
						pictures[uri] = file ~= cm.MeshId or nil
					end
				end
			end
		end
	end
	local coming, late = false, true
	for _, uri in meshes do
		local open, waited, refused = mesh_coming(uri)
		coming = coming or open
		late = late and (waited or not open)
		-- (a picture that is missing is told of by who draws it)
		if (waited or refused) and not overdue[uri] and not pictures[uri] then
			overdue[uri] = true
			local why = if refused then "is not available" else "has not come yet"
			warn(string.format("Humanoid::ApplyDescription() mesh %s of asset %d %s", uri, id, why))
		end
	end
	return coming, coming and late
end

-- `props`: the body parts to put on.
local function apply_body_parts_r6(char, d, props)
	for _, b in BODY do
		local prop = b[1]
		if props[prop] then
			local m = load(body_part_id(d, prop))
			if m then
				if prop == "Head" then
					local head = char:FindFirstChild("Head")
					local sm = m:FindFirstChildOfClass("SpecialMesh")
					local part = m:FindFirstChildOfClass("MeshPart")
					if sm == nil and part then
						-- A Nexa preview's host delivers every head as a MeshPart.
						sm = Instance.new("SpecialMesh")
						sm.MeshId = part.MeshId
						sm.TextureId = part.TextureID
					end
					if head and sm then
						for _, c in head:GetChildren() do
							if c:IsA("DataModelMesh") then
								c:Destroy()
							end
						end
						if game:GetService("CollectionService"):HasTag(sm, "NoFace") then
							local face = head:FindFirstChild("face")
							if face then
								face:Destroy()
							end
						end
						sm.Parent = head
					end
				else
					-- A package without a mesh for the limb leaves it a plain block.
					for _, old in char:GetChildren() do
						if old:IsA("CharacterMesh") and old.BodyPart == Enum.BodyPart[prop] then
							old:Destroy()
						end
					end
					local folder = m:FindFirstChild("R6")
					for _, cm in folder and folder:GetChildren() or {} do
						if cm:IsA("CharacterMesh") then
							for _, old in char:GetChildren() do
								if old:IsA("CharacterMesh") and old.BodyPart == cm.BodyPart then
									old:Destroy()
								end
							end
							cm.Parent = char
						end
					end
				end
				m:Destroy()
			end
		end
	end
end

-- `joins`: a part that comes after the colours were put on takes them over.
local function apply_body_parts(h, d, props, fresh, joins)
	if h.RigType ~= Enum.HumanoidRigType.R15 then
		apply_body_parts_r6(h.Parent, d, props)
		return
	end
	for _, b in BODY do
		local prop, parts = b[1], b[2]
		if props[prop] then
			local id = body_part_id(d, prop)
			local m = load(id, body_format(prop, true))
			if m then
				local folder = r15_folder(m)
				for _, name in parts do
					local src = folder:FindFirstChild(name, true)
					if src and src:IsA("BasePart") then
						src.Parent = nil
						local worn = joins and h.Parent:FindFirstChild(name)
						if worn and worn:IsA("BasePart") then
							src.Color = worn.Color
						end
						local ok, done = pcall(function()
							return h:ReplaceBodyPartR15(Enum.BodyPartR15[name], src)
						end)
						if ok and done then
							fresh[src] = true
						else
							warn(string.format("Humanoid::ApplyDescription() could not replace %s with asset %d: %s", name, id, tostring(done)))
						end
					end
				end
				m:Destroy()
			end
		end
	end
end

local CLOTHES = {
	{ "Shirt", "Shirt", "Shirt", "ShirtTemplate" },
	{ "Pants", "Pants", "Pants", "PantsTemplate" },
	{ "GraphicTShirt", "ShirtGraphic", "Shirt Graphic", "Graphic" },
}

-- Whether the character's clothing of `class` was replaced or removed.
local function set_clothing(char, prop, class, name, field, id, old_id, reset)
	local cur = char:FindFirstChildOfClass(class)
	if id == old_id and not reset and (id == 0 or cur) then
		return false
	end
	if cur then
		cur:Destroy()
	end
	if id == 0 then
		return cur ~= nil
	end
	local m = load(id, nil, delivers_late)
	local src = first(m, class)
	-- A Nexa preview's host delivers the asset later (runtime_ext.rs, late_picture).
	local template = src and src[field] or (delivers_late and not m and "rbxassetid://" .. id) or nil
	if template then
		local c = Instance.new(class)
		c.Name = name
		c[field] = template
		c.Parent = char
	end
	if m then
		m:Destroy()
	end
	return cur ~= nil or template ~= nil
end

-- BasePart.OutfitChanged (no parameters, deprecated): fires once per apply on
-- each body part covered by a replaced or removed Shirt / Pants (R6 and R15).
local OUTFIT_PARTS = {
	Shirt = { "Torso", "UpperTorso", "LowerTorso", "Left Arm", "Right Arm", "LeftUpperArm", "LeftLowerArm", "LeftHand", "RightUpperArm", "RightLowerArm", "RightHand" },
	Pants = { "Torso", "UpperTorso", "LowerTorso", "Left Leg", "Right Leg", "LeftUpperLeg", "LeftLowerLeg", "LeftFoot", "RightUpperLeg", "RightLowerLeg", "RightFoot" },
}

local function set_face(char, id, old_id, reset, fresh)
	local head = char:FindFirstChild("Head")
	if head == nil or (id == old_id and not reset and not fresh[head]) then
		return
	end
	-- A dynamic head may have its own decal. Leave its art and controls intact.
	local mesh = head:FindFirstChildOfClass("SpecialMesh")
	if head:FindFirstChildOfClass("FaceControls") or (mesh and game:GetService("CollectionService"):HasTag(mesh, "NoFace")) then
		return
	end
	local face = head:FindFirstChild("face")
	if face and (face.ClassName ~= "Decal" or (fresh[head] and id == 0)) then
		return
	end
	local texture
	if id == 0 then
		texture = "rbxasset://textures/face.png"
	else
		local m = load(id, nil, delivers_late)
		local src = first(m, "Decal")
		texture = src and src.Texture or (delivers_late and not m and "rbxassetid://" .. id) or nil
		if m then
			m:Destroy()
		end
		if not texture or texture == "" or head.Parent ~= char then
			return
		end
	end
	if not face then
		face = Instance.new("Decal")
		face.Name = "face"
	end
	face.Face = Enum.NormalId.Front
	face.Texture = texture
	if not face.Parent then face.Parent = head end
end

-- Humanoid:AddAccessory's attachment: the handle's attachment welded to the
-- body attachment of the same name.
local function attach(char, acc, a)
	local handle = acc:FindFirstChild("Handle")
	if handle and handle:IsA("BasePart") then
		handle.Anchored = false
		handle.CanCollide = false
		if a and not a.IsLayered and typeof(a.Scale) == "Vector3" then
			local sx = math.clamp(a.Scale.X, 0.1, 4.0)
			local sy = math.clamp(a.Scale.Y, 0.1, 4.0)
			local sz = math.clamp(a.Scale.Z, 0.1, 4.0)
			if math.abs(sx - 1) > 1e-4 or math.abs(sy - 1) > 1e-4 or math.abs(sz - 1) > 1e-4 then
				local f = Vector3.new(sx, sy, sz)
				if not handle:FindFirstChild("OriginalSize") then
					local orig = Instance.new("Vector3Value")
					orig.Name = "OriginalSize"
					orig.Value = handle.Size
					orig.Parent = handle
				end
				handle.Size = handle.Size * f
				for _, child in handle:GetChildren() do
					if child:IsA("Attachment") then
						if not child:FindFirstChild("OriginalPosition") then
							local op = Instance.new("Vector3Value")
							op.Name = "OriginalPosition"
							op.Value = child.CFrame.Position
							op.Parent = child
						end
						local p = child.CFrame.Position * f
						child.CFrame = CFrame.new(p) * (child.CFrame - child.CFrame.Position)
					elseif child:IsA("DataModelMesh") then
						child.Scale = child.Scale * f
						child.Offset = child.Offset * f
					end
				end
			end
		end
		for _, att in handle:GetChildren() do
			if att:IsA("Attachment") then
				for _, part in char:GetChildren() do
					local body = part:IsA("BasePart") and part:FindFirstChild(att.Name)
					if body and body:IsA("Attachment") then
						local w = Instance.new("Weld")
						w.Name = "AccessoryWeld"
						w.Part0 = handle
						w.Part1 = part
						local offset = CFrame.new()
						if a and not a.IsLayered then
							offset = CFrame.new(a.Position) * CFrame.fromOrientation(math.rad(a.Rotation.X), math.rad(a.Rotation.Y), math.rad(a.Rotation.Z))
						end
						w.C0 = att.CFrame
						w.C1 = body.CFrame * offset
						w.Parent = handle
						acc.Parent = char
						return
					end
				end
			end
		end
		-- Legacy AttachmentPoint hat (no Attachment child): weld directly to Head.
		local head = char:FindFirstChild("Head")
		if head and head:IsA("BasePart") then
			local w = Instance.new("Weld")
			w.Name = "AccessoryWeld"
			w.Part0 = handle
			w.Part1 = head
			local offset = CFrame.new()
			if a and not a.IsLayered then
				offset = CFrame.new(a.Position) * CFrame.fromOrientation(math.rad(a.Rotation.X), math.rad(a.Rotation.Y), math.rad(a.Rotation.Z))
			end
			local ok_ap, ap = pcall(function() return acc.AttachmentPoint end)
			w.C0 = (ok_ap and typeof(ap) == "CFrame") and ap or CFrame.new()
			w.C1 = CFrame.new(0, 0.5, 0) * offset
			w.Parent = handle
		end
	end
	acc.Parent = char
end

local function key(a)
	return tostring(a.AssetId) .. (a.IsLayered and "L" or "R")
end

-- Accessory → the parts that its Handle is fastened to, whoever did that.
local function fastened(char)
	local on, handles = {}, {}
	for _, acc in char:GetChildren() do
		local handle = acc:IsA("Accoutrement") and acc:FindFirstChild("Handle")
		if handle and handle:IsA("BasePart") then
			on[acc], handles[handle] = {}, acc
		end
	end
	for _, j in if next(on) then char:GetDescendants() else {} do
		local a, b
		if j:IsA("JointInstance") or j:IsA("WeldConstraint") then
			a, b = j.Part0, j.Part1
		elseif j:IsA("RigidConstraint") then
			a, b = j.Attachment0 and j.Attachment0.Parent, j.Attachment1 and j.Attachment1.Parent
		end
		if a and b then
			if handles[a] then
				table.insert(on[handles[a]], b)
			end
			if handles[b] then
				table.insert(on[handles[b]], a)
			end
		end
	end
	return on
end

-- Accessories that were on a part that was swapped out attach again. The
-- part took their weld with it. `on`: `fastened` before the swap. One that a
-- script had taken off stays off.
local function attach_again(char, on)
	for acc, parts in on do
		local lost = parts[1] ~= nil and acc.Parent == char
		for _, p in parts do
			lost = lost and p.Parent == nil
		end
		if lost then
			local w = acc.Handle:FindFirstChild("AccessoryWeld")
			if w then
				w:Destroy()
			end
			attach(char, acc, nil)
		end
	end
end

-- `made` gets the accessory of each asset id. `only`: the asset ids to add.
local function wear(char, desc, base, reset, made, only)
	-- Accessories: drop the ones the old description had (all of them on a
	-- reset) that the new one doesn't, add the new ones.
	local want = {}
	for _, a in desc:GetAccessories(true) do
		want[key(a)] = a
	end
	local had = {}
	for _, a in base:GetAccessories(true) do
		had[key(a)] = true
	end
	local present = {}
	for _, acc in char:GetChildren() do
		if acc:IsA("Accoutrement") then
			local id = acc:GetAttribute("RobloxEditorAssetId")
			local k = id and (tostring(id) .. (acc:GetAttribute("RobloxEditorLayered") and "L" or "R"))
			if k and want[k] then
				present[k] = acc
			elseif reset or (k and had[k]) then
				acc:Destroy()
			end
		end
	end
	for k, a in want do
		local acc = present[k]
		if acc == nil and only and not only[a.AssetId] then
			continue
		end
		if acc == nil then
			local m = load(a.AssetId)
			acc = first(m, "Accoutrement")
			if acc then
				acc.Parent = nil
				-- As Studio's loader: the entry's type, and a layered one's
				-- Order and Puffiness on its WrapLayer.
				pcall(function()
					acc.AccessoryType = a.AccessoryType
				end)
				local h = acc:FindFirstChild("Handle")
				local wl = h and h:FindFirstChildOfClass("WrapLayer")
				if a.IsLayered and wl then
					if a.Order ~= nil then
						wl.Order = a.Order
					end
					wl.Puffiness = math.clamp(a.Puffiness or 1, -1, 1)
				end
				acc:SetAttribute("RobloxEditorAssetId", a.AssetId)
				acc:SetAttribute("RobloxEditorLayered", a.IsLayered or nil)
				attach(char, acc, a)
			end
			if m then
				m:Destroy()
			end
		elseif not a.IsLayered then
			-- Re-apply Accessory Adjustment (Position/Rotation) when updated on an already-worn accessory.
			local handle = acc:FindFirstChild("Handle")
			local w = handle and handle:FindFirstChild("AccessoryWeld")
			if w and w:IsA("Weld") and w.Part1 then
				local offset = CFrame.new(a.Position) * CFrame.fromOrientation(math.rad(a.Rotation.X), math.rad(a.Rotation.Y), math.rad(a.Rotation.Z))
				local matched_body = nil
				for _, att in handle:GetChildren() do
					if att:IsA("Attachment") then
						local b = w.Part1:FindFirstChild(att.Name)
						if b and b:IsA("Attachment") then
							matched_body = b
							break
						end
					end
				end
				if matched_body then
					w.C1 = matched_body.CFrame * offset
				else
					w.C1 = CFrame.new(0, 0.5, 0) * offset
				end
			end
		end
		made[a.AssetId] = acc
	end
end

local function animate(char, desc, base, reset)
	-- Animations: the Animate script's StringValue / Animation ids.
	local animate = char:FindFirstChild("Animate")
	if animate then
		for prop, slot in { RunAnimation = "run", WalkAnimation = "walk", JumpAnimation = "jump", FallAnimation = "fall", IdleAnimation = "idle", ClimbAnimation = "climb", SwimAnimation = "swim", MoodAnimation = "mood" } do
			local id = desc[prop]
			if id ~= 0 and (id ~= base[prop] or reset) then
				local m = load(id)
				local sv = animate:FindFirstChild(slot)
				if m and sv then
					local src = m:FindFirstChild(slot, true) or m
					local anims = {}
					for _, x in src:GetDescendants() do
						if x:IsA("Animation") then
							table.insert(anims, x)
						end
					end
					local i = 0
					for _, x in sv:GetChildren() do
						if x:IsA("Animation") then
							i += 1
							local from = anims[i] or anims[1]
							if from then
								x.AnimationId = from.AnimationId
							end
						end
					end
				end
				if m then
					m:Destroy()
				end
			end
		end
	end
end

local ANIMATIONS = { "RunAnimation", "WalkAnimation", "JumpAnimation", "FallAnimation", "IdleAnimation", "ClimbAnimation", "SwimAnimation", "MoodAnimation" }
local dressing = setmetatable({}, { __mode = "k" }) -- Humanoid → the description it is being dressed in
local playing = setmetatable({}, { __mode = "k" }) -- a player's Humanoid → the description whose files it plays without

-- Puts what a Nexa preview's host delivers later on the character as it
-- comes, the body in one step. A file that never comes leaves the rest on, and
-- one that is overdue no longer holds the body. `bare`: nothing of the
-- description's models is on yet. `state` tells ApplyDescription when to go on.
local function join(h, desc, made, bare, state)
	local r15 = h.RigType == Enum.HumanoidRigType.R15
	local waiting = {}
	local function want(id, format)
		-- (one still open from the description before this was not put on, even
		-- when it is here by now)
		local open = coming[tostring(id) .. "|" .. (format or "")] ~= nil
		if awaited(id, format) or open or (bare and id > 0) then
			table.insert(waiting, { id, format })
		end
	end
	local off = unworn[h] or {}
	unworn[h] = off
	if bare then
		for _, b in BODY do
			off[b[1]] = body_part_id(desc, b[1]) > 0 or nil
		end
	end
	for _, a in desc:GetAccessories(true) do
		want(a.AssetId)
	end
	for _, prop in ANIMATIONS do
		want(desc[prop])
	end
	while #waiting > 0 or next(off) do
		if not bare then
			task.wait()
		end
		bare = false
		local char = h.Parent
		if char == nil or dressing[h] ~= desc then
			return
		end
		local rest, here = {}, {}
		for _, w in waiting do
			if awaited(w[1], w[2]) then
				table.insert(rest, w)
			else
				here[w[1]] = true
			end
		end
		waiting = rest
		local body, held = {}, false
		for _, b in BODY do
			if off[b[1]] then
				local still, late = limb_coming(desc, b, r15)
				if not still then
					body[b[1]] = true
				elseif not late then
					held = true
				end
			end
		end
		local limbs = not held and next(body) ~= nil
		if limbs or next(here) then
			-- What came now is all that differs from what is on already.
			local base = desc:Clone()
			local clips = false
			for _, prop in ANIMATIONS do
				if here[desc[prop]] then
					base[prop] = 0
					clips = true
				end
			end
			local rules = __rs_avatar_rules
			for id in rules.joining(h, desc, limbs) do
				here[id] = true
			end
			local fresh, on = {}, if limbs then fastened(char) else {}
			if limbs then
				for prop in body do
					off[prop] = nil
				end
				apply_body_parts(h, desc, body, fresh, true)
			end
			if next(fresh) then
				apply_scales(char, h, desc, fresh)
				attach_again(char, on)
				set_face(char, desc.Face, desc.Face, false, fresh)
			end
			wear(char, desc, base, false, made, here)
			animate(char, desc, base, false)
			rules.joined(h, desc, here, limbs, fresh, clips)
		end
		state.late = not held
		for _, w in waiting do
			if not overdue[tostring(w[1]) .. "|" .. (w[2] or "")] then
				state.late = false
			end
		end
	end
	state.late = true
end

-- `join`, for a script that goes on with everything on, or once the rest is
-- overdue. False when the Humanoid was dressed in something else meanwhile.
local function join_and_wait(h, desc, made, bare)
	local state = { late = false }
	dressing[h] = desc
	task.spawn(join, h, desc, made, bare, state)
	while not state.late and dressing[h] == desc and h.Parent do
		task.wait()
	end
	return dressing[h] == desc
end

-- For a character made from a description (players_chat.luau).
__rs_avatar_join = function(h)
	local desc = host_delivers() and h:FindFirstChildOfClass("HumanoidDescription")
	if desc then
		join_and_wait(h, desc, {}, true)
	end
end

-- `quick`: returns with what is here. The rest of it joins (`join`).
local function apply(self, d, reset, name, quick)
	if d == nil then
		error("Humanoid::ApplyDescription() got nil humanoidDescription", 0)
	end
	if typeof(d) ~= "Instance" or not d:IsA("HumanoidDescription") then
		error("Unable to cast value to Object", 0)
	end
	-- A client applies descriptions to Humanoids it made; one the server
	-- made is the server's (Studio's Humanoid::setupApplyDescription; its
	-- message under FFlagHumanoidApplyDescriptionErrorMessage, which the
	-- player ships off).
	local refused = server_made(self)
	if refused then
		error(refused, 0)
	end
	local ok, desc = pcall(function()
		return d:Clone()
	end)
	if not ok or desc == nil then
		error("Humanoid:ApplyDescription: HumanoidDescription could not be cloned. Is Archivable set to false?", 0)
	end
	local char = self.Parent
	if char == nil or char:FindFirstChild("HumanoidRootPart") == nil then
		error("Humanoid::ApplyDescription() Humanoid has no HumanoidRootPart", 0)
	end
	-- Same asset twice is refused, as Studio does.
	local seen = {}
	for _, a in desc:GetAccessories(true) do
		if seen[a.AssetId] then
			error("Humanoid::ApplyDescription() HumanoidDescription has the same asset used more than once: " .. a.AssetId, 0)
		end
		seen[a.AssetId] = true
	end
	dressing[self] = desc
	if host_delivers() then
		-- What did not come before may be here now.
		for key, m in loaded do
			if m == false then
				loaded[key] = nil
			end
		end
	end
	local prev = self:FindFirstChildOfClass("HumanoidDescription")
	local base = prev or Instance.new("HumanoidDescription")

	-- The body changes in one step: now, or when all of it is here (`join`).
	local r15, body, held = self.RigType == Enum.HumanoidRigType.R15, {}, false
	for _, b in BODY do
		local id = body_part_id(desc, b[1])
		if id ~= 0 and (reset or id ~= body_part_id(base, b[1]) or (unworn[self] and unworn[self][b[1]])) then
			body[b[1]] = true
			held = limb_coming(desc, b, r15) or held
		end
	end
	unworn[self] = if held then body else nil
	local fresh, on = {}, fastened(char)
	if not held then
		apply_body_parts(self, desc, body, fresh)
	end
	attach_again(char, on)
	apply_colors(char, desc)
	apply_scales(char, self, desc, fresh)
	local outfit = {}
	for _, c in CLOTHES do
		if set_clothing(char, c[1], c[2], c[3], c[4], desc[c[1]], base[c[1]], reset) and OUTFIT_PARTS[c[2]] then
			for _, n in OUTFIT_PARTS[c[2]] do
				outfit[n] = true
			end
		end
	end
	for _, p in char:GetChildren() do
		if outfit[p.Name] and p:IsA("BasePart") then
			outfit[p.Name] = nil
			fire(p, "OutfitChanged")
		end
	end
	set_face(char, desc.Face, base.Face, reset, fresh)

	local made = {}
	wear(char, desc, base, reset, made)
	animate(char, desc, base, reset)

	-- Spawn effects (AvatarEffectDescription children):
	-- validated and attached to HumanoidRootPart with RBX_spawnEffect = true and Enabled = false.
	local function is_valid_spawn_effect_root(inst)
		if inst == nil then
			return false
		end
		if inst.ClassName == "ParticleEmitter" then
			return #inst:GetChildren() == 0
		end
		if inst.ClassName == "Attachment" then
			local kids = inst:GetChildren()
			if #kids == 0 then
				return false
			end
			for _, c in kids do
				if c.ClassName ~= "ParticleEmitter" or #c:GetChildren() ~= 0 then
					return false
				end
			end
			return true
		end
		return false
	end
	local function extract_valid_spawn_effect(container)
		local out = {}
		if container == nil then
			return out
		end
		for _, top in container:GetChildren() do
			if is_valid_spawn_effect_root(top) then
				table.insert(out, top)
			elseif not top:IsA("ParticleEmitter") and not top:IsA("Attachment") then
				for _, child in top:GetChildren() do
					if is_valid_spawn_effect_root(child) then
						table.insert(out, child)
					end
				end
			end
		end
		return out
	end
	local function set_spawn_emitters_enabled(inst, enabled)
		if inst == nil then
			return
		end
		if inst:IsA("ParticleEmitter") then
			inst.Enabled = enabled
		end
		for _, d in inst:GetDescendants() do
			if d:IsA("ParticleEmitter") then
				d.Enabled = enabled
			end
		end
	end
	local function clear_spawn_effects(hrp)
		if hrp == nil then
			return
		end
		for _, c in hrp:GetChildren() do
			if c:GetAttribute("RBX_spawnEffect") == true then
				c:Destroy()
			end
		end
	end
	local function spawn_effect_asset_id(hd)
		if hd == nil then
			return 0
		end
		for _, c in hd:GetChildren() do
			if c:IsA("AvatarEffectDescription") and c.AssetId > 0 then
				return c.AssetId
			end
		end
		return 0
	end
	local new_fx = spawn_effect_asset_id(desc)
	local old_fx = spawn_effect_asset_id(base)
	local hrp = char:FindFirstChild("HumanoidRootPart")
	if hrp and hrp:IsA("BasePart") then
		if new_fx > 0 and (new_fx ~= old_fx or reset) then
			local m = load(new_fx)
			clear_spawn_effects(hrp)
			if m then
				for _, inst in extract_valid_spawn_effect(m) do
					inst:SetAttribute("RBX_spawnEffect", true)
					set_spawn_emitters_enabled(inst, false)
					inst.Parent = hrp
				end
				m:Destroy()
			end
		elseif reset and new_fx == 0 then
			clear_spawn_effects(hrp)
		end
	end

	-- The applied copy (GetAppliedDescription clones it).
	if prev then
		prev:Destroy()
	end
	desc.Name = "HumanoidDescription"
	desc.Parent = self
	local function finish()
		if host_delivers() and not join_and_wait(self, desc, made, false) then
			return
		end
		for _, c in desc:GetChildren() do
			if c:IsA("AccessoryDescription") then
				applied[c] = made[c.AssetId]
			end
		end
		fire(self, "ApplyDescriptionFinished", desc)
	end
	if quick then
		playing[self] = desc
		task.spawn(function()
			finish()
			if playing[self] == desc then
				playing[self] = nil
			end
		end)
	else
		finish()
	end
end

-- For a player's own character, which plays while its files come. A script
-- that calls ApplyDescription waits for them, as in Studio.
__rs_avatar_dress = function(h, d)
	apply(h, d, false, "ApplyDescription", true)
end

-- Waits until a player's own character has everything on, or the rest of it is
-- overdue: when ApplyDescriptionFinished fires.
__rs_avatar_settled = function(h)
	while playing[h] and h.Parent do
		task.wait()
	end
end

-- With UseAvatarSettings the avatar rules follow the description.
local function apply_with_rules(self, d, reset, name)
	local R = __rs_avatar_rules
	local spec = if typeof(d) == "Instance" and d:IsA("HumanoidDescription") and not R.busy[self]
		then R.of_description("Humanoid::" .. name .. "()", d) else nil
	apply(self, d, reset, name)
	if spec then
		R.carry_out(self, spec)
	end
end
M.ApplyDescription = function(self, d, verification)
	apply_with_rules(self, d, false, "ApplyDescription")
end
M.ApplyDescriptionAsync = M.ApplyDescription
M.ApplyDescriptionReset = function(self, d, verification)
	apply_with_rules(self, d, true, "ApplyDescriptionReset")
end
M.ApplyDescriptionResetAsync = M.ApplyDescriptionReset

-- Humanoid:PlayAvatarEffectAsync and spawn-effect playback helper for
-- LoadCharacterWithHumanoidDescription.
local function is_valid_fx_root(inst)
	if inst == nil then return false end
	if inst.ClassName == "ParticleEmitter" then
		return #inst:GetChildren() == 0
	end
	if inst.ClassName == "Attachment" then
		local kids = inst:GetChildren()
		if #kids == 0 then return false end
		for _, c in kids do
			if c.ClassName ~= "ParticleEmitter" or #c:GetChildren() ~= 0 then
				return false
			end
		end
		return true
	end
	return false
end

local function extract_fx_roots(container)
	local out = {}
	if container == nil then return out end
	for _, top in container:GetChildren() do
		if is_valid_fx_root(top) then
			table.insert(out, top)
		elseif not top:IsA("ParticleEmitter") and not top:IsA("Attachment") then
			for _, child in top:GetChildren() do
				if is_valid_fx_root(child) then
					table.insert(out, child)
				end
			end
		end
	end
	return out
end

local function set_fx_enabled(inst, enabled)
	if inst == nil then return end
	if inst:IsA("ParticleEmitter") then
		inst.Enabled = enabled
	end
	for _, d in inst:GetDescendants() do
		if d:IsA("ParticleEmitter") then
			d.Enabled = enabled
		end
	end
end

local function clear_fx_on_hrp(hrp)
	if hrp == nil then return end
	for _, c in hrp:GetChildren() do
		if c:GetAttribute("RBX_spawnEffect") == true then
			c:Destroy()
		end
	end
end

local play_effect_gen = setmetatable({}, { __mode = "k" })
M.PlayAvatarEffectAsync = function(self, assetId)
	if typeof(assetId) ~= "number" or assetId <= 0 then
		error("Asset ID must be greater than 0", 0)
	end
	local char = self.Parent
	if char == nil then
		error("Humanoid must be parented to a character model", 0)
	end
	if not char:IsA("Model") then
		error("Humanoid parent must be a Model", 0)
	end
	local hrp = char:FindFirstChild("HumanoidRootPart")
	if hrp == nil or not hrp:IsA("BasePart") then
		error("Character model must have a HumanoidRootPart", 0)
	end
	if not self:IsDescendantOf(game) then
		error("Humanoid must be a descendant of DataModel", 0)
	end
	local gen = (play_effect_gen[self] or 0) + 1
	play_effect_gen[self] = gen
	local m, err = fetch(assetId, nil)
	if play_effect_gen[self] ~= gen or self.Parent == nil then
		if m then m:Destroy() end
		error("Superseded by a newer PlayAvatarEffectAsync call", 0)
	end
	if char.Parent == nil then
		if m then m:Destroy() end
		error("Character was destroyed during asset loading", 0)
	end
	if m == nil then
		if err and tostring(err) ~= "" then
			error("Failed to load avatar effect asset: " .. tostring(err), 0)
		end
		error("Failed to load avatar effect asset", 0)
	end
	local valid = extract_fx_roots(m)
	if #valid == 0 then
		m:Destroy()
		error("Avatar effect bundle contained no valid effect instances", 0)
	end
	local cur_hrp = char:FindFirstChild("HumanoidRootPart")
	if cur_hrp == nil or not cur_hrp:IsA("BasePart") then
		m:Destroy()
		error("Avatar effect bundle contained no valid effect instances", 0)
	end
	clear_fx_on_hrp(cur_hrp)
	local out = {}
	for _, inst in valid do
		inst:SetAttribute("RBX_spawnEffect", true)
		set_fx_enabled(inst, true)
		inst.Parent = cur_hrp
		table.insert(out, inst)
	end
	m:Destroy()
	return out
end

__rs_play_spawn_effect = function(player, char)
	if char == nil then return false end
	local hrp = char:FindFirstChild("HumanoidRootPart")
	if hrp == nil or not hrp:IsA("BasePart") then return false end
	local allowed = spawn_effects_enabled()
	if allowed then
		for _, c in char:GetChildren() do
			if c:IsA("ForceField") then
				allowed = false
				break
			end
		end
	end
	if not allowed then
		clear_fx_on_hrp(hrp)
		return false
	end
	local hum = char:FindFirstChildOfClass("Humanoid")
	local hd = hum and hum:FindFirstChildOfClass("HumanoidDescription")
	local has_fx = false
	if hd then
		for _, c in hd:GetChildren() do
			if c:IsA("AvatarEffectDescription") and c.AssetId > 0 then
				has_fx = true
				break
			end
		end
	end
	if not has_fx then
		return false
	end
	local debris = game:GetService("Debris")
	local played = false
	for _, c in hrp:GetChildren() do
		if c:GetAttribute("RBX_spawnEffect") == true then
			set_fx_enabled(c, true)
			task.delay(SPAWN_EFFECT_LIFETIME_S, function()
				if c.Parent ~= nil then
					set_fx_enabled(c, false)
				end
			end)
			debris:AddItem(c, SPAWN_EFFECT_LIFETIME_S + SPAWN_EFFECT_DESTROY_DELAY_S)
			played = true
		end
	end
	if played and player ~= nil then
		set_spawn_effect_played(player)
	end
	return played
end

local function applied_instance(kind)
	return function(self)
		local hd = self.Parent
		if hd == nil or not hd:IsA("HumanoidDescription") then
			error(kind .. " is not parented to a HumanoidDescription. Did you call ApplyDescription()?", 0)
		end
		if hd.Parent == nil or not hd.Parent:IsA("Humanoid") then
			if kind == "MakeupDescription" then
				error("MakeupDescription is not parented to a Humanoid. Did you call ApplyDescription()?", 0)
			end
			error("HumanoidDescription is not parented to a Humanoid. Did you call ApplyDescription()?", 0)
		end
		local inst = applied[self]
		if inst == nil or inst.Parent == nil then
			if kind == "MakeupDescription" then
				error("MakeupDescription's does not contain a MakeupDecal. Is this Makeup Descriptor parented correctly or did you ApplyDescription()?", 0)
			end
			error("Instance not found in the Humanoid. Check if you called ApplyDescription() on the server or client.", 0)
		end
		return inst
	end
end
M.GetAppliedInstance = function(self)
	if self:IsA("MakeupDescription") then
		return applied_instance("MakeupDescription")(self)
	end
	return applied_instance("AccessoryDescription")(self)
end

------------------------------------------------------------- wraps
-- WrapDeformer / WrapTarget / WrapTextureTransfer methods, with Studio's
-- precondition errors. The native helper uses the reference cage field
-- for the displayed mesh, point queries and fixed EditableMesh output.
-- Texture projection between mesh and cage
-- UV spaces copies the image when both meshes load (Roblox's body cages
-- share the render mesh's UV layout); see checks/parity/avatar.md.

local function has_content(c)
	if c == nil then
		return false
	end
	if type(c) == "string" then
		return c ~= ""
	end
	local ok, uri = pcall(function()
		return c.Uri
	end)
	if ok and type(uri) == "string" and uri ~= "" then
		return true
	end
	local ok2, obj = pcall(function()
		return c.Object
	end)
	return ok2 and obj ~= nil
end

local function wrap_sibling(self)
	local part = self.Parent
	if part == nil or not part:IsA("MeshPart") then
		return nil
	end
	return part:FindFirstChildOfClass("WrapTarget") or part:FindFirstChildOfClass("WrapLayer"), part
end

local function deformer_check(self, name)
	local target = wrap_sibling(self)
	if target == nil then
		error("WrapDeformer:" .. name .. "(): WrapDeformer has no WrapTarget. Must be parented to a MeshPart with a WrapTarget or WrapLayer.", 0)
	end
	if not has_content(self.CageMeshContent) then
		error("WrapDeformer:" .. name .. "(): WrapDeformer has no cage mesh set.", 0)
	end
	return target
end

local show_deformed

local function is_editable_mesh(obj)
	if obj == nil then
		return false
	end
	local t = typeof(obj)
	return (t == "Object" or t == "Instance") and obj:IsA("EditableMesh")
end

M.SetCageMeshContent = function(self, content, origin)
	if content == nil then
		error("Argument 1 missing or nil", 0)
	end
	self.CageMeshContent = content
	if origin ~= nil then
		self.CageOrigin = origin
	end
	if wrap_bind then
		local ok, obj = pcall(function()
			return content.Object
		end)
		if ok and is_editable_mesh(obj) then
			wrap_bind(self, obj)
		else
			wrap_bind(self, nil)
		end
	end
	show_deformed(self)
end

-- Pass Content directly. Reading cages and drawing the deformed mesh
-- must not consume a script's EditableMesh budget.
local function deform(self, name, destination)
	local target = deformer_check(self, name)
	if name == "CreateEditableMeshAsync" and not self:IsDescendantOf(game) then
		error("WrapDeformer:CreateEditableMeshAsync(): WrapDeformer must be a child of the DataModel", 0)
	end
	local ok, result = pcall(wrap_deform, target.CageMeshContent, self.CageMeshContent,
		self.Parent.MeshContent, target.CageOrigin.Position, destination)
	if not ok then
		local message = tostring(result)
		error("WrapDeformer:" .. name .. "(): " .. (message:match("^runtime error: ([^\n]+)") or message), 0)
	end
	return result
end

show_deformed = function(self)
	local part = self.Parent
	if part and part:IsA("MeshPart") and wrap_sibling(self) then
		pcall(deform, self, "SetCageMeshContent", part)
	end
end

M.CreateEditableMeshAsync = function(self)
	return deform(self, "CreateEditableMeshAsync", nil)
end

M.GetDeformedCFrameAsync = function(self, cf)
	if cf == nil then
		error("Argument 1 missing or nil", 0)
	end
	if typeof(cf) ~= "CFrame" then
		error("Unable to cast " .. typeof(cf) .. " to CoordinateFrame", 0)
	end
	local q = deform(self, "GetDeformedCFrameAsync", cf.Position)
	return CFrame.new(q) * cf.Rotation
end

M.CreateTextureInCageSpaceAsync = function(self, texture, options)
	if texture == nil then
		error("Argument 1 missing or nil", 0)
	end
	return wrap_cage(self, texture, options)
end

M.CreateTextureInTargetSpaceAsync = function(self, texture, transfer)
	if texture == nil then
		error("Argument 1 missing or nil", 0)
	end
	if transfer == nil then
		error("Argument 2 missing or nil", 0)
	end
	return wrap_target(self, texture, transfer)
end

M.PrepareProjectionMeshDataAsync = function(self)
	local err = wrap_prepare(self)
	if err then
		error("PrepareProjectionMeshDataAsync: " .. err, 0)
	end
end

return show_deformed, rescale

