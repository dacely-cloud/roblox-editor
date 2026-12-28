-- ProceduralModel: contents made by a generator module (create.roblox.com/docs/
-- parts/procedural-models, reference/engine/classes/ProceduralModel).
--
-- A model is due when what its generator is given no longer matches what its
-- contents were made for: the size at a scale of one, the generator's
-- attributes, its source. That state is kept with the contents, so a clone
-- made elsewhere, or a place saved before its models were ready, generates
-- when it comes into the DataModel.
local rs = ...
local M = {}

local BUDGET, NESTED_FIRST = rs.budget, 64
local TYPE = "ProceduralModel"

-- model -> { model, due, thread, forced, waiters, conns, generator, gone }
local states = {}
-- Only a forced OnGenerate must finish its geometry within the current
-- call. Loading the module and ordinary generation can still yield.
local generating = setmetatable({}, { __mode = "k" })
M.generating = generating
local slice_from = 0

local function text_of(v)
	if type(v) == "number" then return string.format("%.9g", v) end
	return typeof(v) .. ":" .. tostring(v)
end

local function unit_size(model)
	return model.Size / model:GetScale()
end

-- What the contents of `model` depend on; `names`: the attributes its
-- generator declares (nil: every attribute counts).
local function inputs(model, names)
	local size = unit_size(model)
	local out = { string.format("%.3f %.3f %.3f", size.X, size.Y, size.Z) }
	local attributes = model:GetAttributes()
	if not names then
		names = {}
		for name in attributes do table.insert(names, name) end
		table.sort(names)
	end
	for _, name in names do
		local v = attributes[name]
		table.insert(out, name .. "=" .. (if v == nil then "" else text_of(v)))
	end
	table.insert(out, rs.source_key(model.Generator))
	return table.concat(out, "\n")
end

local function made_for(model)
	local folder = model:FindFirstChildOfClass("GeneratedFolder")
	local kept = folder and rs.made_for(folder)
	if kept then
		local http = game:GetService("HttpService")
		local ok, t = pcall(http.JSONDecode, http, kept)
		if ok and type(t) == "table" then return t, folder end
	end
	return nil, folder
end

local function keep(model, folder, names)
	rs.set_made_for(folder, game:GetService("HttpService"):JSONEncode({ names = names or false, inputs = inputs(model, names) }))
end

local function wake(state)
	local ok = state.model.GenerationError == "" and not state.gone
	local waiters = state.waiters
	state.waiters = {}
	for _, thread in waiters do task.spawn(thread, ok) end
end

local function stop(state)
	local thread = state.thread
	state.thread, state.forced = nil, false
	if thread then pcall(task.cancel, thread) end
	if state.results then
		state.results:Destroy()
		state.results = nil
	end
end

-- Whether the contents are out of date.
local function refresh(state)
	if state.filling then return end
	local model = state.model
	if state.replicated or model.Generator == nil then
		stop(state)
		state.due = false
		return
	end
	-- Moving an already tracked model under an Actor also stops generation.
	if model:FindFirstAncestorWhichIsA("Actor") then
		stop(state)
		state.due = false
		if not state.in_actor then
			state.in_actor = true
			local msg = "ProceduralModel cannot evaluate inside of an Actor."
			rs.set_error(model, msg)
			rs.warn(model:GetFullName() .. ": " .. msg)
			wake(state)
		end
		return
	elseif state.in_actor then
		state.in_actor = false
		rs.set_error(model, "")
	end
	local kept = made_for(model)
	if state.thread then
		-- (changed while it was being made: from the start again)
		if inputs(model, nil) ~= state.started_for then
			stop(state)
			state.due = true
		end
	else
		state.due = kept == nil or inputs(model, kept.names or nil) ~= kept.inputs
	end
	if state.due then rs.set_busy() end
end

local function depth_of(model)
	local n, at = 0, model.Parent
	while at do n, at = n + 1, at.Parent end
	return n
end

local function watch(state)
	local model = state.model
	local function changed() refresh(state) end
	local function follow_generator()
		if state.source then
			for _, c in state.source do c:Disconnect() end
		end
		local generator = model.Generator
		state.source = {}
		if generator then
			for _, name in { "Source", "Sandboxed", "Capabilities" } do
				local ok, signal = pcall(generator.GetPropertyChangedSignal, generator, name)
				if ok then
					table.insert(state.source, signal:Connect(function()
						rs.forget_module(generator)
						refresh(state)
					end))
				end
			end
		end
	end
	follow_generator()
	state.conns = {
		model:GetPropertyChangedSignal("Size"):Connect(changed),
		model:GetPropertyChangedSignal("Generator"):Connect(function()
			follow_generator()
			refresh(state)
		end),
		model.AttributeChanged:Connect(changed),
		model.AncestryChanged:Connect(changed),
	}
end

local function track(model)
	local state = states[model]
	if state then return state end
	state = { model = model, due = false, waiters = {}, replicated = rs.from_server(model) }
	states[model] = state
	if state.replicated then return state end
	watch(state)
	-- Contents that came without a record of what they were made for (a place
	-- saved elsewhere) are taken as they are.
	local kept, folder = made_for(model)
	if not kept and folder and #folder:GetChildren() > 0 and model.Generator then keep(model, folder, nil) end
	refresh(state)
	return state
end

local function untrack(model)
	local state = states[model]
	if not state then return end
	states[model] = nil
	state.gone = true
	stop(state)
	for _, list in { state.conns or {}, state.source or {} } do
		for _, c in list do c:Disconnect() end
	end
	wake(state)
end

-- The results at the model's place and scale, in its GeneratedFolder.
local function put(state, results, primary, names)
	local model = state.model
	local pivot, scale = model:GetPivot(), model:GetScale()
	local old = model.PrimaryPart
	local folder = model:FindFirstChildOfClass("GeneratedFolder")
	local whole = Instance.new("Model")
	whole.WorldPivot = CFrame.identity
	for _, child in results:GetChildren() do child.Parent = whole end
	if primary and primary:IsDescendantOf(whole) then whole.PrimaryPart = primary else primary = nil end
	if scale ~= 1 then whole:ScaleTo(scale) end
	whole:PivotTo(pivot)
	-- Stage the complete result, including the pivot and scale, before
	-- replacing the previous generation. No half-filled folder is visible.
	for _, child in whole:GetChildren() do child.Parent = results end
	results.Name = "Generated"
	keep(model, results, names)
	if folder then
		if old and old:IsDescendantOf(folder) then model.PrimaryPart = nil end
		folder:Destroy()
	end
	results.Parent = model
	if primary then model.PrimaryPart = primary elseif not model.PrimaryPart then model.WorldPivot = pivot end
	whole:Destroy()
	for _, d in results:QueryDescendants(TYPE) do track(d) end
end

local function finish(state, err, results, primary, names)
	state.thread = nil
	state.due = false
	state.forced = false
	if err then
		-- "the contents of the ProceduralModel are replaced with an error state
		-- placeholder": its look is not published (a red box of the model's size
		-- here).
		results = Instance.new("GeneratedFolder")
		local box = Instance.new("Part")
		box.Name = "GenerationError"
		box.Size = unit_size(state.model)
		box.Anchored, box.CanCollide, box.CanQuery, box.CanTouch = true, false, false, false
		box.Color, box.Transparency = Color3.fromRGB(255, 60, 60), 0.6
		box.Parent = results
	end
	put(state, results, primary, names)
	rs.set_error(state.model, err or "")
	wake(state)
end

local function run(state, module)
	local model, generator = state.model, state.model.Generator
	if type(module) ~= "table" or type(module.OnGenerate) ~= "function" then
		return finish(state, `{generator:GetFullName()} must return a table with an OnGenerate function`)
	end
	local declared = module.Attributes
	if declared ~= nil and type(declared) ~= "table" then
		return finish(state, "ProceduralModel Attributes isn't a table")
	end
	local names
	if declared then
		names = {}
		-- Validate every key and value before writing any missing defaults.
		for name, default in next, declared do
			if type(name) ~= "string" then
				return finish(state, "ProceduralModel Attributes contains a non-string key")
			end
			local ok, why = pcall(rs.validate_default, name, default)
			if not ok then return finish(state, tostring(why)) end
			table.insert(names, name)
		end
		table.sort(names)
		state.filling = true
		local ok, why = pcall(function()
			for _, name in names do
				if model:GetAttribute(name) == nil then model:SetAttribute(name, declared[name]) end
			end
		end)
		state.filling = false
		if not ok then return finish(state, tostring(why)) end
	end
	state.started_for = inputs(model, nil)
	local attributes = model:GetAttributes()
	if names then
		for name in attributes do
			if declared[name] == nil then attributes[name] = nil end
		end
	end
	local results = Instance.new("GeneratedFolder")
	if generator.Sandboxed then
		results.Sandboxed = true
		results.Capabilities = generator.Capabilities
	end
	local params = { Size = unit_size(model), Attributes = attributes }
	function params.Pause()
		if not state.forced and rs.clock() - slice_from > BUDGET then
			task.wait()
		end
	end
	local on_generate = module.OnGenerate
	state.results = results
	local thread = rs.thread(generator, function()
		local count = select("#", on_generate(params, results))
		if count ~= 0 then error(`OnGenerate returned {count} values, expected none`, 0) end
	end)
	state.thread = thread
	generating[thread] = state.forced == true
	local function ended(ok, why)
		if state.thread ~= thread then return end
		state.results = nil
		if not ok then
			results:Destroy()
			return finish(state, tostring(why), nil, nil, names)
		end
		if generator.Sandboxed then
			for _, m in results:GetDescendants() do
				if m:IsA("ModuleScript") then
					m.Sandboxed = true
					m.Capabilities = generator.Capabilities
				end
			end
		end
		finish(state, nil, results, rs.primary_part(results), names)
	end
	local st, why = rs.run_chunk(thread, ended)
	if st ~= 2 then ended(st == 1, why) end
end

local function start(state)
	local generator = state.model.Generator
	if not generator or not generator:IsA("ModuleScript") then
		return finish(state, "ProceduralModel Generator must be a ModuleScript")
	end
	state.due = false
	state.started_for = inputs(state.model, nil)
	local thread = rs.thread(generator, function() return require(generator) end)
	state.thread = thread
	generating[thread] = false
	local function ended(ok, module)
		if state.thread ~= thread then return end
		if not ok then return finish(state, tostring(module)) end
		run(state, module)
	end
	local st, module = rs.run_chunk(thread, ended)
	if st ~= 2 then ended(st == 1, module) end
end

local started = false
local function begin()
	started = true
	local added, removing = rs.class_signals({ TYPE })
	added:Connect(track)
	removing:Connect(untrack)
	for _, model in rs.find_classes({ TYPE }) do
		track(model)
	end
end

-- One frame's generation: outer models first, up to the frame's share of time.
function M.step()
	slice_from = rs.clock()
	if not started then begin() end
	local left = false
	for _ = 1, NESTED_FIRST do
		local due = {}
		for _, state in states do
			if state.due then table.insert(due, { state, depth_of(state.model) }) end
		end
		if #due == 0 then break end
		table.sort(due, function(a, b) return a[2] < b[2] end)
		for _, entry in due do
			if rs.clock() - slice_from > BUDGET then return true end
			if entry[1].due and not entry[1].gone then start(entry[1]) end
		end
	end
	for _, state in states do
		if state.due or state.thread then left = true end
	end
	return left
end

local LM = __rs_lua_methods
local member = __rs_member_check

local function here(model)
	if not started then begin() end
	local state = track(model)
	if not state.replicated then refresh(state) end
	return state
end

local function force(self, editing)
	if generating[coroutine.running()] ~= nil then error("ForceGeneration cannot be called from within OnGenerate", 0) end
	if not self:IsDescendantOf(game) then return false end
	local state = here(self)
	if state.replicated then return self.GenerationError == "" end
	if editing and self.Generator and not state.in_actor then
		rs.forget_module(self.Generator)
		state.due = true
	end
	if not state.due and not state.thread then return self.GenerationError == "" end
	stop(state)
	state.forced = true
	start(state)
	if state.thread then
		-- It waits for something that needs a later frame.
		stop(state)
		state.due = true
		rs.set_busy()
		return false
	end
	return self.GenerationError == ""
end

function LM.ForceGeneration(self)
	member(self, TYPE, "ForceGeneration")
	return force(self, false)
end

-- Editor edits can change the generator outside this VM. Use the same
-- generation path and sandbox, while invalidating its cached module.
function M.generate_in_editor(model)
	local ok = force(model, true)
	return ok, model.GenerationError
end

function LM.WaitForGenerationAsync(self)
	member(self, TYPE, "WaitForGenerationAsync")
	if not self:IsDescendantOf(game) then
		error("ProceduralModel outside the DataModel will not generate, can't wait for generation.", 0)
	end
	local state = here(self)
	if state.replicated or not (state.due or state.thread) then return self.GenerationError == "" end
	table.insert(state.waiters, coroutine.running())
	return coroutine.yield()
end

return M
