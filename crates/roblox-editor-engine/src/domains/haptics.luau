-- Haptics (domains/gui_input.rs loads it beside gui_input.luau):
-- HapticService's motors, HapticEffect's waveforms and what a button's
-- Hover/PressHapticEffect play. The player plays `H.levels()`, the motors'
-- intensity now (gui_input.rs `take_haptics`); headless and on a machine
-- with no controller only the script-visible half runs.
local G, S = ...
local fire, methods, pad_connected = G.fire, S.methods, S.pad_connected
local TYPE, INTERP = Enum.HapticEffectType, Enum.KeyInterpolationMode
local H = { playing = {} }

local MOTORS = { "Large", "Small", "LeftTrigger", "RightTrigger" }
local motors = {}
-- The levels as last handed out, and whether SetMotor or Stop moved them.
local moved = false

local function check(...)
    for i = 1, select("#", ...) do
        if typeof((select(i, ...))) ~= "EnumItem" then error("Unable to cast value to token", 0) end
    end
end
methods["HapticService.IsVibrationSupported"] = function(_, t)
    check(t)
    return pad_connected(t)
end
methods["HapticService.IsMotorSupported"] = function(_, t, motor)
    check(t, motor)
    return pad_connected(t) and (motor == Enum.VibrationMotor.Large or motor == Enum.VibrationMotor.Small)
end
methods["HapticService.SetMotor"] = function(_, t, motor, ...)
    check(t, motor)
    if select("#", ...) == 0 then
        G.log("error", "Error in HapticService:SetMotor no values found for vibration.")
        return
    end
    motors[t.Name .. "/" .. motor.Name] = table.pack(...)
    moved = true
end
methods["HapticService.GetMotor"] = function(_, t, motor)
    check(t, motor)
    local v = motors[t.Name .. "/" .. motor.Name]
    if not v then return end
    return table.unpack(v, 1, v.n)
end

-- The built-in effects: how long each plays in Studio (measured: UIHover
-- 35 ms, UIClick 55, UINotification 0.4 s, collision 0.3, explosion 0.8),
-- and an envelope { seconds, intensity }… of the character the enum's page
-- describes (subtle, crisp, "a large immediate rumble that dies down
-- quickly", "high intensity … lingers"): the intensities are estimates.
local PRESET = {
    [TYPE.UIHover] = { 0, 0.25, 0.035, 0.25 },
    [TYPE.UIClick] = { 0, 0.6, 0.055, 0.6 },
    [TYPE.UINotification] = { 0, 0.6, 0.12, 0.6, 0.14, 0, 0.24, 0, 0.26, 0.8, 0.4, 0.5 },
    [TYPE.GameplayCollision] = { 0, 1, 0.06, 0.8, 0.3, 0 },
    [TYPE.GameplayExplosion] = { 0, 1, 0.25, 1, 0.8, 0 },
}
local waveform = setmetatable({}, { __mode = "k" })
local function same_key(k)
    local out = FloatCurveKey.new(k.Time, k.Value, k.Interpolation)
    if k.Interpolation == INTERP.Cubic then
        out.LeftTangent, out.RightTangent = k.LeftTangent, k.RightTangent
    end
    return out
end
-- (its own copy both ways: editing the array, or a key in it, changes nothing)
local function copy_keys(keys)
    local out = table.create(#keys)
    for i, k in keys do out[i] = same_key(k) end
    return out
end
methods["HapticEffect.SetWaveformKeys"] = function(fx, keys)
    if fx.Type ~= TYPE.Custom then error("Cannot modify non-custom haptic effect!", 0) end
    if type(keys) ~= "table" then error("Variant cast failed", 0) end
    for _, k in keys do
        if typeof(k) ~= "FloatCurveKey" then error("Variant cast failed", 0) end
    end
    local own = copy_keys(keys)
    table.sort(own, function(a, b) return a.Time < b.Time end)
    waveform[fx] = own
end
methods["HapticEffect.GetWaveformKeys"] = function(fx)
    if fx.Type ~= TYPE.Custom then error("HapticEffect.Type is not Custom", 0) end
    return copy_keys(waveform[fx] or {})
end

local function length(fx)
    local preset = PRESET[fx.Type]
    if preset then return preset[#preset - 1] end
    local keys = waveform[fx]
    return keys and #keys > 0 and math.max(keys[#keys].Time, 0) / 1000 or 0
end
-- A key's slope where it carries none: through its neighbours (estimate).
local function slope(keys, i)
    local a, b = keys[math.max(i - 1, 1)], keys[math.min(i + 1, #keys)]
    return b.Time > a.Time and (b.Value - a.Value) / (b.Time - a.Time) or 0
end
local function intensity(fx, at)
    local preset = PRESET[fx.Type]
    if preset then
        for i = 3, #preset, 2 do
            if at <= preset[i] then
                local span = preset[i] - preset[i - 2]
                return preset[i - 1] + (preset[i + 1] - preset[i - 1]) * (at - preset[i - 2]) / span
            end
        end
        return 0
    end
    local keys, ms = waveform[fx], at * 1000
    if not keys or #keys == 0 or ms < keys[1].Time then return 0 end
    for i = 2, #keys do
        local a, b = keys[i - 1], keys[i]
        if ms < b.Time then
            local span = b.Time - a.Time
            local t = (ms - a.Time) / span
            if a.Interpolation == INTERP.Constant then return a.Value end
            if a.Interpolation == INTERP.Linear then return a.Value + (b.Value - a.Value) * t end
            local m0 = (a.RightTangent or slope(keys, i - 1)) * span
            local m1 = (b.LeftTangent or slope(keys, i)) * span
            local t2, t3 = t * t, t * t * t
            return (2 * t3 - 3 * t2 + 1) * a.Value + (t3 - 2 * t2 + t) * m0 + (3 * t2 - 2 * t3) * b.Value + (t3 - t2) * m1
        end
    end
    return keys[#keys].Value
end

methods["HapticEffect.Play"] = function(fx)
    if not fx:IsDescendantOf(game) then return end
    H.playing[fx] = G.time()
end
methods["HapticEffect.Stop"] = function(fx)
    if H.playing[fx] then
        H.playing[fx] = nil
        moved = true
    end
end
function H.step()
    if next(H.playing) == nil then return end
    local now = G.time()
    for fx, from in H.playing do
        if not fx.Looped and now >= from + length(fx) then
            H.playing[fx] = nil
            moved = true
            if fx.Parent then fire(fx, "Ended") end
        end
    end
end

-- GuiButton.HoverHapticEffect plays as the button leaves Idle for Hover,
-- PressHapticEffect as it enters Press.
local button_state = setmetatable({}, { __mode = "k" })
function H.gui_state(button, now)
    if not button:IsA("GuiButton") or not G.is_client() then return end
    local was = button_state[button] or Enum.GuiState.Idle
    if was == now then return end
    button_state[button] = now
    local fx
    if now == Enum.GuiState.Press then
        fx = button.PressHapticEffect
    elseif now == Enum.GuiState.Hover and was == Enum.GuiState.Idle then
        fx = button.HoverHapticEffect
    end
    if fx then methods["HapticEffect.Play"](fx) end
end

-- Where the motors sit in an effect's space, read off the reference page's
-- Position / Radius picture (its axes run -1..1; each side of a pad has a
-- small and a large one, and a PC pad drives one of each).
local PLACE = {
    Large = { Vector3.new(-0.51, -0.58, 0), Vector3.new(0.51, -0.58, 0) },
    Small = { Vector3.new(-0.375, 0.6, 0), Vector3.new(0.375, 0.6, 0) },
    Phone = { Vector3.zero },
}
-- "How broadly that impact effects nearby motors": full at Position, fading
-- to nothing at Radius. The falloff is an estimate: a square, so that the
-- default (centred, Radius 3) reaches a pad's motors almost in full.
local function reach(fx, motor)
    local radius, best = fx.Radius, 0
    if radius <= 0 then return 0 end
    for _, at in PLACE[motor] do
        best = math.max(best, 1 - ((at - fx.Position).Magnitude / radius) ^ 2)
    end
    return best
end

local last = {}
local function put(name, level)
    level = math.clamp(level, 0, 1)
    if level ~= (last[name] or 0) then
        last[name] = level
        return true
    end
    return false
end
-- The motors that changed since the last call: a flat list, for each pad
-- slot with a change { slot, large, small, left trigger, right trigger };
-- slot 0 is the device's own motor (a phone's), whose level is `large`.
-- Effects play on the first connected pad, or on the device without one.
function H.levels()
    if not moved and next(H.playing) == nil then return nil end
    moved = false
    local now, mask = G.time(), G.gamepads()
    local target = 0
    for i = 1, 8 do
        if bit32.btest(mask, bit32.lshift(1, i - 1)) then target = i break end
    end
    local large, small, phone = 0, 0, 0
    for fx, from in H.playing do
        local at, len = now - from, length(fx)
        if fx.Looped and len > 0 then at %= len end
        local v = len > 0 and intensity(fx, at) or 0
        if target == 0 then
            phone = math.max(phone, v * reach(fx, "Phone"))
        else
            large = math.max(large, v * reach(fx, "Large"))
            small = math.max(small, v * reach(fx, "Small"))
        end
    end
    local out = {}
    for i = 0, 8 do
        -- ("Gamepad1 … is internally mapped to the device's respective hardware")
        local pad, change = "Gamepad" .. math.max(i, 1), false
        local lit = if i == 0 then target == 0 else bit32.btest(mask, bit32.lshift(1, i - 1))
        for _, name in MOTORS do
            local set = lit and motors[pad .. "/" .. name]
            local v = set and type(set[1]) == "number" and set[1] == set[1] and set[1] or 0
            if i == 0 then
                v = if name == "Large" then math.max(v, phone) else 0
            elseif i == target then
                if name == "Large" then v = math.max(v, large) elseif name == "Small" then v = math.max(v, small) end
            end
            if put(i .. name, v) then change = true end
        end
        if change then
            table.insert(out, i)
            for _, name in MOTORS do table.insert(out, last[i .. name] or 0) end
        end
    end
    return if #out > 0 then out else nil
end
return H
