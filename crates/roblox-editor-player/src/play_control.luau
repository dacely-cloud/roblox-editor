-- Reads the running game for an outside caller and turns one request ("move to the
-- shop") into the keys and clicks a person would use. It runs as an ordinary client
-- script and changes nothing in the game itself: every act is a coroutine that yields
-- the input to hold for the next frame, and the player feeds that through its keyboard
-- and pointer. play_control.rs loads this once per client and calls the functions.
local prefix = ...

local Players = game:GetService("Players")
local HttpService = game:GetService("HttpService")
local GuiService = game:GetService("GuiService")
local PathfindingService = game:GetService("PathfindingService")
local player = Players.LocalPlayer
-- Asked before the player joined. The next question loads this again.
if not player then error("The player has not joined yet.") end

local MAX_ITEMS = 80
local MAX_VISITED = 6000
local FULL_CIRCLE = 2 * math.pi

---------------------------------------------------------------- names and refs

-- Strong on purpose: a caller may use a ref long after the observation that gave it.
local refs, byRef = {}, {}
local count = 0

local function refOf(thing)
	local ref = refs[thing]
	if not ref then
		count += 1
		ref = prefix .. "-" .. count
		refs[thing] = ref
		byRef[ref] = thing
	end
	return ref
end

local function forgetRemoved()
	for thing, ref in refs do
		if not thing:IsDescendantOf(game) then refs[thing], byRef[ref] = nil, nil end
	end
end

local function clean(text, limit)
	text = string.gsub(tostring(text), "<[^<>]->", "")
	text = string.gsub(text, "%s+", " ")
	text = string.match(text, "^%s*(.-)%s*$")
	if utf8.len(text) == nil then return "" end
	if utf8.len(text) > limit then text = string.sub(text, 1, utf8.offset(text, limit) - 1) .. "…" end
	return text
end

-- Text fields a caller may never see or fill in.
local function private(box)
	local words = string.lower(box.Name .. " " .. box.PlaceholderText)
	for _, word in { "password", "passcode", "code", "pin", "card", "cvv", "cvc", "secret", "token", "key" } do
		if string.find(words, "%f[%a]" .. word .. "s?%f[%A]") or string.find(words, "pass" .. word, 1, true) then return true end
	end
	return string.find(words, "password", 1, true) ~= nil
end

---------------------------------------------------------------- character and camera

local function body()
	local character = player.Character
	local humanoid = character and character:FindFirstChildOfClass("Humanoid")
	local root = humanoid and humanoid.RootPart
	if root and humanoid.Health > 0 then return root, humanoid, character end
	return nil
end

local function flat(v)
	return Vector3.new(v.X, 0, v.Z)
end

-- Radians to turn right from the camera's heading to `direction`.
local function bearing(direction)
	local camera = workspace.CurrentCamera
	local look, right = flat(camera.CFrame.LookVector), flat(camera.CFrame.RightVector)
	return math.atan2(direction:Dot(right), direction:Dot(look))
end

local function bounds(thing)
	if thing:IsA("Model") then return thing:GetBoundingBox() end
	if thing:IsA("Attachment") then return thing.WorldCFrame, Vector3.zero end
	if thing:IsA("BasePart") then return thing.CFrame, thing.Size end
	local handle = thing:IsA("Tool") and thing:FindFirstChild("Handle")
	if handle then return handle.CFrame, handle.Size end
	if thing.Parent and thing.Parent ~= game then
		if thing:IsA("ProximityPrompt") or thing:IsA("ClickDetector") then return bounds(thing.Parent) end
	end
	return nil
end

-- The point of a thing's box nearest to `from`, and the top of the box above its middle.
local function nearest(thing, from)
	local frame, size = bounds(thing)
	if not frame then return nil end
	local at, half = frame:PointToObjectSpace(from), size / 2
	return frame:PointToWorldSpace(Vector3.new(
		math.clamp(at.X, -half.X, half.X), math.clamp(at.Y, -half.Y, half.Y), math.clamp(at.Z, -half.Z, half.Z)))
end

local function extent(frame, size)
	local x, y, z = frame.XVector * size.X, frame.YVector * size.Y, frame.ZVector * size.Z
	return Vector3.new(math.abs(x.X) + math.abs(y.X) + math.abs(z.X),
		math.abs(x.Y) + math.abs(y.Y) + math.abs(z.Y), math.abs(x.Z) + math.abs(y.Z) + math.abs(z.Z))
end

local function feet(root, humanoid)
	return root.Position.Y - root.Size.Y / 2 - math.max(humanoid.HipHeight, humanoid.RigType == Enum.HumanoidRigType.R6 and 2 or 0)
end

local generic = { Part = true, MeshPart = true, UnionOperation = true, Union = true, WedgePart = true, Wedge = true,
	CornerWedgePart = true, TrussPart = true, Truss = true, Model = true, SpawnLocation = false, Handle = true }

local function nameOf(thing)
	if thing:IsA("ProximityPrompt") then
		local owner = thing.ObjectText ~= "" and thing.ObjectText or (thing.Parent and nameOf(thing.Parent.ClassName == "Attachment" and thing.Parent.Parent or thing.Parent) or "")
		return clean(thing.ActionText .. " " .. owner, 100)
	end
	if thing:IsA("ClickDetector") then return thing.Parent and nameOf(thing.Parent) or "clickable" end
	if thing:IsA("BasePart") then
		local color = string.lower(thing.BrickColor.Name)
		if generic[thing.Name] then return color .. " " .. string.lower(thing.Name) end
	end
	return clean(thing.Name, 100)
end

-- What a prompt belongs to, without the deed that it offers. One walks to a box and not to "Open Box".
local function placeOf(thing)
	if not thing:IsA("ProximityPrompt") then return nameOf(thing) end
	if thing.ObjectText ~= "" then return clean(thing.ObjectText, 100) end
	local home = thing.Parent
	if home and home:IsA("Attachment") then home = home.Parent end
	return home and nameOf(home) or nameOf(thing)
end

-- The name a person would give a part: its own, or that of the named thing it belongs to.
local function titleOf(part)
	local above = part.Parent
	if generic[part.Name] and above and above:IsA("Model") and above ~= workspace and not generic[above.Name] then return nameOf(above) end
	return nameOf(part)
end

-- Which way the view faces, clockwise from north (-Z).
local function heading()
	local look = workspace.CurrentCamera.CFrame.LookVector
	return math.round(math.deg(math.atan2(look.X, -look.Z))) % 360
end

local function floorUnder(root)
	local rules = RaycastParams.new()
	rules.FilterType = Enum.RaycastFilterType.Exclude
	rules.FilterDescendantsInstances = { player.Character }
	rules.RespectCanCollide = true
	local hit = workspace:Raycast(root.Position, Vector3.new(0, -8, 0), rules)
	return hit and hit.Instance
end

-- Whether a point has the thing above it and on most sides of it, as in a house, a cave or a tent.
-- A tree or a table has a roof but no walls.
local function encloses(thing, point)
	local rules = RaycastParams.new()
	rules.FilterType = Enum.RaycastFilterType.Include
	rules.FilterDescendantsInstances = { thing }
	rules.RespectCanCollide = true
	local span = extent(bounds(thing)).Magnitude
	if not workspace:Raycast(point, Vector3.new(0, span, 0), rules) then return false end
	local walls = 0
	for turn = 0, 7 do
		local angle = turn * math.pi / 4 + 0.2
		if workspace:Raycast(point, Vector3.new(math.cos(angle), 0, math.sin(angle)) * span, rules) then walls += 1 end
	end
	return walls >= 5
end

-- The named thing that the character is inside of.
local function around(root)
	local rules = RaycastParams.new()
	rules.FilterType = Enum.RaycastFilterType.Exclude
	rules.FilterDescendantsInstances = { player.Character }
	rules.RespectCanCollide = true
	local roof = workspace:Raycast(root.Position, Vector3.new(0, 120, 0), rules)
	local thing = roof and roof.Instance:FindFirstAncestorOfClass("Model")
	while thing do
		if not generic[thing.Name] and encloses(thing, root.Position) then return thing end
		thing = thing:FindFirstAncestorOfClass("Model")
	end
	return nil
end

---------------------------------------------------------------- the interface on screen

local function shown(object)
	if object.AbsoluteSize.X < 2 or object.AbsoluteSize.Y < 2 then return false end
	local at = object
	while at and at:IsA("GuiObject") do
		if not at.Visible then return false end
		if at:IsA("CanvasGroup") and at.GroupTransparency >= 0.98 then return false end
		at = at.Parent
	end
	while at and not at:IsA("LayerCollector") do at = at.Parent end
	return at ~= nil and at:IsA("ScreenGui") and at.Enabled
end

-- The part of an element inside the view and every clipping ancestor, and the
-- scrolling frame that hides it when nothing is left.
local function visibleBox(object)
	local inset = GuiService:GetGuiInset()
	local view = workspace.CurrentCamera.ViewportSize
	local low, high = object.AbsolutePosition, object.AbsolutePosition + object.AbsoluteSize
	local scroller
	low, high = low:Max(-inset), high:Min(view - inset)
	local at = object.Parent
	while at and at:IsA("GuiObject") do
		if at.ClipsDescendants or at:IsA("ScrollingFrame") then
			low, high = low:Max(at.AbsolutePosition), high:Min(at.AbsolutePosition + at.AbsoluteSize)
			if at:IsA("ScrollingFrame") and not scroller then scroller = at end
		end
		at = at.Parent
	end
	if high.X - low.X < 2 or high.Y - low.Y < 2 then return nil, nil, scroller end
	return low, high, scroller
end

local function labelOf(object)
	if (object:IsA("TextButton") or object:IsA("TextLabel") or object:IsA("TextBox")) and clean(object.Text, 80) ~= "" then return clean(object.Text, 80) end
	local texts = {}
	for _, child in object:GetDescendants() do
		if child:IsA("TextLabel") and child.Visible and clean(child.Text, 60) ~= "" then
			table.insert(texts, clean(child.Text, 60))
			if #texts == 3 then break end
		end
	end
	return if #texts > 0 then clean(table.concat(texts, ", "), 80) else clean(object.Name, 80)
end

-- The words of the window in which Roblox itself asks the person something, or nil. Its
-- buttons spend Robux or change the person's account, so only the person presses them. The
-- player says so with every call (play_control.rs), because a game script cannot see it.
local question
-- Whether the player that runs this holds the input back while a question is open.
local guarded = false

-- What a button belongs to when its own words do not tell, such as the "+" of a line that says
-- "Volume: 5". It is the text in the same row that is closest to it.
local function nameRows(buttons, texts)
	local named = {}
	for _, button in buttons do named[button.name] = (named[button.name] or 0) + 1 end
	for _, button in buttons do
		if button.role == "button" and (named[button.name] > 1 or not string.find(button.name, "[%w\128-\255]")) then
			local object = byRef[button.ref]
			local middle, closest = object.AbsolutePosition + object.AbsoluteSize / 2, math.huge
			for _, text in texts do
				local label = byRef[text.ref]
				local low, high = label.AbsolutePosition, label.AbsolutePosition + label.AbsoluteSize
				local away = math.max(low.X - middle.X, middle.X - high.X, 0)
				if middle.Y >= low.Y and middle.Y <= high.Y and away < closest then button.near, closest = "in the row of " .. text.name, away end
			end
		end
	end
end

local function interface()
	local buttons, texts, visited = {}, {}, 0
	local gui = player:FindFirstChildOfClass("PlayerGui")
	if not gui then return buttons, texts end
	local function visit(object, inside)
		visited += 1
		if visited > MAX_VISITED then return end
		if object:IsA("GuiObject") then
			if not object.Visible then return end
			if object:IsA("GuiButton") then
				if shown(object) then
					local low, _, scroller = visibleBox(object)
					if low or scroller then
						table.insert(buttons, { ref = refOf(object), role = "button", name = labelOf(object),
							state = if not object.Active and not object.AutoButtonColor and not object.Interactable then "disabled" elseif not low then "scrolled out of view" else nil })
					end
				end
				inside = true
			elseif object:IsA("TextBox") then
				if shown(object) and visibleBox(object) and not private(object) then
					table.insert(buttons, { ref = refOf(object), role = "textbox",
						name = clean(object.PlaceholderText ~= "" and object.PlaceholderText or object.Name, 80), value = clean(object.Text, 200) })
				end
			elseif object:IsA("TextLabel") and not inside and object.TextTransparency < 0.95 then
				local text = clean(object.Text, 110)
				if text ~= "" and shown(object) and visibleBox(object) then
					table.insert(texts, { ref = refOf(object), role = "text", name = text, size = object.AbsoluteSize.Y })
				end
			end
		end
		for _, child in object:GetChildren() do visit(child, inside) end
	end
	for _, screen in gui:GetChildren() do
		if screen:IsA("ScreenGui") and screen.Enabled and screen.Name ~= "ProximityPrompts" and screen.Name ~= "TouchGui" then visit(screen, false) end
	end
	nameRows(buttons, texts)
	table.sort(texts, function(a, b) return a.size > b.size end)
	for _, text in texts do text.size = nil end
	return buttons, texts
end

---------------------------------------------------------------- the world around the player

local function side(direction)
	local degrees = math.deg(bearing(direction))
	if math.abs(degrees) < 30 then return "ahead" end
	if math.abs(degrees) > 150 then return "behind" end
	return if degrees > 0 then "right" else "left"
end

local function whereIs(point, from)
	local away = point - from
	local words = math.round(away.Magnitude) .. " studs " .. side(flat(away))
	if math.abs(away.Y) > 6 then words ..= if away.Y > 0 then ", above" else ", below" end
	return words
end

-- What using a thing would set off, so that a price on it is known beforehand.
local function setsOff(thing)
	local prompt = thing:FindFirstChildWhichIsA("ProximityPrompt", true)
	if prompt and prompt.Enabled then return prompt end
	return thing:FindFirstChildWhichIsA("ClickDetector", true)
end

-- The words on a sign in the world and the part it hangs on. The game's own prompts are no signs.
local function signOf(gui)
	local part = gui.Adornee or gui.Parent
	if not gui.Enabled or not part or not (part:IsA("BasePart") or part:IsA("Attachment") or part:IsA("Model")) or not part:IsDescendantOf(workspace) then return nil end
	if player.Character and part:IsDescendantOf(player.Character) then return nil end
	local texts = {}
	for _, label in gui:GetDescendants() do
		if (label:IsA("TextLabel") or label:IsA("TextButton")) and label.Visible and label.TextTransparency < 0.95 then
			local text = clean(label.Text, 80)
			if text ~= "" and #texts < 3 then table.insert(texts, text) end
		end
	end
	return if #texts > 0 then { part = part, text = clean(table.concat(texts, ", "), 160) } else nil
end

local SIGN_REACH = 6

-- What signs say on a thing or right beside it: a price often stands there and not in its prompt.
local function signsBy(thing, signs)
	local home = thing:FindFirstAncestorWhichIsA("Model")
	local whole = if thing:IsA("Model") then thing elseif home ~= workspace then home else nil
	local middle = bounds(thing)
	if not middle then return nil end
	local beside = {}
	for _, sign in signs do
		local at = nearest(sign.part, middle.Position)
		local point = at and nearest(thing, at)
		local away = if whole and sign.part:IsDescendantOf(whole) then 0 elseif point then (at - point).Magnitude else math.huge
		if away <= SIGN_REACH then table.insert(beside, { text = sign.text, away = away }) end
	end
	table.sort(beside, function(a, b) return a.away < b.away end)
	if #beside == 0 then return nil end
	local second = if beside[2] and beside[2].text ~= beside[1].text then "; " .. beside[2].text else ""
	return `beside it reads "{beside[1].text}{second}"`
end

local bare = { Plastic = true, SmoothPlastic = true, Neon = true, ForceField = true }

-- The colours and the material that a thing mostly has, by which a person tells it from others.
local function looks(thing)
	if thing:IsA("ProximityPrompt") or thing:IsA("ClickDetector") then thing = thing.Parent end
	if thing and thing:IsA("Attachment") then thing = thing.Parent end
	if not thing or thing == workspace then return nil end
	local parts = if thing:IsA("BasePart") then { thing } else thing:GetDescendants()
	local colors, materials, looked = {}, {}, 0
	for _, part in parts do
		if looked >= 60 then break end
		if not part:IsA("BasePart") or part.Transparency >= 0.9 then continue end
		looked += 1
		-- A picture on a mesh hides the colour below it.
		local mesh = part:FindFirstChildOfClass("SpecialMesh")
		if (part:IsA("MeshPart") and part.TextureID ~= "") or part:FindFirstChildOfClass("SurfaceAppearance") or (mesh and mesh.TextureId ~= "") then continue end
		local size = part.Size
		local seen = size.X * size.Y + size.Y * size.Z + size.X * size.Z
		local color = string.lower(part.BrickColor.Name)
		colors[color] = (colors[color] or 0) + seen
		if not bare[part.Material.Name] then
			local material = string.lower((string.gsub(part.Material.Name, "(%l)(%u)", "%1 %2")))
			materials[material] = (materials[material] or 0) + seen
		end
	end
	local function most(kinds)
		local names = {}
		for name in kinds do table.insert(names, name) end
		table.sort(names, function(a, b) return if kinds[a] == kinds[b] then a < b else kinds[a] > kinds[b] end)
		return names
	end
	local names = most(colors)
	if #names == 0 then return nil end
	local words = if names[2] and colors[names[2]] >= colors[names[1]] * 0.35 then names[1] .. " and " .. names[2] else names[1]
	local material = most(materials)[1]
	return if material then `{words}, {material}` else words
end

-- Every sign belongs to the closest listed thing that it hangs on. One on nothing listed stands for itself.
local function readable(found, signs)
	local listed, reads = {}, {}
	for _, entry in found do
		if entry.role == "object" or entry.role == "character" or entry.role == "seat" then listed[entry.thing] = true end
	end
	for _, sign in signs do
		local home = sign.part
		while home and home ~= workspace and not listed[home] do home = home.Parent end
		if home and home ~= workspace then
			reads[home] = reads[home] or {}
			if #reads[home] < 3 and not table.find(reads[home], sign.text) then table.insert(reads[home], sign.text) end
		else
			reads[sign.part] = reads[sign.part] or {}
			if not table.find(reads[sign.part], sign.text) then table.insert(reads[sign.part], sign.text) end
		end
	end
	return reads
end

-- Whether a seat is of the thing itself, and not of another named one in it, such as a car in a garage.
local function ownSeat(seat, thing)
	local home = seat:FindFirstAncestorWhichIsA("Model")
	while home and home ~= thing and generic[home.Name] do home = home:FindFirstAncestorWhichIsA("Model") end
	return home == thing
end

-- The closest free seat of a kind that a thing has itself, and how many. With `deep` also those of things in it.
local function seatIn(thing, kind, from, deep)
	local best, count = nil, 0
	for _, seat in thing:GetDescendants() do
		if seat:IsA(kind) and not seat.Disabled and (deep or ownSeat(seat, thing)) then
			count += 1
			if not seat.Occupant and (not best or (seat.Position - from).Magnitude < (best.Position - from).Magnitude) then best = seat end
		end
	end
	return best, count
end

-- What a person sees of a thing that one can sit in.
local function seating(thing, from)
	local free, count = seatIn(thing, "Seat", from)
	local wheel, wheels = seatIn(thing, "VehicleSeat", from)
	if count + wheels == 0 then return nil end
	local _, humanoid = body()
	if humanoid and humanoid.SeatPart and humanoid.SeatPart:IsDescendantOf(thing) then return "they sit in it now" end
	return if wheel then "to drive or ride" elseif free then "to sit in" else "its seats are taken"
end

local function world(from)
	local found, visited, signs = {}, 0, {}
	local function add(thing, role, weight, extra)
		local point = nearest(thing, from)
		if not point then return end
		local distance = (point - from).Magnitude
		table.insert(found, { thing = thing, role = role, point = point, extra = extra, score = distance * weight })
	end
	local function visit(thing, listed)
		visited += 1
		if visited > MAX_VISITED or thing == player.Character then return end
		if thing:IsA("Terrain") or thing:IsA("Camera") then return end
		if thing:IsA("SurfaceGui") or thing:IsA("BillboardGui") then
			table.insert(signs, signOf(thing))
			return
		end
		if thing:IsA("ProximityPrompt") then
			if thing.Enabled then add(thing, "interact", 0.3) end
		elseif thing:IsA("ClickDetector") then
			if thing.MaxActivationDistance > 0 then add(thing, "click", 0.3) end
		elseif thing:IsA("Tool") then
			add(thing, "pickup", 0.3)
			return
		elseif thing:IsA("Model") then
			local owner = Players:GetPlayerFromCharacter(thing)
			local humanoid = thing:FindFirstChildOfClass("Humanoid")
			if owner or humanoid then
				add(thing, if owner then "player" else "character", 0.5, humanoid and `health {math.round(humanoid.Health)}`)
				listed = true
			elseif not (listed and generic[thing.Name]) and thing:FindFirstChildWhichIsA("BasePart", true) then
				-- A named model inside another one, such as a chest in a house, comes after what stands alone.
				local _, size = thing:GetBoundingBox()
				if math.max(size.X, size.Z) <= 120 then
					local weight = if listed then 3 elseif generic[thing.Name] then 2.5 else 1
					-- What is large is seen from further away, and may be a place to go to.
					add(thing, "object", weight / math.clamp(size.Magnitude / 12, 1, 3), seating(thing, from))
					listed = true
				end
			end
		elseif thing:IsA("BasePart") then
			-- A part with something to use is already listed by that.
			local usable = thing:FindFirstChildOfClass("ClickDetector") or thing:FindFirstChildOfClass("ProximityPrompt")
			if not listed and not usable and thing.Transparency < 1 and thing.Size.Magnitude > 1 then
				add(thing, if thing:IsA("Seat") or thing:IsA("VehicleSeat") then "seat" else "object", if generic[thing.Name] then 2.5 else 1)
			end
		end
		for _, child in thing:GetChildren() do visit(child, listed) end
	end
	for _, child in workspace:GetChildren() do visit(child, false) end
	-- Signs may also be kept in the player's interface and only point at the world.
	local gui = player:FindFirstChildOfClass("PlayerGui")
	for _, sign in if gui then gui:GetDescendants() else {} do
		if (sign:IsA("SurfaceGui") or sign:IsA("BillboardGui")) and sign.Parent.Name ~= "ProximityPrompts" then table.insert(signs, signOf(sign)) end
	end
	-- What can be read tells about other things as well, such as a price, so it comes before what can not.
	local reads = readable(found, signs)
	local listed = {}
	for _, entry in found do
		listed[entry.thing] = true
		if reads[entry.thing] then entry.score *= 0.5 end
	end
	for _, sign in signs do
		if reads[sign.part] and not listed[sign.part] then
			listed[sign.part] = true
			add(sign.part, "sign", 0.5)
		end
	end
	-- What only repeats its own prompt is told after everything that is not told yet.
	for _, entry in found do
		local control = entry.role == "object" and not reads[entry.thing] and not entry.extra and setsOff(entry.thing)
		if control and string.sub(nameOf(control), -#nameOf(entry.thing)) == nameOf(entry.thing) then entry.score += 1000 end
	end
	table.sort(found, function(a, b) return a.score < b.score end)
	return found, visited > MAX_VISITED, signs, reads
end

local function stats()
	local values = {}
	local folder = player:FindFirstChild("leaderstats")
	if folder then
		for _, value in folder:GetChildren() do
			if value:IsA("ValueBase") then table.insert(values, { clean(value.Name, 30), clean(value.Value, 30) }) end
		end
	end
	return values
end

local function tools()
	local list = {}
	local character = player.Character
	local held = character and character:FindFirstChildOfClass("Tool")
	if held then table.insert(list, held) end
	local bag = player:FindFirstChildOfClass("Backpack")
	if bag then
		for _, tool in bag:GetChildren() do
			if tool:IsA("Tool") then table.insert(list, tool) end
		end
	end
	return list, held
end

-- A seat with a name of its own is told with what it belongs to: one sits on a swing, not only on its board.
local function seatName(seat)
	local home = seat:FindFirstAncestorWhichIsA("Model")
	while home and home ~= workspace and generic[home.Name] do home = home:FindFirstAncestorWhichIsA("Model") end
	local title = titleOf(seat)
	if not home or home == workspace or nameOf(home) == title then return title end
	return `the {title} of {nameOf(home)}`
end

local function describe()
	local root, humanoid = body()
	local parts = {}
	if root then
		local p = root.Position
		table.insert(parts, `health {math.round(humanoid.Health)}/{math.round(humanoid.MaxHealth)}`)
		table.insert(parts, `at {math.round(p.X)} {math.round(p.Y)} {math.round(p.Z)}`)
		table.insert(parts, `facing {heading()} degrees`)
		if humanoid.Sit then table.insert(parts, `sitting{if humanoid.SeatPart then " on " .. seatName(humanoid.SeatPart) else ""}; moving away or jumping gets up`)
		elseif humanoid.FloorMaterial == Enum.Material.Air then table.insert(parts, "in the air")
		else
			local floor = floorUnder(root)
			table.insert(parts, if floor then "standing on " .. titleOf(floor) else "standing")
			local house = around(root)
			if house then table.insert(parts, "inside " .. nameOf(house)) end
		end
	elseif player.Character and player.Character:FindFirstChildOfClass("Humanoid") then
		table.insert(parts, "the character is dead and will respawn")
	else
		table.insert(parts, if Players.CharacterAutoLoads then "the character has not entered yet" else "no character")
	end
	if question then
		table.insert(parts, 1, `Roblox's own window is open and waits for the person: "{clean(question, 360)}"`)
	end
	local list, held = tools()
	if held then table.insert(parts, "holding " .. clean(held.Name, 40)) end
	for _, stat in stats() do table.insert(parts, stat[1] .. " " .. stat[2]) end
	return clean(table.concat(parts, ", "), 700), root, list, held
end

local function observe()
	forgetRemoved()
	local state, root, bag, held = describe()
	local items = {}
	local buttons, texts = interface()
	for index, button in buttons do
		if index > 30 then break end
		table.insert(items, button)
	end
	for _, tool in bag do
		table.insert(items, { ref = refOf(tool), role = "tool", name = clean(tool.Name, 80), state = if tool == held then "in hand" else "in the backpack" })
	end
	for index, text in texts do
		if index > 15 then break end
		table.insert(items, text)
	end
	local camera = workspace.CurrentCamera
	local from = root and root.Position or camera.CFrame.Position
	local seen = {}
	local found, cut, signs, reads = world(from)
	for _, entry in found do
		if #items >= MAX_ITEMS then
			cut = true
			break
		end
		local name = nameOf(entry.thing)
		local words = reads[entry.thing] and table.concat(reads[entry.thing], "; ")
		-- Several of one name are told apart by what they say.
		local key = entry.role .. name .. (words or "")
		seen[key] = (seen[key] or 0) + 1
		if seen[key] <= 3 and name ~= "" then
			local control = setsOff(entry.thing)
			local usable = control or entry.role == "interact" or entry.role == "click" or entry.role == "pickup" or entry.role == "seat"
			local near = {}
			table.insert(near, control and nameOf(control))
			local told = { whereIs(entry.point, from) }
			table.insert(told, entry.extra)
			table.insert(told, if entry.role ~= "character" and entry.role ~= "player" then looks(entry.thing) else nil)
			table.insert(near, usable and signsBy(entry.thing, signs) or nil)
			table.insert(items, { ref = refOf(entry.thing), role = entry.role, name = name, near = if #near > 0 then table.concat(near, ", ") else nil,
				value = words,
				state = table.concat(told, ", ") })
		end
	end
	local acts = { "press", "type" }
	-- An act waits for a character that is about to enter.
	if root or Players.CharacterAutoLoads then for _, act in { "move-to", "jump", "look", "use", "equip" } do table.insert(acts, act) end end
	if cut then state ..= ", more things further away are not listed" end
	return { state = state, items = items, acts = acts, guarded = guarded }
end

---------------------------------------------------------------- acts

local function fail(words)
	error({ words = words }, 0)
end

local pressing = false
local STANDSTILL = 5

-- Holds this input for one frame and returns the seconds that passed in the game. On a
-- busy device the game's clock runs slower than the wall's, and a key held by the wall's
-- clock would be let go before a prompt has seen it long enough.
local function frame(input)
	input = input or {}
	if (pressing or input.button or input.keys or input.wheel or input.text) and question then
		-- Let go away from the window, so that a button held down cannot press what just opened.
		if pressing then coroutine.yield({ point = { -50, -50 }, button = true }) end
		pressing = false
		fail("Not possible right now.")
	end
	pressing = input.button == true
	local from, waited = time(), 0
	waited += coroutine.yield(input)
	-- Text and wheel turns count once; only what is held goes on until the game has seen it.
	local held = { keys = input.keys, point = input.point, button = input.button }
	while time() == from do
		if waited > STANDSTILL then fail("The game stands still.") end
		waited += coroutine.yield(held)
	end
	return time() - from
end

local function rest(seconds, input)
	while seconds > 0 do seconds -= frame(input) end
end

local function alive()
	local root, humanoid = body()
	if not root then fail("The character died.") end
	return root, humanoid
end

local COMPASS = { [0] = { "W" }, { "W", "D" }, { "D" }, { "S", "D" }, { "S" }, { "S", "A" }, { "A" }, { "W", "A" } }

-- Camera-relative walking keys towards `direction`. The camera follows with its own
-- arrow keys, so the person sees where the character goes.
local function walkKeys(direction, memory)
	local angle = bearing(direction)
	local sector = memory.sector
	if not sector or math.abs((angle - sector * math.pi / 4 + math.pi) % FULL_CIRCLE - math.pi) > math.rad(30) then
		sector = math.round(angle / (math.pi / 4)) % 8
		memory.sector = sector
	end
	local keys = table.clone(COMPASS[sector])
	if workspace.CurrentCamera.CameraType ~= Enum.CameraType.Scriptable then
		if math.abs(angle) > math.rad(40) then memory.turning = true end
		if math.abs(angle) < math.rad(12) then memory.turning = false end
		if memory.turning then table.insert(keys, if angle > 0 then "ArrowRight" else "ArrowLeft") end
	end
	return keys
end

local function turnTo(direction, tolerance)
	if workspace.CurrentCamera.CameraType == Enum.CameraType.Scriptable then return false end
	local best, idle = math.huge, 0
	while true do
		local angle = bearing(direction())
		if math.abs(angle) <= tolerance then return true end
		if math.abs(angle) < best - 0.01 then best, idle = math.abs(angle), 0 else idle += 1 end
		if idle > 40 then return false end
		-- Close to the target, tap instead of holding, so the view does not swing past it.
		frame({ keys = { if angle > 0 then "ArrowRight" else "ArrowLeft" } })
		if math.abs(angle) < 0.35 then frame() frame() end
	end
end

local AGENT = { AgentRadius = 2, AgentHeight = 5, AgentCanJump = true, AgentCanClimb = true, WaypointSpacing = 6 }

-- Waypoints from the character to `goal`, or nil. The search runs beside the frames.
local function route(from, goal)
	local result, finished
	task.spawn(function()
		pcall(function()
			local path = PathfindingService:CreatePath(AGENT)
			path:ComputeAsync(from, goal)
			if path.Status == Enum.PathStatus.Success then result = path:GetWaypoints() end
		end)
		finished = true
	end)
	while not finished do frame() end
	return result
end

local function ground(point, ignore)
	local rules = RaycastParams.new()
	rules.FilterType = Enum.RaycastFilterType.Exclude
	rules.FilterDescendantsInstances = ignore
	rules.RespectCanCollide = true
	return workspace:Raycast(point + Vector3.new(0, 4, 0), Vector3.new(0, -60, 0), rules)
end

-- Steers straight at a point until `there` says so. Returns false once it stops getting closer.
local function steer(point, there, jump)
	local memory, best, stuck, hop = {}, math.huge, 0, if jump then 0.2 else 0
	while true do
		local root, humanoid = alive()
		if there(root, humanoid) then return true end
		local away = flat(point() - root.Position)
		if away.Magnitude < 0.3 then return false end
		if away.Magnitude < best - 0.25 then best, stuck = away.Magnitude, 0 end
		local keys = walkKeys(away, memory)
		if hop > 0 then table.insert(keys, "Space") end
		local dt = frame({ keys = keys })
		stuck += dt
		hop -= dt
		-- A step or a low obstacle: try one jump before giving up on this line.
		if stuck > 0.7 and hop < -1.5 then hop = 0.2 end
		if stuck > 1.8 then return false end
	end
end

-- Follows a route to `goal()`. `arrived` decides when the character is there.
local function travel(goal, arrived, avoid)
	local attempt, nudges, nearestYet, stall, side = 0, 0, math.huge, nil, 5
	while attempt < 7 do
		attempt += 1
		local root, humanoid = alive()
		-- A route starts on the floor, so let a jump land first.
		local air = 1.5
		while air > 0 and humanoid.FloorMaterial == Enum.Material.Air do
			air -= frame()
			root, humanoid = alive()
		end
		if arrived(root, humanoid) then return true end
		local target = goal()
		-- Every part of the way that was really walked earns fresh tries.
		local remaining = (target - root.Position).Magnitude
		if remaining < nearestYet - 8 then nearestYet, attempt = remaining, 1 end
		local from = root.Position
		local points = route(from, target)
		if not points then
			-- The middle of a thing is often inside it. Look for floor around it.
			local spots = {}
			for _, radius in { 4, 9 } do
				for turn = 0, 7 do
					local around = Vector3.new(math.cos(turn * math.pi / 4), 0, math.sin(turn * math.pi / 4)) * radius
					local hit = ground(target + around, { player.Character, avoid })
					if hit then table.insert(spots, hit.Position + Vector3.new(0, 1, 0)) end
				end
			end
			table.sort(spots, function(a, b) return (a - from).Magnitude < (b - from).Magnitude end)
			for index, spot in spots do
				if index > 6 then break end
				points = route(from, spot)
				if points then break end
			end
		end
		if not points then
			-- No route starts on a car's roof or beside a wall. Walk on a little and look again.
			if nudges == 2 then return false end
			nudges += 1
			local time = 0.9
			steer(function() return target end, function(body, being)
				time -= 1 / 60
				return time <= 0 or arrived(body, being)
			end, false)
			continue
		end
		nudges = 0
		local lost = false
		for index = 2, #points do
			local waypoint = points[index]
			local last = index == #points
			local along = flat(waypoint.Position - points[index - 1].Position)
			local ok = steer(function() return waypoint.Position end, function(body, being)
				if arrived(body, being) then return true end
				local remains = flat(waypoint.Position - body.Position)
				local away = remains.Magnitude
				local walked = waypoint.Action ~= Enum.PathWaypointAction.Jump and not last
				if walked and away < 5 and remains:Dot(along) < 0 then return true end
				return away < (if last then 1 else 2.2) and (waypoint.Action ~= Enum.PathWaypointAction.Jump or being.FloorMaterial ~= Enum.Material.Air)
			end, waypoint.Action == Enum.PathWaypointAction.Jump)
			root, humanoid = alive()
			if arrived(root, humanoid) then return true end
			-- Left behind by a moving target, or off the route: plan again from here.
			if not ok or (goal() - target).Magnitude > 5 then lost = true break end
		end
		if lost then
			root = alive()
			if stall and flat(stall - root.Position).Magnitude < 4 then
				-- The route clips something here and the next one would too. Step around it,
				-- a little further on each side every time.
				local ahead = flat(target - root.Position).Unit
				local aside = root.Position + Vector3.new(-ahead.Z, 0, ahead.X) * side - ahead * 2
				steer(function() return aside end, function(body) return flat(aside - body.Position).Magnitude < 1.5 end, false)
				side = -side * 1.5
			end
			stall = root.Position
		end
		if not lost and arrived(root, humanoid) then return true end
		if not lost and attempt > 1 then return false end
	end
	local root, humanoid = alive()
	return arrived(root, humanoid)
end

local function distanceTo(thing, root)
	local point = nearest(thing, root.Position)
	return point and (point - root.Position).Magnitude or math.huge
end

local function reachable(thing)
	if not bounds(thing) then fail("That is no longer in the game.") end
end

-- The person's place next to a thing, close enough to touch or use it.
local function goNear(thing, reach)
	reachable(thing)
	local function goal()
		reachable(thing)
		local root = alive()
		local frame, size = bounds(thing)
		local base = nearest(thing, root.Position)
		-- Walk to the foot of tall things, and to the middle of wide low ones.
		local low = frame.Position.Y - extent(frame, size).Y / 2
		if extent(frame, size).Y < 3 then base = frame.Position end
		local hit = ground(Vector3.new(base.X, math.max(low, base.Y), base.Z), { player.Character, thing })
		return hit and hit.Position + Vector3.new(0, 1, 0) or base
	end
	local function arrived(root)
		return distanceTo(thing, root) <= reach
	end
	if travel(goal, arrived, thing) then return true end
	-- The last steps, straight at it.
	return steer(function() return nearest(thing, alive().Position) end, arrived, false)
end

-- Where a character can stand inside a thing, the middle first.
local function rooms(thing)
	if not thing:IsA("Model") or thing:FindFirstChildOfClass("Humanoid") then return {} end
	local frame, size = bounds(thing)
	local span = extent(frame, size)
	if span.Y < 5 or math.min(span.X, span.Z) < 5 then return {} end
	local rules = OverlapParams.new()
	rules.FilterType = Enum.RaycastFilterType.Exclude
	rules.FilterDescendantsInstances = { player.Character }
	rules.RespectCanCollide = true
	local spots, low = {}, frame.Position.Y - span.Y / 2
	for x = -3, 3 do
		for z = -3, 3 do
			local hit = ground(Vector3.new(frame.Position.X + span.X * x / 8, low, frame.Position.Z + span.Z * z / 8), { player.Character })
			local spot = hit and hit.Position + Vector3.new(0, 3, 0)
			if spot and #workspace:GetPartBoundsInBox(CFrame.new(spot + Vector3.new(0, 0.2, 0)), Vector3.new(2, 4.6, 2), rules) == 0 and encloses(thing, spot) then
				table.insert(spots, spot)
			end
		end
	end
	table.sort(spots, function(a, b) return flat(a - frame.Position).Magnitude < flat(b - frame.Position).Magnitude end)
	return spots
end

-- Walks into a thing with room inside. nil: it has none, or no open way leads there.
local function goInside(thing)
	local spots = rooms(thing)
	if #spots == 0 then return nil end
	if encloses(thing, alive().Position) then return `Already inside {nameOf(thing)}.` end
	for index, spot in spots do
		if index > 4 then break end
		if route(alive().Position, spot) then
			local function arrived(root) return flat(spot - root.Position).Magnitude < 1.8 and encloses(thing, root.Position) end
			if travel(function() return spot end, arrived) then return `Went inside {nameOf(thing)}.` end
			return nil
		end
	end
	return nil
end

local function onTop(thing)
	return function(root, humanoid)
		if humanoid.FloorMaterial == Enum.Material.Air then return false end
		local frame, size = bounds(thing)
		local span = extent(frame, size)
		local away = root.Position - frame.Position
		return math.abs(away.X) <= span.X / 2 + 0.5 and math.abs(away.Z) <= span.Z / 2 + 0.5
			and math.abs(feet(root, humanoid) - (frame.Position.Y + span.Y / 2)) < 1.6
	end
end

-- Where one can stand on top of a thing, the highest first: the parts of a model with room for a character.
local function summits(thing)
	if not thing:IsA("Model") then return { { part = thing } } end
	local tops = {}
	for _, part in thing:GetDescendants() do
		if part:IsA("BasePart") and part.CanCollide then
			local span = extent(part.CFrame, part.Size)
			local wide = math.min(span.X, span.Z)
			if wide >= 1.5 then table.insert(tops, { part = part, height = part.Position.Y + span.Y / 2, wide = wide }) end
		end
	end
	table.sort(tops, function(a, b) return if a.height == b.height then a.wide > b.wide else a.height > b.height end)
	-- Of parts at about the height of the highest one, the widest.
	local best = 1
	for index, top in tops do
		if top.height > tops[1].height - 0.5 and top.wide > tops[best].wide then best = index end
	end
	if tops[best] then table.insert(tops, 1, table.remove(tops, best)) end
	return if tops[1] then tops else { { part = thing } }
end

local function above(part)
	local frame, size = bounds(part)
	return frame.Position + Vector3.new(0, extent(frame, size).Y / 2 + 1, 0)
end

-- A lookout has a roof or a tank over its deck and a basket hangs below its balloon: the highest floor of this
-- width that a way leads to is where one stands on such a thing.
local DECK, DECKS = 4, 6

-- The part of a thing to climb: the highest one, or the highest floor that a way leads to.
local function summit(thing)
	local tops = summits(thing)
	local highest, from = tops[1], alive().Position
	if not highest.height or highest.height < from.Y + 5 or route(from, above(highest.part)) then return highest.part end
	local tried = 0
	for index, top in tops do
		if index > 1 and top.wide >= DECK and top.height < highest.height - 0.5 and tried < DECKS then
			tried += 1
			if route(from, above(top.part)) then return top.part, highest.height - top.height end
		end
	end
	return highest.part
end

-- Steps in from the edge it landed on, and tells whether the character stays up there.
local function stays(thing)
	local there = onTop(thing)
	local memory, left = {}, 0.6
	while left > 0 do
		local root = alive()
		local inward = flat(bounds(thing).Position - root.Position)
		if inward.Magnitude < 1 then break end
		left -= frame({ keys = walkKeys(inward, memory) })
	end
	rest(0.3)
	return there(alive())
end

-- Runs straight at a platform and jumps at the edge or the obstacle before it.
local function leapOnto(thing)
	local there = onTop(thing)
	local memory, best, stuck, hop = {}, math.huge, 0, 0
	while true do
		local root, humanoid = alive()
		if there(root, humanoid) then return true end
		local point = nearest(thing, root.Position)
		local gap = flat(point - root.Position)
		local away = flat(bounds(thing).Position - root.Position)
		if away.Magnitude < best - 0.25 then best, stuck = away.Magnitude, 0 end
		local ahead = root.Position + away.Unit * 2.5
		local below = ground(ahead - Vector3.new(0, 3, 0), { player.Character })
		local edge = not below or below.Position.Y < feet(root, humanoid) - 3
		if hop <= -0.4 and humanoid.FloorMaterial ~= Enum.Material.Air and (edge or gap.Magnitude < 4.5) then hop = 0.25 end
		local keys = walkKeys(away, memory)
		if hop > 0 then table.insert(keys, "Space") end
		local dt = frame({ keys = keys })
		hop -= dt
		stuck += dt
		if stuck > 2.5 then return false end
	end
end

---------------------------------------------------------------- the world before and after

local WORLD_REACH, WORLD_PARTS = 90, 1500
local LIGHTS = { "PointLight", "SpotLight", "SurfaceLight", "Fire", "ParticleEmitter" }

local function lit(part)
	for _, class in LIGHTS do
		local light = part:FindFirstChildOfClass(class)
		if light then return light.Enabled end
	end
	return nil
end

-- The person, animal or enemy that a part belongs to. Their limbs move and leave with them.
local function creatureOf(part)
	local above = part:FindFirstAncestorOfClass("Model")
	while above do
		local humanoid = above:FindFirstChildOfClass("Humanoid")
		if humanoid then return above, humanoid end
		above = above:FindFirstAncestorOfClass("Model")
	end
	return nil
end

-- How the parts around the player look right now.
local function surroundings()
	local parts, count = {}, 0
	local root = body()
	if not root then return parts end
	local character = player.Character
	for _, part in workspace:GetPartBoundsInRadius(root.Position, WORLD_REACH) do
		if count >= WORLD_PARTS then break end
		if part ~= workspace.Terrain and not part:IsDescendantOf(character) and not creatureOf(part) then
			count += 1
			parts[part] = { title = titleOf(part), color = part.BrickColor.Name, material = part.Material.Name, clear = part.Transparency,
				solid = part.CanCollide, at = part.Position, turn = part.CFrame.LookVector, lit = lit(part) }
		end
	end
	return parts
end

-- How many acts already saw a part move or change by itself.
local habits = setmetatable({}, { __mode = "k" })
local HABIT = 3
-- How far from the character something that it picks up or breaks while walking may be, in studs.
local PICKED = 12
local watch = { old = {}, restless = {}, fresh = {} }

local function sameLook(a, b)
	return (a.at - b.at).Magnitude < 0.01 and a.turn:Dot(b.turn) > 0.9999 and a.color == b.color and a.material == b.material
		and a.clear == b.clear and a.lit == b.lit and a.solid == b.solid
end

-- Called when an act is about to have its effect: whatever changed until now did so by itself.
local function markRestless()
	for part, is in surroundings() do
		local was = watch.old[part]
		if not was then watch.old[part] = is
		elseif not sameLook(was, is) and not watch.restless[part] then
			watch.restless[part] = true
			habits[part] = (habits[part] or 0) + 1
		end
	end
	for part in watch.old do
		if not part:IsDescendantOf(workspace) then watch.restless[part] = true end
	end
end

local function watchWorld()
	if watch.added then
		watch.added:Disconnect()
		watch.removing:Disconnect()
	end
	watch = { old = surroundings(), restless = {}, fresh = {}, frames = 0 }
	local old, restless = watch.old, watch.restless
	-- On a walk, only what vanishes close by was picked up or broken. Traffic further away comes and goes.
	watch.removing = workspace.DescendantRemoving:Connect(function(thing)
		if not old[thing] then return end
		local root, humanoid = body()
		if root and humanoid.MoveDirection.Magnitude > 0 and (thing.Position - root.Position).Magnitude > thing.Size.Magnitude / 2 + PICKED then restless[thing] = true end
	end)
	local fresh = watch.fresh
	watch.added = workspace.DescendantAdded:Connect(function(thing)
		if thing:IsA("BasePart") then fresh[thing] = true end
	end)
end

---------------------------------------------------------------- pointer

-- Clicks a point of the view, in the pixels of the player's own window.
local function click(x, y)
	frame({ point = { x, y } })
	frame({ point = { x, y } })
	markRestless()
	rest(0.07, { point = { x, y }, button = true })
	frame({ point = { x, y } })
	frame({ point = { x, y } })
end

local function covering(object, x, y)
	for _, above in player:FindFirstChildOfClass("PlayerGui"):GetGuiObjectsAtPosition(x, y) do
		if above == object or above:IsDescendantOf(object) then return nil end
		if above:IsA("GuiButton") or above.Active then return above end
	end
	return nil
end

-- The parts of the screen under the bubbles of the prompts in reach. A bubble is a wide plate that
-- takes a press before the screen behind it does, and sets off its prompt. Its own position is told
-- within the bubble and not on the screen, so it comes from what it hangs on.
local function bubbles()
	local found = {}
	local gui = player:FindFirstChildOfClass("PlayerGui"):FindFirstChild("ProximityPrompts")
	for _, bubble in if gui then gui:GetChildren() else {} do
		local on = bubble:IsA("BillboardGui") and bubble.Enabled and bubble.Adornee
		local frame = on and bounds(on)
		if frame then
			local at, visible = workspace.CurrentCamera:WorldToScreenPoint(frame.Position)
			local size, aside = bubble.AbsoluteSize, bubble.SizeOffset
			if visible then
				table.insert(found, { on = on, at = Vector2.new(at.X, at.Y), half = Vector2.new(size.X * (0.5 + math.abs(aside.X)), size.Y * (0.5 + math.abs(aside.Y))) })
			end
		end
	end
	return found
end

-- As far from a bubble as this, the character's breathing cannot move it under the press.
local CLEAR = 24

-- The first of these places that nothing covers, or the one farthest from every bubble. Without one
-- it returns nil and what is in the way.
local function clearest(places, coveredAt)
	local around = bubbles()
	local cover, best, most
	for _, at in places do
		local above, room = coveredAt(at), CLEAR
		for _, bubble in around do
			local away = math.max(math.abs(at.X - bubble.at.X) - bubble.half.X, math.abs(at.Y - bubble.at.Y) - bubble.half.Y)
			if away <= 2 then above = above or bubble.on end
			room = math.min(room, away)
		end
		if above then cover = above elseif not best or room > most then best, most = at, room end
	end
	return best, cover
end

-- Waits until a list that glides has come to rest: a press on a moving row hits its neighbour.
local function settle(object)
	local last, still, left = object.AbsolutePosition, 0, 1.5
	while still < 4 and left > 0 do
		left -= frame()
		local now = object.AbsolutePosition
		still = if (now - last).Magnitude < 0.5 then still + 1 else 0
		last = now
	end
end

-- Moves a list with the wheel, or with a finger where there is no wheel, until this is in view.
local function bringIntoView(object)
	local turns, drags, wheel = 0, 0, true
	while true do
		local low, _, scroller = visibleBox(object)
		if low then
			if turns + drags == 0 then return end
			settle(object)
			if visibleBox(object) then return end
		end
		if not scroller or turns > 60 or drags > 30 then fail("That is outside the visible screen.") end
		local origin, room = scroller.AbsolutePosition + GuiService:GetGuiInset(), scroller.AbsoluteSize
		local middle = origin + room / 2
		local away = object.AbsolutePosition + object.AbsoluteSize / 2 - scroller.AbsolutePosition - room / 2
		local before = object.AbsolutePosition
		if wheel then
			turns += 1
			frame({ point = { middle.X, middle.Y }, wheel = if away.Y > 0 then -60 else 60 })
			frame({ point = { middle.X, middle.Y } })
			if turns % 4 == 0 and (object.AbsolutePosition - before).Magnitude < 0.5 then
				settle(object)
				wheel = (object.AbsolutePosition - before).Magnitude >= 0.5
			end
		else
			drags += 1
			local pull = Vector2.new(math.clamp(-away.X, -room.X * 0.35, room.X * 0.35), math.clamp(-away.Y, -room.Y * 0.35, room.Y * 0.35))
			frame({ point = { middle.X, middle.Y } })
			for part = 0, 8 do
				local at = middle + pull * (part / 8)
				frame({ point = { at.X, at.Y }, button = true })
			end
			-- A finger that rests before it lifts does not throw the list.
			rest(0.15, { point = { middle.X + pull.X, middle.Y + pull.Y }, button = true })
			frame({ point = { middle.X + pull.X, middle.Y + pull.Y } })
			settle(object)
			if (object.AbsolutePosition - before).Magnitude < 0.5 then fail("That is outside the visible screen.") end
		end
	end
end

local function pressOn(object)
	if not object.Parent or not shown(object) then fail("That is no longer on the screen.") end
	bringIntoView(object)
	local low, high = visibleBox(object)
	local inset = GuiService:GetGuiInset()
	local places = {}
	for _, spot in { { 0.5, 0.5 }, { 0.25, 0.5 }, { 0.75, 0.5 }, { 0.05, 0.5 }, { 0.95, 0.5 }, { 0.5, 0.1 }, { 0.5, 0.9 }, { 0.05, 0.1 }, { 0.95, 0.1 }, { 0.05, 0.9 }, { 0.95, 0.9 } } do
		table.insert(places, Vector2.new(low.X + (high.X - low.X) * spot[1], low.Y + (high.Y - low.Y) * spot[2]))
	end
	local best, cover = clearest(places, function(at) return covering(object, at.X, at.Y) end)
	if not best then fail(`{if cover:IsA("GuiObject") then labelOf(cover) else nameOf(cover)} is in front of it.`) end
	-- A press that something else took must not be told as done.
	local reached, listening = false, {}
	local function listen(part)
		if not part:IsA("GuiObject") then return end
		table.insert(listening, part.InputBegan:Connect(function(input)
			if input.UserInputType == Enum.UserInputType.MouseButton1 or input.UserInputType == Enum.UserInputType.Touch then reached = true end
		end))
		if part:IsA("GuiButton") then table.insert(listening, part.Activated:Connect(function() reached = true end)) end
	end
	listen(object)
	for _, part in object:GetDescendants() do listen(part) end
	local ok, problem = pcall(function()
		click(best.X + inset.X, best.Y + inset.Y)
		local left = 0.3
		while not reached and left > 0 do left -= frame() end
	end)
	for _, connection in listening do connection:Disconnect() end
	if not ok then error(problem, 0) end
	if not reached then fail(`{labelOf(object)} did not take the press.`) end
end

---------------------------------------------------------------- what an act changed

-- What happened to the world since `watchWorld`, without what was moving or changing by itself.
local function worldChanges()
	local old, restless, fresh = watch.old, watch.restless, watch.fresh
	local now, list, told = surroundings(), {}, {}
	local root = body()
	if not root then return list end
	local function tell(title, words)
		local line = title .. " " .. words
		if #list < 4 and not told[line] then
			told[line] = true
			table.insert(list, line)
		end
	end
	for part, was in old do
		if restless[part] or (habits[part] or 0) >= HABIT then continue end
		local is = now[part]
		if not is then
			if not part:IsDescendantOf(workspace) then tell(was.title, "is gone") end
			continue
		end
		if is.clear >= 0.95 and was.clear < 0.95 then tell(was.title, "became invisible")
		elseif was.clear >= 0.95 and is.clear < 0.95 then tell(is.title, "became visible") end
		if is.lit ~= was.lit and is.lit ~= nil then tell(was.title, if is.lit then "lit up" else "went out") end
		if is.color ~= was.color then tell(was.title, `changed colour from {string.lower(was.color)} to {string.lower(is.color)}`) end
		if is.material ~= was.material then tell(was.title, if is.material == "Neon" then "started to glow" elseif was.material == "Neon" then "stopped glowing" else `changed from {was.material} to {is.material}`) end
		local moved = is.at - was.at
		if moved.Magnitude > 0.4 then
			local up = math.abs(moved.Y) > flat(moved).Magnitude
			tell(was.title, `moved {string.format("%.1f", moved.Magnitude)} studs{if up then if moved.Y > 0 then " up" else " down" else ""}`)
		elseif is.turn:Dot(was.turn) < 0.985 then tell(was.title, "turned") end
		if is.solid ~= was.solid then tell(was.title, if is.solid then "is solid now" else "can be walked through now") end
	end
	for part, is in now do
		-- Walking brings other parts into reach. Only what was not in the game before has appeared.
		if not old[part] and is.clear < 0.95 and fresh[part] then tell(is.title, "appeared") end
	end
	return list
end

local function snapshot()
	local values, bag = {}, {}
	for _, stat in stats() do values[stat[1]] = stat[2] end
	for _, tool in tools() do bag[tool] = tool.Name end
	local _, humanoid = body()
	local buttons, texts = interface()
	local lines = {}
	for _, button in buttons do
		if button.role == "button" and button.state ~= "scrolled out of view" then lines[button.name] = true end
	end
	for _, text in texts do lines[text.name] = true end
	local creatures = {}
	local root = body()
	if root then
		for _, part in workspace:GetPartBoundsInRadius(root.Position, WORLD_REACH) do
			local creature, life = creatureOf(part)
			if creature and creature ~= player.Character then creatures[life] = { name = nameOf(creature), health = life.Health } end
		end
	end
	return { seat = humanoid and humanoid.SeatPart, values = values, bag = bag, health = humanoid and humanoid.Health or 0, lines = lines, creatures = creatures }
end

local function changes(before)
	local after, words = snapshot(), {}
	if question then table.insert(words, `Roblox's own window is open; only the person can answer it: "{clean(question, 160)}"`) end
	if after.seat ~= before.seat then
		table.insert(words, if after.seat then `the character is now sitting on {seatName(after.seat)}` else "the character is no longer sitting")
	end
	for name, value in after.values do
		if before.values[name] ~= value then table.insert(words, `{name} went from {before.values[name] or "nothing"} to {value}`) end
	end
	for tool, name in after.bag do
		if not before.bag[tool] then table.insert(words, `got {name}`) end
	end
	for tool, name in before.bag do
		if not after.bag[tool] then table.insert(words, `no longer has {name}`) end
	end
	if math.abs(after.health - before.health) >= 1 then
		table.insert(words, `health went from {math.round(before.health)} to {math.round(after.health)}`)
	end
	for life, was in before.creatures do
		if was.health > 0 and life.Health <= 0 then table.insert(words, `{was.name} died`)
		elseif was.health - life.Health >= 1 then table.insert(words, `the health of {was.name} went from {math.round(was.health)} to {math.round(life.Health)}`) end
	end
	local fresh = 0
	for line in after.lines do
		-- A running clock is not a result.
		if not string.match(line, "^%d+:%d%d$") and not before.lines[line] and fresh < 3 then
			fresh += 1
			table.insert(words, `the screen now shows "{line}"`)
		end
	end
	if fresh == 0 then
		for line in before.lines do
			if not after.lines[line] and not string.match(line, "^%d+:%d%d$") and fresh < 2 then
				fresh += 1
				table.insert(words, `the screen no longer shows "{line}"`)
			end
		end
	end
	for _, line in worldChanges() do table.insert(words, line) end
	return if #words > 0 then " " .. string.upper(string.sub(words[1], 1, 1)) .. string.sub(table.concat(words, "; "), 2) .. "." else ""
end

---------------------------------------------------------------- the acts themselves

local acts = {}

local function needThing(action)
	local thing = action.ref and byRef[action.ref]
	if not thing or not thing:IsDescendantOf(game) then fail("That is no longer in the game.") end
	return thing
end

-- Jumps out of a seat, the way a player does. Says what the character sat on.
local function getUp()
	local root, humanoid = alive()
	if not humanoid.Sit then return nil end
	local seat, left = humanoid.SeatPart, 2
	while humanoid.Sit do
		if left <= 0 then fail("The character cannot get up from its seat.") end
		left -= frame({ keys = { "Space" } })
		root, humanoid = alive()
	end
	-- Land first: a jump is no place to start walking from.
	local air = 1.5
	while air > 0 and humanoid.FloorMaterial == Enum.Material.Air do
		air -= frame()
		root, humanoid = alive()
	end
	return if seat then titleOf(seat) else "the seat"
end

-- Walks off what the seat belongs to when the character still stands on it. Stays up there when it is high.
local function stepOff(seat)
	local ride = seat and seat:FindFirstAncestorWhichIsA("Model")
	local floor = floorUnder(alive())
	if not ride or not floor or not floor:IsDescendantOf(ride) then return end
	local from = alive().Position
	local middle, size = bounds(ride)
	local wide = extent(middle, size)
	local spots = {}
	for _, way in { Vector3.xAxis, -Vector3.xAxis, Vector3.zAxis, -Vector3.zAxis } do
		local spot = from + way * (math.abs((middle.Position + way * wide / 2 - from):Dot(way)) + 4)
		local hit = ground(spot, { player.Character, ride })
		if hit and from.Y - hit.Position.Y < 15 then table.insert(spots, hit.Position) end
	end
	table.sort(spots, function(one, other) return flat(one - from).Magnitude < flat(other - from).Magnitude end)
	for _, spot in spots do
		local function off(root) return flat(spot - root.Position).Magnitude < 1.5 end
		if steer(function() return spot end, off, false) then break end
	end
	local air = 1.5
	while air > 0 and select(2, alive()).FloorMaterial == Enum.Material.Air do air -= frame() end
end

-- Runs through a thing that reacts to being touched, such as a coin, a pad or a seat.
local function walkInto(thing)
	goNear(thing, 3)
	markRestless()
	local function there(root, humanoid)
		return not thing:IsDescendantOf(workspace) or distanceTo(thing, root) < 1.6 or humanoid.SeatPart == thing
	end
	return steer(function() return bounds(thing) and bounds(thing).Position or alive().Position end, there, false)
end

-- Sits down on one seat. A seat only takes someone who comes to it.
local function sitOn(seat, name)
	if onTop(seat)(alive()) then
		local off, start, left = flat(workspace.CurrentCamera.CFrame.LookVector) * 20, alive().Position, 2
		steer(function() return start + off end, function(root)
			left -= 1 / 60
			return left <= 0 or flat(root.Position - start).Magnitude > 7
		end, false)
	end
	local function sits()
		-- The server seats the character a moment after the touch.
		for _ = 1, 60 do
			if select(2, alive()).Sit then return true end
			frame()
		end
		return false
	end
	local touched = walkInto(seat)
	if touched and sits() then return `Now sitting on {name}.` end
	-- One that hangs or stands higher is touched from above.
	-- It can take the character late, in the middle of that jump, so how it ends is what counts.
	local over = leapOnto(seat)
	if (over or touched) and sits() then return `Now sitting on {name}.` end
	fail(if touched then `Touched {name}, but the character did not sit down.` else `Could not reach {name}.`)
end

acts["move-to"] = function(action)
	getUp()
	if action.to and not action.ref then
		local goal = Vector3.new(action.to[1], action.to[2], action.to[3])
		local function arrived(root) return flat(goal - root.Position).Magnitude < 2.5 and math.abs(goal.Y - root.Position.Y) < 8 end
		if travel(function() return goal end, arrived) then return "Reached that point." end
		fail(`No way to walk there. Stopped {math.round((goal - alive().Position).Magnitude)} studs away.`)
	end
	local thing = needThing(action)
	if thing:IsA("GuiObject") then fail("That is on the screen, not in the world.") end
	if thing:IsA("BasePart") and not thing.CanCollide then
		local name = nameOf(thing)
		if walkInto(thing) then return `Walked through {name}.` end
	else
		local already = distanceTo(thing, alive()) <= 6
		if already or goNear(thing, 6) then
			local inside = around(alive()) == thing
			local room = not inside and #rooms(thing) > 0
			return `{if already then "Already" else "Now"} {if inside then "inside" else "next to"} {placeOf(thing)}.{if room then " It has room inside: use goes in." else ""}`
		end
	end
	fail(`Could not find a way to {placeOf(thing)}. Stopped {math.round(distanceTo(thing, alive()))} studs away.`)
end

acts.jump = function(action)
	local wanted, sat = action.ref and byRef[action.ref], select(2, alive()).SeatPart
	local seat = getUp()
	-- Naming what it sits on means to get off that, not to climb back onto it.
	if seat and (not wanted or (sat and (sat == wanted or sat:IsDescendantOf(wanted)))) then
		stepOff(sat)
		local floor = floorUnder(alive())
		return `Got up from {seat}.{if floor then ` Now standing on {titleOf(floor)}.` else ""}`
	end
	local up = if seat then `Got up from {seat}. ` else ""
	local root, humanoid = alive()
	if not action.ref then
		local waited = 0
		while humanoid.FloorMaterial == Enum.Material.Air and humanoid:GetState() ~= Enum.HumanoidStateType.Swimming and waited < 3 do
			waited += frame()
			root, humanoid = alive()
		end
		-- Right after the character enters, its controls may not listen yet: hold the key until it rises.
		local start, top, held = root.Position.Y, 0, 0
		while held < 0.15 or (top < 0.5 and held < 2) do
			held += frame({ keys = { "Space" } })
			root = alive()
			top = math.max(top, root.Position.Y - start)
		end
		-- A jump is over when the character has landed. Low gravity or a deep fall may take longer.
		local flown = 0
		while flown < 3 do
			flown += frame()
			root, humanoid = alive()
			top = math.max(top, root.Position.Y - start)
			if humanoid.FloorMaterial ~= Enum.Material.Air and root.AssemblyLinearVelocity.Y < 1 and (top > 1 or flown > 0.7) then break end
		end
		if top > 1 then
			if humanoid.FloorMaterial == Enum.Material.Air then return "Jumped and is still in the air." end
			local floor = floorUnder(root)
			return if floor then `Jumped and landed on {titleOf(floor)}.` else "Jumped and landed."
		end
		fail("The character did not leave the ground. This game may not allow jumping here.")
	end
	local thing = needThing(action)
	reachable(thing)
	local top, short = summit(thing)
	local there = onTop(top)
	-- It is told when that is not the highest part of it.
	local standing = if short then `standing on {titleOf(top)} of {nameOf(thing)}, {math.round(short)} studs below its highest part, to which it found no way.` else `standing on {nameOf(thing)}.`
	if there(root, humanoid) then return `{up}{if seat then "Now" else "Already"} {standing}` end
	if travel(function() return above(top) end, there) and stays(top) then return `{up}Now {standing}` end
	if distanceTo(thing, alive()) > 10 then goNear(thing, 8) end
	for _ = 1, 3 do
		if leapOnto(top) and stays(top) then return `{up}Now {standing}` end
		-- Step back for a run-up.
		local away = alive().Position - bounds(top).Position
		local memory, left = {}, 0.5
		while left > 0 do left -= frame({ keys = walkKeys(flat(away), memory) }) end
	end
	root = alive()
	local frame, size = bounds(top)
	fail(`{up}Could not get onto {nameOf(thing)}. Its top is {math.round(frame.Position.Y + extent(frame, size).Y / 2 - feet(root, humanoid))} studs higher and it is {math.round(distanceTo(thing, root))} studs away.`)
end

acts.look = function(action)
	alive()
	if action.ref then
		local thing = needThing(action)
		reachable(thing)
		if turnTo(function() return flat(bounds(thing).Position - alive().Position) end, 0.09) then return `Facing {placeOf(thing)}.` end
	else
		-- Turning by a guess would be told as if it had been asked for.
		local degrees, from = action.amount or 0, heading()
		if degrees == 0 then fail("It needs an item to look at, or in amount the degrees to turn, such as 180 to turn around.") end
		local look = CFrame.Angles(0, -math.rad(degrees), 0) * flat(workspace.CurrentCamera.CFrame.LookVector)
		if turnTo(function() return look end, 0.09) then return `Turned {math.abs(math.round(degrees))} degrees {if degrees > 0 then "right" else "left"}, from facing {from} to facing {heading()} degrees.` end
	end
	fail("This game controls the camera itself, so it did not turn.")
end

local KEYS = { One = "1", Two = "2", Three = "3", Four = "4", Five = "5", Six = "6", Seven = "7", Eight = "8", Nine = "9", Zero = "0",
	Return = "Enter", LeftShift = "ShiftLeft", LeftControl = "ControlLeft" }

-- The prompts that the screen shows. Of several on one key it is these that the key sets off.
local shown = {}
game:GetService("ProximityPromptService").PromptShown:Connect(function(prompt) shown[prompt] = true end)
game:GetService("ProximityPromptService").PromptHidden:Connect(function(prompt) shown[prompt] = nil end)

local function inFrontOf(prompt)
	if shown[prompt] then return nil end
	for other in shown do
		if other.Exclusivity ~= Enum.ProximityPromptExclusivity.AlwaysShow and other.KeyboardKeyCode == prompt.KeyboardKeyCode then return other end
	end
	return nil
end

local function usePrompt(prompt)
	if not prompt.Enabled then fail("That cannot be used right now.") end
	local fired = false
	local connection = prompt.Triggered:Connect(function() fired = true end)
	local name = nameOf(prompt)
	local ok, problem = pcall(function()
		local other
		for attempt = 1, 3 do
			if not goNear(prompt, math.max(prompt.MaxActivationDistance * 0.7 / attempt, 2)) and distanceTo(prompt, alive()) > prompt.MaxActivationDistance then
				fail(`Could not get close enough to {name}. Stopped {math.round(distanceTo(prompt, alive()))} studs away.`)
			end
			turnTo(function() return flat(bounds(prompt).Position - alive().Position) end, 0.4)
			rest(0.2)
			other = inFrontOf(prompt)
			if not other then
				markRestless()
				local key = prompt.KeyboardKeyCode.Name
				local left = prompt.HoldDuration + 0.25
				while left > 0 and not fired and not inFrontOf(prompt) do left -= frame({ keys = { KEYS[key] or key } }) end
				rest(0.1)
				if fired then return end
			end
		end
		if other then fail(`{name} was not used, because {nameOf(other)} is in front of it.`) end
		fail(`{name} did not react to its key.`)
	end)
	connection:Disconnect()
	if not ok then error(problem, 0) end
	return if prompt.ActionText ~= "" then `Used {placeOf(prompt)}: {clean(prompt.ActionText, 60)}.` else `Used {name}.`
end

-- Where a thing can be clicked on the screen, clear of the interface, or nil.
local function screenPoint(thing)
	local at, visible = workspace.CurrentCamera:WorldToViewportPoint(bounds(thing).Position)
	if not visible then return nil end
	local inset = GuiService:GetGuiInset()
	local free = clearest({ Vector2.new(at.X - inset.X, at.Y - inset.Y) }, function(spot)
		for _, above in player:FindFirstChildOfClass("PlayerGui"):GetGuiObjectsAtPosition(spot.X, spot.Y) do
			if above:IsA("GuiButton") or above.Active then return above end
		end
		return nil
	end)
	return if free then at else nil
end

local function useDetector(detector)
	local fired, name = false, nameOf(detector)
	local connection = detector.MouseClick:Connect(function() fired = true end)
	local ok, problem = pcall(function()
		for attempt = 1, 3 do
			if not goNear(detector, math.min(detector.MaxActivationDistance * 0.7, 14) / attempt) and distanceTo(detector, alive()) > detector.MaxActivationDistance then
				fail(`Could not get close enough to {name}.`)
			end
			turnTo(function() return flat(bounds(detector).Position - alive().Position) end, 0.15)
			rest(0.15)
			local at = screenPoint(detector)
			if at then click(at.X, at.Y) rest(0.15) end
			if fired then return end
		end
		fail(`{name} did not react to a click.`)
	end)
	connection:Disconnect()
	if not ok then error(problem, 0) end
	return `Clicked {name}.`
end

acts.press = function(action)
	local object = needThing(action)
	if not object:IsA("GuiObject") then return acts.use(action) end
	local name = labelOf(object)
	pressOn(object)
	return `Pressed {name}.`
end

acts.use = function(action)
	alive()
	local _, holding = tools()
	local thing = if action.ref then needThing(action) else holding
	if not thing then fail("The character holds nothing to use.") end
	if thing:IsA("GuiObject") then
		if not thing:IsA("GuiButton") and not thing:IsA("TextBox") then fail("That is only text on the screen.") end
		return acts.press(action)
	end
	local _, humanoid = alive()
	if humanoid.Sit then
		if humanoid.SeatPart and (thing == humanoid.SeatPart or humanoid.SeatPart:IsDescendantOf(thing)) then return `Already sitting on {nameOf(thing)}.`, true end
		if thing ~= holding then getUp() end
	end
	local target = thing ~= holding and holding and thing:IsA("Model") and thing:FindFirstChildOfClass("Humanoid") and thing
	if target then
		if not goNear(target, 5) then fail(`Could not get close to {nameOf(target)}.`) end
		turnTo(function() return flat(bounds(target).Position - alive().Position) end, 0.2)
		thing = holding
	end
	if thing == holding then
		local fired = false
		local connection = thing.Activated:Connect(function() fired = true end)
		local view, inset, places = workspace.CurrentCamera.ViewportSize, GuiService:GetGuiInset(), {}
		for _, spot in { { 0.5, 0.42 }, { 0.3, 0.3 }, { 0.7, 0.3 }, { 0.5, 0.15 }, { 0.5, 0.7 } } do
			table.insert(places, Vector2.new(view.X * spot[1] - inset.X, view.Y * spot[2] - inset.Y))
		end
		local gui = player:FindFirstChildOfClass("PlayerGui")
		local at = clearest(places, function(at)
			for _, above in gui:GetGuiObjectsAtPosition(at.X, at.Y) do
				if above:IsA("GuiButton") or above.Active then return above end
			end
			return nil
		end)
		if not at then fail(`There is no free place on the screen to use {thing.Name}.`) end
		click(at.X + inset.X, at.Y + inset.Y)
		connection:Disconnect()
		if fired then return if target then `Used {thing.Name} on {nameOf(target)}.` else `Used {thing.Name}.`, target == nil end
		fail(`{thing.Name} did not react.`)
	end
	if thing:IsA("ProximityPrompt") then return usePrompt(thing) end
	if thing:IsA("ClickDetector") then return useDetector(thing) end
	if thing:IsA("Tool") then
		if thing.Parent == player:FindFirstChildOfClass("Backpack") then return acts.equip(action), true end
		steer(function() return bounds(thing).Position end, function() return thing.Parent == player.Character or thing:IsDescendantOf(player) end, false)
		if thing:IsDescendantOf(workspace) and thing.Parent ~= player.Character then
			goNear(thing, 3)
			steer(function() return bounds(thing).Position end, function() return thing.Parent == player.Character or thing:IsDescendantOf(player) end, false)
		end
		if thing.Parent == player.Character or thing:IsDescendantOf(player) then return `Picked up {thing.Name}.`, true end
		fail(`Could not pick up {thing.Name}.`)
	end
	local control = setsOff(thing)
	local whole = thing:IsA("Model") and not thing:FindFirstChildOfClass("Humanoid")
	-- What one steers is got into at its wheel, not by standing in it.
	local wheel = whole and not control and seatIn(thing, "VehicleSeat", alive().Position)
	if wheel then return sitOn(wheel, nameOf(thing)), true end
	local inside = goInside(thing)
	if inside then return inside, true end
	if control and control:IsA("ProximityPrompt") then return usePrompt(control) end
	if control then return useDetector(control) end
	if thing:IsA("Seat") or thing:IsA("VehicleSeat") then return sitOn(thing, titleOf(thing)), true end
	local seat, seats
	if whole then
		seat, seats = seatIn(thing, "Seat", alive().Position, true)
		if seats == 0 then seat, seats = seatIn(thing, "VehicleSeat", alive().Position, true) end
	end
	if seat then return sitOn(seat, nameOf(thing)), true end
	if seats and seats > 0 then fail(`Every seat of {nameOf(thing)} is taken.`) end
	-- Doors, coins and pads react to being touched.
	local name = nameOf(thing)
	if not walkInto(thing) then fail(`Could not reach {name}.`) end
	local _, humanoid = body()
	if humanoid and humanoid.Sit then return `Now sitting on {name}.`, true end
	return `Walked into {name}.`, not thing:IsDescendantOf(workspace)
end

local slots = setmetatable({}, { __mode = "k" })

acts.equip = function(action)
	alive()
	local tool = needThing(action)
	if not tool:IsA("Tool") then fail("That is not a tool.") end
	local function inHand() return tool.Parent == player.Character end
	if inHand() then return `Already holding {tool.Name}.` end
	if not tool:IsDescendantOf(player) then fail("That tool is not in the backpack.") end
	local list = tools()
	local order = {}
	if slots[tool] then table.insert(order, slots[tool]) end
	local place = table.find(list, tool)
	if place and place <= 10 then table.insert(order, place) end
	for slot = 1, math.min(#list, 10) do
		if not table.find(order, slot) then table.insert(order, slot) end
	end
	for _, slot in order do
		rest(0.08, { keys = { tostring(slot % 10) } })
		local left = 0.5
		while left > 0 and not inHand() do left -= frame() end
		local _, now = tools()
		if now then slots[now] = slot end
		if inHand() then return `Now holding {tool.Name}.` end
	end
	fail(`{tool.Name} did not come into the hand.`)
end

acts.type = function(action)
	local box = needThing(action)
	if not box:IsA("TextBox") then fail("That is not a text field.") end
	if private(box) then fail("That field is private. The person has to fill it in.") end
	pressOn(box)
	for _ = 1, 20 do
		if box:IsFocused() then break end
		frame()
	end
	if not box:IsFocused() then fail("The text field did not open.") end
	if box.Text ~= "" and not box.ClearTextOnFocus then
		frame({ keys = { "End" } })
		for _ = 1, math.min(#box.Text, 200) do
			frame({ keys = { "Backspace" } })
			frame()
		end
	end
	frame({ text = action.text or "" })
	rest(0.1)
	local text = clean(box.Text, 60)
	rest(0.06, { keys = { "Enter" } })
	return `Typed "{text}".`
end

---------------------------------------------------------------- driver

local running, before

-- The character enters a moment after Play starts, and again after a death.
local ENTRY_SECONDS = 10
local function awaitCharacter()
	local waited = 0
	while not body() do
		if waited > ENTRY_SECONDS then fail("The game has not given the player a character.") end
		waited += frame()
	end
	before = snapshot()
	watchWorld()
end

-- Waits for the answer of the game to an act, and says what is different then.
-- `plain` acts say themselves whether they worked; a click or a key only shows by what changes.
local function effect(act, plain)
	-- The server needs a moment to answer what the act set off.
	if act ~= "look" and act ~= "move-to" then rest(0.45) end
	local seen = changes(before)
	if plain or (act ~= "press" and act ~= "use") then return seen end
	local left = 0.8
	while seen == "" and left > 0 do
		rest(0.15)
		left -= 0.15
		seen = changes(before)
	end
	return if seen == "" then " No change is visible on the screen or near the player." else seen
end

local function begin(action)
	local act = acts[action.act]
	if not act then return { done = true, ok = false, say = "The game cannot do that." } end
	before = snapshot()
	watchWorld()
	running = coroutine.create(function()
		local ok, words, plain = pcall(function()
			if action.act ~= "press" and action.act ~= "type" then awaitCharacter() end
			return act(action)
		end)
		if not ok then
			if type(words) ~= "table" then error(words, 0) end
			return { done = true, ok = false, say = words.words .. changes(before) }
		end
		return { done = true, ok = true, say = words .. effect(action.act, plain) }
	end)
	return {}
end

local function step(dt)
	if not running then return { done = true, ok = false, say = "Nothing is running." } end
	-- Nothing an act does shows this early. What moves now moves by itself.
	watch.frames += 1
	if watch.frames == 4 then markRestless() end
	local ok, out = coroutine.resume(running, dt)
	if not ok then
		running = nil
		return { done = true, ok = false, say = "The game stopped this: " .. clean(out, 160) }
	end
	if out.done then
		running = nil
		if watch.added then watch.added:Disconnect() end
	end
	return out
end

return function(name, text, asked, guard)
	question, guarded = asked, guard == true
	local value = HttpService:JSONDecode(text)
	local result
	if name == "observe" then result = observe()
	elseif name == "begin" then result = begin(value)
	elseif name == "step" then result = step(value.dt)
	elseif name == "cancel" then
		running = nil
		result = { state = (describe()) }
	else error("unknown call") end
	return HttpService:JSONEncode(result)
end
