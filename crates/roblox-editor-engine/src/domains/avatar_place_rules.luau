-- AvatarRules on a character: Humanoid:ApplyAvatarRulesAsync,
-- Player:LoadCharacterWithAvatarRulesAsync, HumanoidDescription.UseAvatarSettings
-- and the place's own Avatar Settings at a spawn. Roblox's reference pages of
-- the classes and DevForum 5022403 (the single collider's rules); what neither
-- says is an estimate, listed in docs/MECHANICS.md "Avatar rules".
-- (game_avatar.rs decides at a spawn whether the player's packs are put on,
-- and carries out what older files and the published game say.)

local place_tree, server_made, set_collision, own_clip = ...
local M = { busy = {} } -- (Humanoids whose description the rules are changing)

local ID = "int64"
local function overrides(suffix, ...)
	local t = {}
	for _, n in { ... } do
		t[n .. suffix] = { ID, -1 }
	end
	return t
end
local function with(t, more)
	for k, v in more do
		t[k] = v
	end
	return t
end
local RANGE, V3, BOOL = "NumberRange", "Vector3", "boolean"

-- Category → property → { type or enum, default }.
local SCHEMA = {
	AvatarBodyRules = with(overrides("Override", "Head", "Torso", "LeftArm", "RightArm", "LeftLeg", "RightLeg"), {
		AvatarType = { Enum.GameAvatarType, Enum.GameAvatarType.R15 },
		BuildMode = { Enum.AvatarSettingsBuildMode, Enum.AvatarSettingsBuildMode.PlayerChoice },
		ScaleMode = { Enum.AvatarSettingsScaleMode, Enum.AvatarSettingsScaleMode.PlayerChoice },
		CustomBuildBodyType = { RANGE, NumberRange.new(0, 1) },
		CustomBuildHead = { RANGE, NumberRange.new(0.95, 1) },
		CustomBuildHeight = { RANGE, NumberRange.new(0.9, 1.05) },
		CustomBuildProportions = { RANGE, NumberRange.new(0, 1) },
		CustomBuildWidth = { RANGE, NumberRange.new(0.7, 1) },
		CustomWorldHeight = { RANGE, NumberRange.new(5.5, 5.5) },
	}),
	AvatarCollisionRules = {
		BodyPartsCollidableOnDeath = { BOOL, true },
		CollisionMode = { Enum.AvatarSettingsCollisionMode, Enum.AvatarSettingsCollisionMode.Default },
		HitboxSize = { V3, Vector3.new(2, 5.5, 1) },
		SingleColliderSize = { V3, Vector3.new(2, 3, 1) },
		TouchAndQueryDetectionMode = {
			Enum.AvatarSettingsTouchAndQueryDetectionMode,
			Enum.AvatarSettingsTouchAndQueryDetectionMode.UseParts,
		},
	},
	AvatarAccessoryRules = with(
		overrides("AccessoryOverride", "Back", "Face", "Front", "Hair", "Head", "Neck", "Shoulder", "Waist"),
		{
			AccessoryMode = { Enum.AvatarSettingsAccessoryMode, Enum.AvatarSettingsAccessoryMode.PlayerChoice },
			EnableEmissives = { BOOL, true },
			EnableSound = { BOOL, true },
			EnableSpawnEffects = { BOOL, true },
			EnableVFX = { BOOL, true },
			LimitBounds = { V3, Vector3.zero },
			LimitMethod = { Enum.AvatarSettingsAccessoryLimitMethod, Enum.AvatarSettingsAccessoryLimitMethod.Remove },
		}
	),
	AvatarClothingRules = with(
		with(
			overrides("AccessoryOverride", "DressSkirt", "Jacket", "LeftShoe", "Pants", "RightShoe", "Shirt", "Shorts", "Sweater", "TShirt"),
			overrides("Override", "ClassicPants", "ClassicShirt", "ClassicTShirt")
		),
		{
			ClothingMode = { Enum.AvatarSettingsClothingMode, Enum.AvatarSettingsClothingMode.PlayerChoice },
			LimitBounds = { V3, Vector3.zero },
		}
	),
	AvatarAnimationRules = with(
		overrides("AnimationOverride", "Climb", "Fall", "IdleAlt", "Idle", "Jump", "Mood", "Run", "Swim", "SwimIdle", "Walk"),
		{ AnimationPacksMode = { Enum.AvatarSettingsAnimationPacksMode, Enum.AvatarSettingsAnimationPacksMode.PlayerChoice } }
	),
}

local function defaults()
	local spec = {}
	for class, props in SCHEMA do
		local t = {}
		for k, p in props do
			t[k] = p[2]
		end
		spec[class] = t
	end
	return spec
end

-- A table's value as the property's, or nil.
local function value_of(p, v)
	local ty = p[1]
	if typeof(ty) == "Enum" then
		if typeof(v) == "EnumItem" then
			return if v.EnumType == ty then v else nil
		end
		for _, item in ty:GetEnumItems() do
			if v == item.Name or v == item.Value then
				return item
			end
		end
		return nil
	elseif ty == ID then
		return if type(v) == "number" and v % 1 == 0 then v else nil
	end
	return if typeof(v) == ty then v else nil
end

-- (method, an AvatarRules or a table of one) → the settings of every category,
-- the ones it leaves out at their defaults, and which ones it has.
local function read(method, rules)
	local spec, has, problems = defaults(), {}, {}
	local function bad(...)
		table.insert(problems, string.format(...))
	end
	if type(rules) == "table" then
		for k in rules do
			if k ~= "AvatarRules" then
				bad("unknown key '%s', expected 'AvatarRules'", tostring(k))
			end
		end
		local tree = rules.AvatarRules
		if type(tree) ~= "table" then
			bad("'AvatarRules' must be a table")
			tree = {}
		end
		for class, props in tree do
			local known = SCHEMA[class]
			if known == nil then
				bad("'%s' is not a category of AvatarRules", tostring(class))
			elseif type(props) ~= "table" then
				bad("'%s' must be a table", class)
			else
				has[class] = true
				for k, v in props do
					local p = known[k]
					local got = p and value_of(p, v)
					if p == nil then
						bad("'%s' is not a property of %s", tostring(k), class)
					elseif got == nil then
						bad("%s.%s: %s expected, got %s", class, k, tostring(p[1]), typeof(v))
					else
						spec[class][k] = got
					end
				end
			end
		end
	elseif typeof(rules) ~= "Instance" then
		error("Unable to cast value to Object", 0)
	elseif not rules:IsA("AvatarRules") then
		error("Argument 1 is invalid: expected 'AvatarRules' instance type", 0)
	else
		for _, c in rules:GetChildren() do
			local class = c.ClassName
			if SCHEMA[class] == nil then
				bad("%s '%s' is not a category of AvatarRules", class, c.Name)
			elseif has[class] then
				bad("more than one %s", class)
			else
				has[class] = true
				for _, x in c:GetChildren() do
					bad("%s accepts no children, it has '%s'", class, x.Name)
				end
				for k in SCHEMA[class] do
					spec[class][k] = c[k]
				end
			end
		end
	end
	if #problems == 0 and next(has) == nil then
		bad("AvatarRules carries no sub-rules children, so it would apply nothing")
	end
	if #problems > 0 then
		error(string.format("%s got invalid avatarRules: %s", method, table.concat(problems, "; ")), 0)
	end
	return spec, has
end

-- The place's own Avatar Settings, or nil. A place saved before -1 meant
-- "not overridden" has 0 in every override: those are not overrides (estimate).
local function of_place()
	local tree = place_tree()
	if tree == nil then
		return nil
	end
	local spec, any = defaults(), false
	for _, c in tree:GetChildren() do
		local props = SCHEMA[c.ClassName]
		if props then
			any = true
			local t, old = spec[c.ClassName], true
			for k, p in props do
				t[k] = c[k]
				if p[1] == ID and t[k] < 0 then
					old = false
				end
			end
			if old then
				for k, p in props do
					if p[1] == ID and t[k] == 0 then
						t[k] = -1
					end
				end
			end
		end
	end
	spec.of_place = true
	return if any then spec else nil
end

------------------------------------------------------------------- body
local PARTS = { "Head", "Torso", "LeftArm", "RightArm", "LeftLeg", "RightLeg" }
local CLASSIC = { ClassicPants = "Pants", ClassicShirt = "Shirt", ClassicTShirt = "GraphicTShirt" }
-- Rule prefix → Enum.AccessoryType name.
local RIGID = { Back = "Back", Face = "Face", Front = "Front", Hair = "Hair", Head = "Hat", Neck = "Neck", Shoulder = "Shoulder", Waist = "Waist" }
local LAYERED = { DressSkirt = "DressSkirt", Jacket = "Jacket", LeftShoe = "LeftShoe", Pants = "Pants", RightShoe = "RightShoe",
	Shirt = "Shirt", Shorts = "Shorts", Sweater = "Sweater", TShirt = "TShirt" }
-- An R15 body's height at HeightScale 1 (Studio 0.746: a 5.5-stud range gives
-- the scale 1.0078301).
local BASE_HEIGHT = 5.5 / 1.0078301429748535
local SCALES = { "HeightScale", "WidthScale", "DepthScale", "HeadScale" }

local function fmt8(x)
	return (string.format("%.8g", x))
end

-- The rules a description carries out: overrides, build limits, height.
-- A width, height or head bound of CustomBuild: ignored at 0 and below, else
-- within [0.01, 512] (Roblox's version 750 notes; the words are ours).
local function bound(name, v, none)
	if v <= 0 then
		warn(string.format("Avatar rules ignore the %s bound %g: it must be above 0", name, v))
		return none
	end
	local c = math.clamp(v, 0.01, 512)
	if c ~= v then
		warn(string.format("Avatar rules limit the %s bound %g to %g", name, v, c))
	end
	return c
end

-- `own`: a player's own character, which waits for no file.
local function apply_to_description(h, spec, r15, own)
	local d = h:GetAppliedDescription()
	local changed = false
	local function put(k, v)
		if d[k] ~= v then
			d[k] = v
			changed = true
		end
	end
	local body, clothes = spec.AvatarBodyRules, spec.AvatarClothingRules
	for _, n in PARTS do
		local id = body[n .. "Override"]
		if id >= 0 then
			put(n, id)
		end
	end
	for rule, k in CLASSIC do
		local id = clothes[rule .. "Override"]
		if id >= 0 then
			put(k, id)
		end
	end
	if r15 then
		local slots = {}
		for _, set in { { RIGID, spec.AvatarAccessoryRules, false }, { LAYERED, clothes, true } } do
			for rule, slot in set[1] do
				local id = set[2][rule .. "AccessoryOverride"]
				if id >= 0 then
					slots[slot .. (if set[3] then "L" else "R")] = { id, Enum.AccessoryType[slot], set[3] }
				end
			end
		end
		if next(slots) then
			local kept = {}
			for _, a in d:GetAccessories(true) do
				if slots[a.AccessoryType.Name .. (if a.IsLayered then "L" else "R")] == nil then
					table.insert(kept, a)
				end
			end
			for _, s in slots do
				if s[1] > 0 then
					table.insert(kept, { AssetId = s[1], AccessoryType = s[2], IsLayered = s[3], Order = if s[3] then 1 else nil })
				end
			end
			d:SetAccessories(kept, true)
			changed = true
		end
		if body.BuildMode == Enum.AvatarSettingsBuildMode.CustomBuild then
			for _, f in {
				{ "BodyWidthScale", "WidthScale", body.CustomBuildWidth, true },
				{ "BodyHeightScale", "HeightScale", body.CustomBuildHeight, true },
				{ "HeadScale", "HeadScale", body.CustomBuildHead, true },
				{ "BodyTypeScale", "BodyTypeScale", body.CustomBuildBodyType },
				{ "BodyProportionScale", "ProportionScale", body.CustomBuildProportions },
			} do
				local v = d[f[2]]
				local least, most = f[3].Min, f[3].Max
				if f[4] then
					least, most = bound(f[1], least, -math.huge), bound(f[1], most, math.huge)
				end
				local c = math.clamp(v, least, most)
				if c ~= v then
					warn(string.format("Avatar rules clamped %s from %s to %s (allowed range [%g, %g])", f[1], fmt8(v), fmt8(c), least, most))
					put(f[2], c)
				end
			end
		end
		if body.ScaleMode == Enum.AvatarSettingsScaleMode.CustomScale then
			local height = BASE_HEIGHT * d.HeightScale
			local by = math.clamp(height, body.CustomWorldHeight.Min, body.CustomWorldHeight.Max) / height
			if by ~= 1 then
				for _, k in SCALES do
					put(k, d[k] * by)
				end
			end
		end
	end
	if changed then
		M.busy[h] = true
		local ok, err = pcall(if own then __rs_avatar_dress else h.ApplyDescription, h, d)
		M.busy[h] = nil
		if not ok then
			error(err, 0)
		end
	end
end

-------------------------------------------------------------- collision
local LIMBS = { Head = true, UpperTorso = true, LowerTorso = true, HumanoidRootPart = true }
for _, side in { "Left", "Right" } do
	for _, n in { "UpperArm", "LowerArm", "Hand", "UpperLeg", "LowerLeg", "Foot" } do
		LIMBS[side .. n] = true
	end
end
-- Humanoid → { model, collider, weld, dead, was = part → its own values }
-- (`step` drops the ones that left).
local single = {}
local KEPT = { "CanCollide", "CanTouch", "CanQuery", "Massless", "Size" }

local function box(name, model, root, size, y)
	local p = Instance.new("Part")
	p.Name, p.Transparency, p.Massless, p.CanCollide = name, 1, true, false
	p.Size = size
	p.CFrame = root.CFrame * CFrame.new(0, y, 0)
	local w = Instance.new("Weld")
	w.Part0, w.Part1 = p, root
	w.C1 = CFrame.new(0, y, 0)
	w.Parent = p
	p.Parent = model
	return p, w
end

-- Where each part is in the root's frame while no animation plays: a file can
-- join a character that runs.
local function standing(model, root)
	local links = {}
	local function link(p, q, by)
		links[p] = links[p] or {}
		table.insert(links[p], { q, by })
	end
	for _, j in model:GetDescendants() do
		local p, q, c0, c1
		if j:IsA("JointInstance") then
			p, q, c0, c1 = j.Part0, j.Part1, j.C0, j.C1
		elseif j:IsA("AnimationConstraint") and j.Attachment0 and j.Attachment1 then
			p, q, c0, c1 = j.Attachment0.Parent, j.Attachment1.Parent, j.Attachment0.CFrame, j.Attachment1.CFrame
		end
		if p and q then
			link(p, q, c0 * c1:Inverse())
			link(q, p, c1 * c0:Inverse())
		end
	end
	local at, queue = { [root] = CFrame.new() }, { root }
	while #queue > 0 do
		local p = table.remove(queue)
		for _, l in links[p] or {} do
			if at[l[1]] == nil then
				at[l[1]] = at[p] * l[2]
				table.insert(queue, l[1])
			end
		end
	end
	return function(p)
		return at[p] or root.CFrame:ToObjectSpace(p.CFrame)
	end
end

-- The parts' box in the root's frame: lowest and highest corner.
local function bounds(where, parts)
	local lo, hi = Vector3.one * math.huge, Vector3.one * -math.huge
	for _, p in parts do
		local at = where(p)
		local s = p.Size / 2
		local r, u, b = at.XVector * s.X, at.YVector * s.Y, at.ZVector * s.Z
		local half = r:Abs() + u:Abs() + b:Abs()
		lo, hi = lo:Min(at.Position - half), hi:Max(at.Position + half)
	end
	return lo, hi
end

local function body_parts(model)
	local out = {}
	for _, p in model:GetChildren() do
		if p:IsA("BasePart") and LIMBS[p.Name] and p.Name ~= "HumanoidRootPart" then
			table.insert(out, p)
		end
	end
	return out
end

-- The tool in the hand counts as the character: it stops colliding, and
-- touches and queries find it only while they find the body's parts.
local function let_tool(s)
	for p, was in s.tool_was or {} do
		for k, v in was do
			-- (a script's own choice since stays)
			if not p[k] then
				p[k] = v
			end
		end
	end
	s.tool, s.tool_was = nil, nil
end

local function hold_tool(s)
	local tool = s.model:FindFirstChildOfClass("Tool")
	if tool == s.tool then
		return
	end
	let_tool(s)
	if tool == nil then
		return
	end
	s.tool, s.tool_was = tool, {}
	for _, p in tool:GetDescendants() do
		if p:IsA("BasePart") then
			local was = {}
			for _, k in if s.by_parts then { "CanCollide" } else { "CanCollide", "CanTouch", "CanQuery" } do
				was[k] = p[k]
				p[k] = false
			end
			s.tool_was[p] = was
		end
	end
end

local function drop_single(h)
	local s = single[h]
	single[h] = nil
	if s == nil then
		return
	end
	let_tool(s)
	for p, was in s.was do
		for _, k in KEPT do
			if was[k] ~= nil then
				p[k] = was[k]
			end
		end
	end
	if s.hip then
		h.HipHeight = s.hip
	end
end

-- The single collider stands for this part of the character too.
local function cover(s, p, limb)
	local was = { CanTouch = p.CanTouch, CanQuery = p.CanQuery }
	if limb then
		was.CanCollide, was.Massless = p.CanCollide, p.Massless
		p.CanCollide, p.Massless = false, p ~= s.root
	end
	if p == s.root then
		was.Size = p.Size
	end
	s.was[p] = was
	local hit = s.by_parts and p ~= s.root
	p.CanTouch, p.CanQuery = hit, hit
end

-- `fresh`: the limbs that came after the rules were carried out. Without a
-- single collider only those get the rules' values, the others may have a
-- script's own by now.
local function apply_collision(h, model, root, rules, fresh)
	drop_single(h)
	for _, n in { "CollisionPart", "HitboxPart" } do
		local p = model:FindFirstChild(n)
		if p then
			p:Destroy()
		end
	end
	local on = rules.CollisionMode == Enum.AvatarSettingsCollisionMode.SingleCollider
	-- Humanoid.UsesAvatarCollider / GetCanCollideOnDeath read these (anim.rs).
	set_collision(h, on, rules.BodyPartsCollidableOnDeath)
	if not on then
		-- R15's own collision; Legacy the classic one (the head too).
		local head = rules.CollisionMode == Enum.AvatarSettingsCollisionMode.Legacy
		for _, p in model:GetChildren() do
			if p:IsA("BasePart") and LIMBS[p.Name] and (fresh == nil or fresh[p]) then
				p.CanCollide = p.Name == "HumanoidRootPart" or p.Name == "UpperTorso" or p.Name == "LowerTorso" or (head and p.Name == "Head")
				p.CanTouch, p.CanQuery, p.Massless = true, true, false
			end
		end
		return
	end
	local detect = rules.TouchAndQueryDetectionMode
	local by_parts = detect == Enum.AvatarSettingsTouchAndQueryDetectionMode.UseParts
	local lo, hi = bounds(standing(model, root), body_parts(model))
	if hi.Y < lo.Y then
		lo, hi = -root.Size / 2, root.Size / 2
	end
	-- Its top is the body's; a taller one stands on the floor instead.
	local floor = -(h.HipHeight + root.Size.Y / 2)
	local size = rules.SingleColliderSize
	local y = if size.Y > hi.Y - floor then floor + size.Y / 2 else hi.Y - size.Y / 2
	local s = { model = model, root = root, was = {}, dead = h.Health <= 0, hip = h.HipHeight, by_parts = by_parts }
	for _, p in model:GetDescendants() do
		local limb = p.Parent == model and LIMBS[p.Name]
		if p:IsA("BasePart") and (limb or p.Parent:IsA("Accoutrement")) then
			cover(s, p, limb)
		end
	end
	-- The root takes its size from the collider, two thirds of its height, so
	-- every avatar has the same mass; the character stands where it stood.
	root.Size = Vector3.new(size.X, size.Y * 2 / 3, size.Z)
	h.HipHeight = -floor - root.Size.Y / 2
	local part, weld = box("CollisionPart", model, root, size, y)
	part.CanCollide = true
	local own = detect == Enum.AvatarSettingsTouchAndQueryDetectionMode.UseCollider
	part.CanTouch, part.CanQuery = own, own
	if detect == Enum.AvatarSettingsTouchAndQueryDetectionMode.UseHitbox and not s.dead then
		-- (it stands on the floor, as the collider does when it is that tall)
		s.hitbox = box("HitboxPart", model, root, rules.HitboxSize, floor + rules.HitboxSize.Y / 2)
	end
	s.collider, s.weld = part, weld
	s.on_death = rules.BodyPartsCollidableOnDeath
	hold_tool(s)
	single[h] = s
end

local function holds(s)
	local w, a, b = s.weld, s.collider, s.root
	if w.Parent == nil or not w:IsDescendantOf(s.model) then
		return false
	end
	return (w.Part0 == a and w.Part1 == b) or (w.Part0 == b and w.Part1 == a)
end

local function keep_limbs(h, s)
	for p in s.was do
		if p.Parent == s.model then
			local want = s.dead and s.on_death and p ~= s.root
			if p.CanCollide ~= want then
				p.CanCollide = want
			end
		end
	end
end

-- Each physics step: the limbs stay as the rules have them, and a character
-- whose collider's weld went dies. Nothing while its states don't run.
function M.step()
	for h, s in single do
		if h.Parent ~= s.model then
			let_tool(s)
			single[h] = nil
		elseif not s.model:IsDescendantOf(workspace) then
			continue
		elseif h.EvaluateStateMachine then
			keep_limbs(h, s)
			hold_tool(s)
			if not s.dead and not holds(s) then
				h.Health = 0
			end
		end
	end
	return next(single) ~= nil
end

-- Before the handlers of Died.
function M.died(h)
	local s = single[h]
	if s == nil or s.dead then
		return
	end
	s.dead = true
	if s.hitbox then
		s.hitbox:Destroy()
		s.hitbox = nil
	end
	keep_limbs(h, s)
end

----------------------------------------------- accessories and clothing
local EFFECTS = { "ParticleEmitter", "Sparkles", "Light", "Smoke", "Trail", "Fire" }

local function outside(lo, hi, a, b)
	return a.X < lo.X or a.Y < lo.Y or a.Z < lo.Z or b.X > hi.X or b.Y > hi.Y or b.Z > hi.Z
end

-- Shrinks an accessory toward the point it is attached at until it is within
-- lo..hi, or answers false.
local function shrink(where, handle, lo, hi, a, b)
	local weld = handle:FindFirstChild("AccessoryWeld")
	local body = weld and weld:IsA("JointInstance") and weld.Part1
	if not body then
		return false
	end
	local at = where(body) * weld.C1.Position
	if outside(lo, hi, at, at) then
		return false
	end
	local by = 1
	for _, k in { "X", "Y", "Z" } do
		if b[k] > hi[k] then
			by = math.min(by, (hi[k] - at[k]) / (b[k] - at[k]))
		end
		if a[k] < lo[k] then
			by = math.min(by, (at[k] - lo[k]) / (at[k] - a[k]))
		end
	end
	local size = handle.Size * by
	if by < 0.05 or math.min(size.X, size.Y, size.Z) < 0.01 then
		return false
	end
	handle.Size = size
	for _, c in handle:GetChildren() do
		if c:IsA("Attachment") then
			c.CFrame = CFrame.new(c.CFrame.Position * by) * c.CFrame.Rotation
		elseif c:IsA("DataModelMesh") then
			c.Scale *= by
			c.Offset *= by
		end
	end
	weld.C0 = CFrame.new(weld.C0.Position * by) * weld.C0.Rotation
	return true
end

-- Layered clothing kept from view: handle → its own Transparency.
local hidden = {}

-- `altered` gets the description's accessories that the rules took off or shrank:
-- asset id → "gone" or "small". `only`: the accessories to look at.
local function apply_accessories(model, root, rules, clothes, altered, only)
	for handle in hidden do
		if handle.Parent == nil then
			hidden[handle] = nil
		end
	end
	local where = standing(model, root)
	local lo, hi = bounds(where, body_parts(model))
	local function limits(by)
		local pad = (hi - lo) * by / 100
		return lo - pad, hi + pad
	end
	for _, acc in model:GetChildren() do
		local handle = acc:IsA("Accoutrement") and acc:FindFirstChild("Handle")
		if not (handle and handle:IsA("BasePart")) or (only and not only[acc]) then
			continue
		end
		local id = acc:GetAttribute("RobloxEditorAssetId")
		if hidden[handle] then
			handle.Transparency, hidden[handle] = hidden[handle], nil
		end
		for _, x in acc:GetDescendants() do
			local gone = not rules.EnableSound and (x:IsA("Sound") or x.ClassName == "Script" or x.ClassName == "LocalScript")
			if not rules.EnableVFX and not gone then
				for _, class in EFFECTS do
					gone = gone or x:IsA(class)
				end
			end
			if gone then
				x:Destroy()
			end
		end
		local a, b = bounds(where, { handle })
		if handle:FindFirstChildOfClass("WrapLayer") then
			if clothes.ClothingMode == Enum.AvatarSettingsClothingMode.CustomLimit then
				local l, u = limits(clothes.LimitBounds)
				if outside(l, u, a, b) then
					hidden[handle] = handle.Transparency
					handle.Transparency = 1
				end
			end
		elseif rules.AccessoryMode == Enum.AvatarSettingsAccessoryMode.CustomLimit then
			local l, u = limits(rules.LimitBounds)
			if outside(l, u, a, b) then
				local small = rules.LimitMethod == Enum.AvatarSettingsAccessoryLimitMethod.Scale and shrink(where, handle, l, u, a, b)
				if id then
					altered[id] = if small then "small" else "gone"
				end
				if not small then
					acc:Destroy()
				end
			end
		end
	end
	if not rules.EnableEmissives then
		for _, x in model:GetDescendants() do
			if x:IsA("SurfaceAppearance") then
				x.EmissiveStrength = 0
			end
		end
	end
end

-------------------------------------------------------------- animation
-- Rule prefix → the Animate slot and which of its Animations.
local MOTIONS = { Idle = { "idle", 1 }, IdleAlt = { "idle", 2 }, Walk = { "walk" }, Run = { "run" }, Jump = { "jump" },
	Fall = { "fall" }, Climb = { "climb" }, Swim = { "swim" }, SwimIdle = { "swimidle" }, Mood = { "mood" } }
-- The standard R15 clips (default_scripts.rs built_in_animate).
local STANDARD = { Idle = 507766388, IdleAlt = 507766666, Walk = 913402848, Run = 913376220, Jump = 507765000, Fall = 507767968,
	Climb = 507765644, Swim = 913384386, SwimIdle = 913389285, Mood = 14366558676 }
-- Animation → { own = the id it had without rules, put = the one they wrote }
local clips = {}
local said_r6 = false

local function apply_animation(model, rules, of_place)
	local Mode = Enum.AvatarSettingsAnimationPacksMode
	local mode = rules.AnimationPacksMode
	local custom = false
	for rule in MOTIONS do
		custom = custom or rules[rule .. "AnimationOverride"] > 0
	end
	-- (read only for scripts)
	__rs_set_raw(game:GetService("StarterPlayer"), "AllowCustomAnimations", mode ~= Mode.StandardR15 or (of_place == true and custom))
	if mode == Mode.StandardR6 and not said_r6 then
		said_r6 = true
		warn("Avatar rules: Roblox does not publish the ids of the R6-style animations, the standard R15 ones play instead")
	end
	for x in clips do
		if x.Parent == nil then
			clips[x] = nil
		end
	end
	local animate = model:FindFirstChild("Animate")
	if animate == nil then
		return
	end
	for rule, at in MOTIONS do
		local slot = animate:FindFirstChild(at[1])
		local id = rules[rule .. "AnimationOverride"]
		local n = 0
		for _, x in if slot then slot:GetChildren() else {} do
			if not x:IsA("Animation") then
				continue
			end
			n += 1
			if at[2] and at[2] ~= n then
				continue
			end
			local c = clips[x]
			local now = x.AnimationId
			local want
			if id > 0 then
				want = "rbxassetid://" .. id
			elseif id == 0 or mode ~= Mode.PlayerChoice then
				want = "http://www.roblox.com/asset/?id=" .. STANDARD[rule]
			else
				want = if c and c.put == now then c.own else now
				-- (a spawn without the player's packs left the standard clips)
				if tonumber(string.match(want, "(%d+)$")) == STANDARD[rule] then
					want = own_clip(model, at[1], n) or want
				end
			end
			if want ~= now then
				clips[x] = { own = if c and c.put == now then c.own else now, put = want }
				x.AnimationId = want
			end
		end
	end
end

------------------------------------------------------------------ apply
-- Humanoid → what was carried out on it: { spec, desc, altered }. The files of
-- that description that come later follow it (avatar_apply.luau, `join`).
local carried = setmetatable({}, { __mode = "k" })

local function carry_out(h, spec, has, own)
	local model = h.Parent
	local r15 = h.RigType == Enum.HumanoidRigType.R15
	local root = model and model:FindFirstChild("HumanoidRootPart")
	if r15 and root == nil then
		error("Humanoid::ApplyAvatarRulesAsync() Humanoid has no HumanoidRootPart", 0)
	end
	if has and has.AvatarBodyRules then
		local want = spec.AvatarBodyRules.AvatarType
		if want ~= Enum.GameAvatarType.PlayerChoice and want.Name ~= h.RigType.Name then
			warn(string.format("Avatar rules: AvatarType %s is ignored, the character's rig is %s", want.Name, h.RigType.Name))
		end
	end
	if root then
		-- (the sizes the rules measure are the body's own)
		drop_single(h)
		apply_to_description(h, spec, r15, own)
	end
	if r15 and h.Parent == model and root.Parent == model then
		local altered = {}
		carried[h] = { spec = spec, desc = h:FindFirstChildOfClass("HumanoidDescription"), altered = altered }
		apply_accessories(model, root, spec.AvatarAccessoryRules, spec.AvatarClothingRules, altered)
		apply_collision(h, model, root, spec.AvatarCollisionRules)
		apply_animation(model, spec.AvatarAnimationRules, spec.of_place)
	end
end

-- Before files of `desc` join the character. → the asset ids to put on again:
-- what the rules took off or shrank by the limbs that are swapped now.
function M.joining(h, desc, limbs)
	local c = carried[h]
	if c == nil or c.desc ~= desc or not limbs then
		return {}
	end
	drop_single(h)
	local again = {}
	for id, how in c.altered do
		if how == "gone" then
			again[id] = true
		end
	end
	for _, acc in h.Parent:GetChildren() do
		local id = acc:IsA("Accoutrement") and acc:GetAttribute("RobloxEditorAssetId")
		if id and c.altered[id] == "small" then
			again[id] = true
			acc:Destroy()
		end
	end
	table.clear(c.altered)
	return again
end

-- After they joined: `here` has their asset ids, `fresh` the new limbs.
function M.joined(h, desc, here, limbs, fresh, clips)
	local c, model = carried[h], h.Parent
	local root = model and model:FindFirstChild("HumanoidRootPart")
	if c == nil or c.desc ~= desc or root == nil then
		return
	end
	local spec, only = c.spec, {}
	for _, acc in model:GetChildren() do
		local id = acc:IsA("Accoutrement") and acc:GetAttribute("RobloxEditorAssetId")
		if id and (limbs or here[id]) then
			only[acc] = true
		end
	end
	if next(only) then
		apply_accessories(model, root, spec.AvatarAccessoryRules, spec.AvatarClothingRules, c.altered, only)
	end
	if limbs then
		apply_collision(h, model, root, spec.AvatarCollisionRules, fresh)
	elseif single[h] then
		for acc in only do
			for _, p in acc:GetDescendants() do
				if p:IsA("BasePart") and single[h].was[p] == nil then
					cover(single[h], p, false)
				end
			end
		end
	end
	if clips then
		apply_animation(model, spec.AvatarAnimationRules, spec.of_place)
	end
end

function M.apply(h, rules)
	if not h:IsDescendantOf(game) then
		error("AvatarSettings service not found", 0)
	end
	local spec, has
	if rules == nil then
		spec = of_place() or defaults()
	else
		spec, has = read("Humanoid::ApplyAvatarRulesAsync()", rules)
	end
	if server_made(h) then
		error("Humanoid::ApplyAvatarRulesAsync() on a server-created Humanoid can only be called on the server", 0)
	end
	carry_out(h, spec, has)
end

-- What a description with UseAvatarSettings brings: checked before anything
-- is applied. → the settings, or nil (nothing to apply).
function M.of_description(method, d)
	if not d.UseAvatarSettings then
		return nil
	end
	local tree
	for _, c in d:GetChildren() do
		if c:IsA("AvatarRules") then
			if tree then
				error(method .. " HumanoidDescription has more than one AvatarRules child", 0)
			end
			tree = c
		end
	end
	if tree then
		return (read(method, tree))
	end
	return of_place()
end

-- A spawn: `given` in place of the place's settings.
function M.spawned(h, given)
	local spec = given or of_place()
	if spec then
		carry_out(h, spec, nil, true)
	end
end

M.read = read
M.carry_out = carry_out
__rs_avatar_rules = M
return M
