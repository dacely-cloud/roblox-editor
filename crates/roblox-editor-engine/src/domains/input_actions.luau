-- The Input Action System (domains/gui_input.rs loads it beside
-- gui_input.luau, which hands it the device's input):
-- InputContext (Enabled, Priority, Sink) > InputAction (Type, Enabled) >
-- InputBinding (KeyCode or Up/Down/Left/Right/Forward/Backward, modifiers,
-- Scale, or a GuiButton held down: UIButton, UIModifier). An action's state
-- starts at its type's zero; Bool actions fire Pressed / Released, every
-- change fires StateChanged(state). Behaviour from create.roblox.com/docs/
-- input/input-action-system and the InputBinding reference; what they leave
-- open is marked as an estimate where it is decided.
local G, S = ...
local fire, svc, isa, f32, tracked = G.fire, S.svc, S.isa, S.f32, S.tracked
local KEY_NONE, local_player = S.KEY_NONE, S.local_player
local methods, get, set = S.methods, S.get, S.set
local KC, T, BT = Enum.KeyCode, Enum.InputActionType, Enum.InputBindingType
local IAS = {}

-- Strong (pruned in IAS.prune when an action is destroyed): inst_value
-- interns userdata in a weak-value table, so with __mode = "k" an action no
-- script held a reference to lost its state at the next collection. A held
-- key read back as nothing (a car game looks its actions up by name each
-- step: the throttle cut out while W was still down).
local action_state = {}
local action_finger = {}
function IAS.has_states()
    return next(action_state) ~= nil
end
-- The context and GUI membership a held press was fired under.
local action_press = {}
-- What each binding has received: seen[key] = 0..1 for a button, a Vector2
-- for a stick, this frame's rate for motion; pos: its pointer position;
-- on: a Bool binding past its PressedThreshold; fired: InputBinding:Fire.
local bindings = {}
local function rec(b)
    local r = bindings[b]
    if not r then
        r = { seen = {} }
        bindings[b] = r
    end
    return r
end

local INACTIVE = Vector2.new(-1, -1)
local function zero_of(t)
    if t == T.Bool then return false end
    if t == T.Direction1D then return 0 end
    if t == T.Direction2D then return Vector2.zero end
    if t == T.Direction3D then return Vector3.zero end
    if t == T.ViewportPosition then return INACTIVE end
    return CFrame.identity
end
local function state_of(a)
    local s = action_state[a]
    if s == nil then return zero_of(a.Type) end
    return s
end
-- "An InputAction registers with its first ancestor InputContext"; one with
-- none belongs to the default context.
local function context_of(a)
    local p = a.Parent
    while p ~= nil and not isa(p, "InputContext") do p = p.Parent end
    return p
end
local function action_live(a)
    if not a.Enabled then return false end
    local c = context_of(a)
    if c ~= nil then return c.Enabled and not G.is_destroyed(c) end
    return a:IsDescendantOf(game)
end
local function under_gui(a)
    local c = context_of(a)
    return c ~= nil and c:FindFirstAncestorWhichIsA("BasePlayerGui") ~= nil
end
local function set_state(a, v)
    local old = state_of(a)
    if old == v then return end
    action_state[a] = v
    if a.Type == T.Bool then
        fire(a, v and "Pressed" or "Released")
    end
    fire(a, "StateChanged", v)
end
-- Lets go of everything the action's bindings hold, ending its state.
local function reset(a)
    action_finger[a] = nil
    for _, b in a:GetChildren() do bindings[b] = nil end
    action_press[a] = nil
    set_state(a, zero_of(a.Type))
end

------------------------------------------------------------ the contexts
-- { ctx, actions = { { a, bindings } } } by Priority, highest first, listed
-- again when the tree or the tracked instances change. (Those of one Priority
-- and a context's actions in the order they were made: an estimate.)
local list, list_rev = {}, nil
IAS.dirty = true
local default_priority
local preferred_dirty = true
local function contexts()
    local rev = G.style_state()
    if IAS.dirty or rev ~= list_rev then
        IAS.dirty, list_rev, preferred_dirty = false, rev, true
        list = {}
        local by_ctx, default = {}, nil
        for c, order in tracked.InputContext do
            if c:IsDescendantOf(game) then
                local e = { ctx = c, order = order, actions = {} }
                by_ctx[c] = e
                list[#list + 1] = e
            end
        end
        for a, order in tracked.InputAction do
            local c = context_of(a)
            local e = by_ctx[c]
            if c == nil and a:IsDescendantOf(game) then
                if not default then
                    default = { order = math.huge, actions = {} }
                    list[#list + 1] = default
                end
                e = default
            end
            if e then
                local bs = {}
                for _, b in a:GetChildren() do
                    if b:IsA("InputBinding") then bs[#bs + 1] = b end
                end
                e.actions[#e.actions + 1] = { a = a, order = order, bindings = bs }
            end
        end
        for _, e in list do table.sort(e.actions, function(x, y) return x.order < y.order end) end
    end
    -- (Priority changes without the tree changing)
    local sorted = true
    for i, e in list do
        if e.ctx then
            e.priority = e.ctx.Priority
        else
            if not default_priority then
                local c = Instance.new("InputContext")
                default_priority = c.Priority
                c:Destroy()
            end
            e.priority = default_priority
        end
        local last = list[i - 1]
        if last and (e.priority > last.priority or e.priority == last.priority and e.order < last.order) then sorted = false end
    end
    if not sorted then
        table.sort(list, function(x, y)
            if x.priority ~= y.priority then return x.priority > y.priority end
            return x.order < y.order
        end)
    end
    return list
end

---------------------------------------------------------------- devices
-- Every key, button or GuiButton held on the device (0..1; the strongest of
-- the pads'), whether or not a binding took it, and when it went down.
local held, order, presses = {}, {}, 0
local pad_values = {}
local ANALOG = { [KC.ButtonL2] = true, [KC.ButtonR2] = true }
-- Thumbstick1Up … Thumbstick2Right: one direction of a stick, 0..1.
local HALF = {}
for n = 1, 2 do
    local stick = KC["Thumbstick" .. n]
    HALF[stick] = {
        { KC[`Thumbstick{n}Up`], "Y", 1 }, { KC[`Thumbstick{n}Down`], "Y", -1 },
        { KC[`Thumbstick{n}Left`], "X", -1 }, { KC[`Thumbstick{n}Right`], "X", 1 },
    }
    for _, h in HALF[stick] do ANALOG[h[1]] = true end
end
local function hold(key, v)
    if v ~= nil and held[key] == nil then
        presses += 1
        order[key] = presses
    end
    held[key] = v
end
local COMPOSITE = { "Up", "Down", "Left", "Right", "Forward", "Backward" }
local function uses(b, key)
    if b.Type == BT.Scriptable then return false end
    if typeof(key) == "Instance" then return b.UIButton == key end
    if b.KeyCode == key then return true end
    for _, k in COMPOSITE do
        if b[k] == key then return true end
    end
    return false
end
-- "Will only trigger the parent InputAction if this input is pressed prior
-- to KeyCode, UIButton, or composite directions"; the two modifiers in
-- either order. (Motion has no press: its modifiers are held.)
local function modified(b, key)
    local at = order[key] or math.huge
    for _, m in { b.PrimaryModifier, b.SecondaryModifier } do
        if m ~= KEY_NONE and not (held[m] and order[m] < at) then return false end
    end
    local ui = b.UIModifier
    return ui == nil or (held[ui] ~= nil and order[ui] < at)
end
local function has_modifier(b, key)
    if typeof(key) == "Instance" then return b.UIModifier == key end
    return b.PrimaryModifier == key or b.SecondaryModifier == key
end

----------------------------------------------------------------- values
-- A stick's magnitude past the Deadzone, over the ResponseCurve (1 as
-- received, up to 10).
local function curved(b, magnitude)
    local zone = b.Deadzone
    if magnitude <= zone.Min then return 0 end
    local range = zone.Max - zone.Min
    local m = if range > 0 then math.min(1, (magnitude - zone.Min) / range) else 1
    return m ^ math.clamp(b.ResponseCurve, 1, 10)
end
local function amount(b, seen, key)
    if key == KEY_NONE then return 0 end
    local v = seen[key]
    if type(v) ~= "number" then return 0 end
    if ANALOG[key] and key ~= KC.ButtonL2 and key ~= KC.ButtonR2 then return curved(b, v) end
    return v
end
local function bool_value(b, r, seen)
    if seen[b.UIButton] then return true end
    local key = b.KeyCode
    local v = seen[key]
    if v == nil or key == KEY_NONE then
        r.on = nil
        return false
    end
    if ANALOG[key] or typeof(v) == "Vector2" then
        -- (a whole stick on a Bool action: how far it is pushed, an estimate
        -- of the "converted value" the docs give a mismatched KeyCode)
        local m = if typeof(v) == "Vector2" then curved(b, v.Magnitude) else amount(b, seen, key)
        if m >= b.PressedThreshold and m > 0 then
            r.on = true
        elseif m <= math.min(b.ReleasedThreshold, b.PressedThreshold) then
            r.on = nil
        end
        return r.on == true
    end
    return type(v) == "number" and v > 0 and not r.motion
end
local function binding_value(t, b, r)
    if r.fired ~= nil then return r.fired end
    local seen = r.seen
    if t == T.Bool then
        return r.pos ~= nil or bool_value(b, r, seen)
    elseif t == T.ViewportPosition then
        return r.pos
    elseif next(seen) == nil then
        return nil
    elseif t == T.Direction1D then
        local v = amount(b, seen, b.Up) - amount(b, seen, b.Down)
        if b.ClampMagnitudeToOne then v = math.clamp(v, -1, 1) end
        return (v + amount(b, seen, b.KeyCode)) * b.Scale
    elseif t == T.Direction2D then
        local v = Vector2.new(amount(b, seen, b.Right) - amount(b, seen, b.Left), amount(b, seen, b.Up) - amount(b, seen, b.Down))
        local whole, motion = seen[b.KeyCode], Vector2.zero
        if typeof(whole) == "Vector2" then
            local m = whole.Magnitude
            if not HALF[b.KeyCode] then
                motion = whole
            elseif m > 0 then
                v += whole.Unit * curved(b, m)
            end
        end
        if b.ClampMagnitudeToOne and v.Magnitude > 1 then v = v.Unit end
        return (v + motion) * b.Vector2Scale * b.Scale
    elseif t == T.Direction3D then
        local v = Vector3.new(amount(b, seen, b.Right) - amount(b, seen, b.Left), amount(b, seen, b.Up) - amount(b, seen, b.Down),
            amount(b, seen, b.Backward) - amount(b, seen, b.Forward))
        if b.ClampMagnitudeToOne and v.Magnitude > 1 then v = v.Unit end
        return v * b.Vector3Scale * b.Scale
    end
    return nil
end
-- The action's bindings together: any for Bool, the sum of directions, the
-- pointer that moved last for a position.
local function evaluate(e)
    local a = e.a
    local t = a.Type
    local value, newest = zero_of(t), -1
    for _, b in e.bindings do
        local r = bindings[b]
        local v = if r then binding_value(t, b, r) else nil
        if v ~= nil then
            if t == T.Bool then
                value = value or v
            elseif t == T.ViewportPosition or t == T.CFrame then
                if (r.at or 0) > newest then value, newest = v, r.at or 0 end
            else
                value += v
            end
        end
    end
    set_state(a, value)
end

---------------------------------------------------------------- dispatch
-- Hands an input on `key` to the bindings that use it, context by context.
-- "A context with Sink enabled consumes input events for its bound KeyCodes
-- at its priority level, blocking those inputs from reaching lower-priority
-- contexts": contexts of the same Priority all get it, and what a lower one
-- held of a sunk input it lets go. Returns whether a context sank it.
-- (A binding whose modifiers aren't held takes nothing: an estimate.)
local function dispatch(key, accept, drop)
    local floor
    for _, c in contexts() do
        if c.ctx == nil or c.ctx.Enabled then
            local sunk = floor ~= nil and c.priority < floor
            local took = false
            for _, e in c.actions do
                local touched = false
                for _, b in e.bindings do
                    if uses(b, key) then
                        local r = bindings[b]
                        if sunk or not e.a.Enabled then
                            if r then touched = drop(r) or touched end
                        elseif accept(b, r) then
                            touched, took = true, true
                        end
                    end
                end
                if touched then evaluate(e) end
            end
            if took and not sunk and c.ctx and c.ctx.Sink then floor = c.priority end
        end
    end
    return floor ~= nil
end
local function forget(key)
    return function(r)
        local had = r.seen[key] ~= nil
        r.seen[key] = nil
        return had
    end
end
-- A button, trigger or stick now at `v` (nil: let go). `free`: nothing took
-- the input before the game's scripts would.
local function button(key, v, free)
    hold(key, v)
    local drop = forget(key)
    if v == nil or not free then
        -- A release reaches whoever held it; an analog input the engine or
        -- a script sank resets what it drove.
        for _, c in contexts() do
            for _, e in c.actions do
                local touched = false
                for _, b in e.bindings do
                    local r = bindings[b]
                    if r then
                        if r.seen[key] ~= nil then touched = drop(r) or touched end
                        -- (letting a modifier go ends the binding: an estimate)
                        if v == nil and next(r.seen) ~= nil and has_modifier(b, key) then
                            table.clear(r.seen)
                            touched = true
                        end
                    end
                end
                if touched then evaluate(e) end
            end
        end
        return false
    end
    return dispatch(key, function(b, r)
        if not (r and r.seen[key] ~= nil) and not modified(b, key) then return false end
        rec(b).seen[key] = v
        return true
    end, drop)
end
function IAS.key(key, down, free)
    return button(key, down and 1 or nil, free)
end
function IAS.held(key) return held[key] ~= nil end

local function strongest(kc)
    local best, size = nil, 0
    for _, values in pad_values do
        local v = values[kc]
        local m = if v == nil then 0 elseif typeof(v) == "Vector2" then v.Magnitude else v
        if m > size then best, size = v, m end
    end
    return best
end
function IAS.gamepad(state, pad, key, x, y, z, free)
    local ok, kc = pcall(function() return KC[key] end)
    if not ok then return end
    local values = pad_values[pad]
    if not values then
        values = {}
        pad_values[pad] = values
    end
    local halves = HALF[kc]
    if halves then
        values[kc] = if x == 0 and y == 0 then nil else Vector2.new(x, y)
        local stick = strongest(kc)
        button(kc, stick, free)
        for _, h in halves do
            local v = if stick then stick[h[2]] * h[3] else 0
            if v > 0 or held[h[1]] ~= nil then button(h[1], if v > 0 then v else nil, free) end
        end
        return
    end
    if state == "End" then
        values[kc] = nil
    elseif state == "Begin" then
        -- (a pad without analog triggers reports no Z)
        values[kc] = if (z or 0) > 0 then z else (values[kc] or 1)
    else
        values[kc] = if (z or 0) > 0 then z else nil
    end
    local v = strongest(kc)
    if v ~= nil or held[kc] ~= nil then button(kc, v, free) end
end
-- The analog key codes (measured in Studio 0.747 with a real mouse,
-- checks/humanoid-physics/feel/traces/studio-ias.log): a binding on
-- MouseDelta gives its action, for the frame the mouse moved in, the raw
-- motion in pixels × Scale × Vector2Scale ÷ that frame's dt (a rate: the
-- PlayerModule multiplies by dt again), and only while the mouse is locked
-- (the motion UserInputService:GetMouseDelta reports); MouseWheel gives
-- 0.5 a notch × Scale ÷ dt; the next frame the action is back at what its
-- keys hold.
local frame_dt = 1 / 60
local moving = {}
function IAS.motion(kind, v)
    local key = KC[kind]
    local rate = v / frame_dt
    return dispatch(key, function(b)
        if not modified(b, key) then return false end
        local r = rec(b)
        local was = r.seen[key]
        r.seen[key] = if was ~= nil then was + rate else rate
        r.motion = true
        moving[b] = key
        return true
    end, forget(key))
end
-- A new frame of input: last frame's motion is over.
function IAS.frame(dt)
    if type(dt) == "number" and dt > 0 then frame_dt = dt end
    if next(moving) == nil then return end
    local ended = {}
    for b, key in moving do
        local r = bindings[b]
        if r then
            r.seen[key], r.motion = nil, nil
            local a = b.Parent
            if a ~= nil then ended[a] = true end
        end
    end
    table.clear(moving)
    for _, c in contexts() do
        for _, e in c.actions do
            if ended[e.a] then evaluate(e) end
        end
    end
end
-- A ViewportPosition action's value is in viewport coordinates (the top
-- of the window is y = 0): the PlayerModule's DynamicThumbstick adds
-- GuiService:GetInsetArea(Enum.ScreenInsets.None).Min to it to get the
-- GUI-coordinate position it compares with AbsolutePositions, and that
-- Min is (0, -58) in Studio's Play (GetInsetArea in gui_input.luau).
local function viewport_pos(x, y)
    local inset = (G.is_client() and not G.is_edit()) and __rs_gui_inset() or 0
    -- (a simulated device: from its whole screen's corner, notch included)
    local _, _, _, _, l, t = G.device()
    return Vector2.new(x + l, y + inset + t)
end
local moves = 0
local function point(b, x, y)
    local r = rec(b)
    moves += 1
    r.pos, r.at = viewport_pos(x, y), moves
end
local function unpoint(r)
    local had = r.pos ~= nil
    r.pos = nil
    return had
end
function IAS.mouse_position(x, y)
    return dispatch(KC.MousePosition, function(b)
        if not modified(b, KC.MousePosition) then return false end
        local a = b.Parent
        if a == nil or a.Type ~= T.ViewportPosition then return false end
        point(b, x, y)
        return true
    end, unpoint)
end

-------------------------------------------------------------- GuiButtons
-- A GuiButton pressed (MouseButton1Down) or let go (MouseButton1Up) drives
-- the actions bound to it through UIButton and opens the bindings it
-- modifies (UIModifier), with the same context Priority and Sink as keys
-- (an estimate: the docs give Sink for KeyCodes only). The press lasts
-- until the pointer that made it comes up, wherever it is by then
-- (devforum 4678416), or the button leaves the game.
local ui_finger = {}
function IAS.ui_button(btn, down)
    if typeof(btn) ~= "Instance" or IAS.held(btn) == down then return end
    if not down then ui_finger[btn] = nil end
    button(btn, down and 1 or nil, true)
end
function IAS.release_ui_buttons(finger)
    local out = {}
    for k in held do
        if typeof(k) == "Instance" and ui_finger[k] == finger then out[#out + 1] = k end
    end
    for _, k in out do IAS.ui_button(k, false) end
end

----------------------------------------------------------------- touch
-- Fingers for the touch KeyCodes, as Roblox's Input Action System player
-- scripts use them (InputContexts.rbxp): TouchPosition with a UIModifier
-- follows a finger that began on that GuiObject (the DynamicThumbstick's
-- ThumbstickAction, a ViewportPosition, (-1, -1) once it lifts; its
-- context's Sink keeps that finger from lower contexts); TouchPosition with
-- none follows any free finger (Bool: held); TouchDelta is a free finger's
-- motion, as MouseDelta's rate (the touch camera); TouchPinch the change of
-- two free fingers' distance (zoom), pixels a second. Which fingers count
-- as free (not over a GUI that took them, not sunk by a UIModifier binding)
-- is an estimate: the docs don't say.
local fingers, finger_order = {}, {}
-- Offers a finger to the TouchPosition bindings (those whose UIModifier is
-- `on`, or that have none); the first binding of an action to take it
-- follows it until it lifts.
local function offer(f, on)
    local taken
    local sunk = dispatch(KC.TouchPosition, function(b, r)
        if b.UIModifier ~= on or (r and r.finger) then return false end
        local a = b.Parent
        if a and action_finger[a] and action_finger[a] ~= f then return false end
        local t = a and a.Type
        if t ~= T.ViewportPosition and t ~= T.Bool then return false end
        if on == nil and not modified(b, KC.TouchPosition) then return false end
        point(b, f.pos.X, f.pos.Y)
        rec(b).finger = f
        action_finger[a] = f
        f.owns[b] = a
        taken = true
        return true
    end, function() return false end)
    if taken and sunk then f.sunk = true end
end
local function evaluate_owned(f)
    for _, c in contexts() do
        for _, e in c.actions do
            for _, b in e.bindings do
                if f.owns[b] then evaluate(e) break end
            end
        end
    end
end
local function free_fingers()
    local out = {}
    for _, io in finger_order do
        local f = fingers[io]
        if f and not f.gpe and not f.sunk then out[#out + 1] = io end
    end
    return out
end
function IAS.touch(kind, io, gpe)
    if kind == "Began" then
        local f = { pos = Vector2.new(io.Position.X, io.Position.Y), gpe = gpe, owns = {} }
        fingers[io] = f
        finger_order[#finger_order + 1] = io
        if not gpe then offer(f, nil) end
        return
    end
    local f = fingers[io]
    if not f then return end
    local old = f.pos
    f.pos = Vector2.new(io.Position.X, io.Position.Y)
    if kind == "Moved" then
        if next(f.owns) ~= nil then
            for b, a in f.owns do
                if action_finger[a] == f then point(b, f.pos.X, f.pos.Y) end
            end
            evaluate_owned(f)
        end
        local free = free_fingers()
        if #free == 1 and free[1] == io then
            IAS.motion("TouchDelta", f.pos - old)
        elseif #free == 2 and (free[1] == io or free[2] == io) then
            local other = fingers[free[1] == io and free[2] or free[1]]
            IAS.motion("TouchPinch", (f.pos - other.pos).Magnitude - (old - other.pos).Magnitude)
        end
    elseif kind == "Ended" then
        for b, a in f.owns do
            local r = bindings[b]
            if r and r.finger == f then r.pos, r.finger = nil, nil end
            if action_finger[a] == f then action_finger[a] = nil end
        end
        evaluate_owned(f)
        fingers[io] = nil
        table.remove(finger_order, table.find(finger_order, io))
        IAS.release_ui_buttons(io)
    end
end
-- A finger's InputBegan on a GuiObject (the GUI's own Touch event).
function IAS.touch_ui(obj, io)
    local f = fingers[io]
    if not f then return end
    if not f.gpe or obj.Active then offer(f, obj) end
    if obj:IsA("GuiButton") then ui_finger[obj] = io end
end

---------------------------------------------------------------- members
-- A held action under `root` (or `root` itself) releases now: its context or
-- itself is being destroyed (runtime.rs Destroy), while its connections still hear it.
__rs_ias_release_under = function(root)
    local out = {}
    for a, s in action_state do
        if s ~= zero_of(a.Type) and (a == root or a:IsDescendantOf(root)) then out[#out + 1] = a end
    end
    for _, a in out do reset(a) end
end
-- A replay reads the recorded state without firing another input edge.
-- An action first pressed after this frame has no entry yet.
local replay_actions
__rs_ias_replay = function(states) replay_actions = states end
local function moved(a)
    local r = action_press[a]
    return r ~= nil and (context_of(a) ~= r.ctx or under_gui(a) ~= r.gui)
end
methods["InputAction.GetState"] = function(a)
    if replay_actions then
        local state = replay_actions[a]
        if state ~= nil then return state end
        local player = local_player()
        if player and a:IsDescendantOf(player) then return zero_of(a.Type) end
    end
    if not action_live(a) or moved(a) then return zero_of(a.Type) end
    return state_of(a)
end
-- Server Authority (input_stream.rs): "input actions that are under a
-- player node are replicated from the client to the server" (Roblox's
-- docs). The client's actions under its Player with a state of their own,
-- out; the server's copy of one takes the client's state, in (firing its
-- Pressed / Released / StateChanged on a change: estimate).
__rs_ias_owned_states = function()
    S.refresh()
    local lp = game:GetService("Players").LocalPlayer
    local out = {}
    if lp == nil then return out end
    for a in action_state do
        if a.Parent ~= nil and a:IsDescendantOf(lp) then
            table.insert(out, { a, methods["InputAction.GetState"](a) })
        end
    end
    return out
end
__rs_ias_set_remote_state = function(a, v)
    S.refresh()
    if a.Parent == nil or not a:IsDescendantOf(game:GetService("Players")) then return end
    set_state(a, v)
end
local WANT = {
    [T.Bool] = "boolean", [T.Direction1D] = "number", [T.Direction2D] = "Vector2", [T.Direction3D] = "Vector3",
    [T.ViewportPosition] = "Vector2", [T.CFrame] = "CFrame",
}
local function fire_action(a, v, who, b)
    if v == nil then error("Argument 1 missing or nil", 0) end
    local t = a.Type
    local want = WANT[t]
    if typeof(v) ~= want then
        error(who .. ":Fire() on InputActionType." .. t.Name .. " should be called with a "
            .. (if want == "boolean" then "bool" else want) .. " state", 0)
    end
    if want == "number" then v = f32(v) end
    if not action_live(a) then return end
    local rest = v == zero_of(t)
    -- What a Scriptable binding was fired with holds beside the other
    -- bindings, as a key it holds would (an estimate).
    if b then
        moves += 1
        local r = rec(b)
        r.fired, r.at = if rest then nil else v, moves
    end
    action_press[a] = if rest then nil else { ctx = context_of(a), gui = under_gui(a) }
    set_state(a, v)
end
methods["InputAction.Fire"] = function(a, v) fire_action(a, v, "Action") end
methods["InputBinding.Fire"] = function(b, v)
    if b.Type ~= BT.Scriptable then
        error("InputBinding:Fire() can only be called when Type is Scriptable", 0)
    end
    local a = b.Parent
    while a ~= nil and not isa(a, "InputAction") do a = a.Parent end
    if a ~= nil then fire_action(a, v, "InputBinding", b) end
end
-- Takes the device's present attitude as the neutral one of a binding on a
-- motion sensor. No device here reports any, and "on devices without the
-- sensor the bindings do not fire and do not error".
methods["InputBinding.Recalibrate"] = function() end
-- Type changes reset the state to the new type's zero (Released first when
-- a Bool action takes over from a non-zero state).
set["InputAction.Type"] = function(a, _, v)
    local before_t = a.Type
    local before = state_of(a)
    if typeof(v) ~= "EnumItem" then return false end
    if v == before_t then return false end
    __rs_set_raw(a, "Type", v)
    action_state[a] = nil
    for _, b in a:GetChildren() do bindings[b] = nil end
    local z = zero_of(v)
    if before ~= z then
        if v == T.Bool and before ~= zero_of(before_t) then fire(a, "Released") end
        fire(a, "StateChanged", z)
    end
    return true
end
set["InputAction.Enabled"] = function(a, _, v)
    if v == false then reset(a) end
    return false
end
set["InputContext.Enabled"] = function(ctx, _, v)
    if v == false then
        for _, a in ctx:GetDescendants() do
            if a:IsA("InputAction") and context_of(a) == ctx then reset(a) end
        end
    end
    return false
end
-- "PressedThreshold must be greater than or equal to ReleasedThreshold or
-- else it will be clamped to ReleasedThreshold", and the other way round.
set["InputBinding.PressedThreshold"] = function(b, p, v)
    if type(v) ~= "number" or v >= b.ReleasedThreshold then return false end
    __rs_set_raw(b, p, b.ReleasedThreshold)
    return true
end
set["InputBinding.ReleasedThreshold"] = function(b, p, v)
    if type(v) ~= "number" or v <= b.PressedThreshold then return false end
    __rs_set_raw(b, p, b.PressedThreshold)
    return true
end
-- "Ranges between 1 to 10."
set["InputBinding.ResponseCurve"] = function(b, p, v)
    if type(v) ~= "number" or (v >= 1 and v <= 10) then return false end
    __rs_set_raw(b, p, if v > 10 then 10 else 1)
    return true
end

------------------------------------------------------- the preferred binding
local TOUCH = { [KC.TouchPosition] = true, [KC.TouchDelta] = true, [KC.TouchPinch] = true }
-- The device a binding is for: a touch KeyCode or an on-screen button is
-- Touch, a pad's button or stick Gamepad.
local function binding_device(b)
    if TOUCH[b.KeyCode] then return Enum.PreferredInput.Touch end
    local first
    for _, k in { "KeyCode", "Up", "Down", "Left", "Right", "Forward", "Backward" } do
        local v = b[k]
        if v ~= KEY_NONE then first = v break end
    end
    if first == nil then return if b.UIButton then Enum.PreferredInput.Touch else nil end
    local n = first.Value
    return if n >= 1000 and n <= 1025 then Enum.PreferredInput.Gamepad else Enum.PreferredInput.KeyboardAndMouse
end
local function preferred(a)
    local want = svc("UserInputService").PreferredInput
    local first
    for _, b in a:GetChildren() do
        if b:IsA("InputBinding") then
            if binding_device(b) == want then return b end
            first = first or b
        end
    end
    return first
end
get["InputAction.PreferredBinding"] = preferred
-- What an InputActionLabel shows of it, in the documented order: the
-- binding's own images, the platform's, its name, the platform's names.
local function resolved(label)
    local a = label.InputAction
    local b = if isa(a, "InputAction") then preferred(a) else nil
    if not b then return "", Content.none end
    local image = b.DisplayImage
    if typeof(image) == "Content" and image.SourceType ~= Enum.ContentSourceType.None then return "", image end
    local uis = svc("UserInputService")
    local keys, names = {}, {}
    for _, p in { "PrimaryModifier", "SecondaryModifier", "KeyCode" } do
        if b[p] ~= KEY_NONE then keys[#keys + 1] = b[p] end
    end
    if b.KeyCode == KEY_NONE then
        for _, p in { "Up", "Left", "Down", "Right", "Forward", "Backward" } do
            if b[p] ~= KEY_NONE then keys[#keys + 1] = b[p] end
        end
    end
    for _, k in keys do
        local at = uis:GetImageForKeyCode(k)
        if at ~= "" then return "", Content.fromUri(at) end
        local name = uis:GetStringForKeyCode(k)
        -- (Space's string is a blank, which nobody could read: an estimate.)
        names[#names + 1] = if string.find(name, "%S") then name else k.Name
    end
    if b.DisplayName ~= "" then return b.DisplayName, Content.none end
    return table.concat(names, " + "), Content.none
end
get["InputActionLabel.ResolvedText"] = function(l) return (resolved(l)) end
get["InputActionLabel.ResolvedImageContent"] = function(l) return (select(2, resolved(l))) end
-- The interface draws a label from the values stored here; scripts read them
-- worked out afresh.
local shown_label = {}
local function step_labels()
    for l in tracked.InputActionLabel do
        local text, image = resolved(l)
        local old = shown_label[l]
        if not old or old.text ~= text or old.image ~= image then
            shown_label[l] = { text = text, image = image }
            -- (storing it tells of the change)
            if not old or old.text ~= text then __rs_set_raw(l, "ResolvedText", text) end
            if not old or old.image ~= image then
                __rs_set_raw(l, "ResolvedImageContent", Content.fromUri(G.drawn_uri(l, "ResolvedImageContent", image)))
            end
        end
    end
end
local shown_preferred = {}
local last_preferred_input
for _, p in { "KeyCode", "Up", "Down", "Left", "Right", "Forward", "Backward", "UIButton" } do
    set["InputBinding." .. p] = function()
        preferred_dirty = true
        return false
    end
end
-- Its change, as the device in use, the bindings or their keys change.
local function step_preferred()
    local input = svc("UserInputService").PreferredInput
    if input == last_preferred_input and not preferred_dirty then return end
    last_preferred_input, preferred_dirty = input, false
    for a in tracked.InputAction do
        local b = preferred(a)
        local old = shown_preferred[a]
        shown_preferred[a] = b or false
        if old ~= nil and old ~= (b or false) then S.changed(a, "PreferredBinding") end
    end
end

---------------------------------------------------------------- upkeep
-- Each frame: a held action whose context or itself was disabled, moved or
-- taken out of the game by something other than a script's write lets go.
function IAS.step()
    if next(tracked.InputActionLabel) ~= nil then step_labels() end
    if next(tracked.InputAction) == nil and next(action_state) == nil then return end
    contexts()
    local out
    for a, s in action_state do
        if s ~= zero_of(a.Type) and (not action_live(a) or moved(a)) then
            out = out or {}
            out[#out + 1] = a
        end
    end
    if out then
        -- Its press record goes with it: a key pressed later is a new press,
        -- not one tied to the context it was fired under.
        for _, a in out do reset(a) end
    end
    for k in held do
        if typeof(k) == "Instance" and (G.is_destroyed(k) or not k:IsDescendantOf(game)) then
            IAS.ui_button(k, false)
            break
        end
    end
    step_preferred()
end
-- Entries of actions and bindings that left the DOM drop only after
-- IAS.step has fired their Released.
function IAS.prune()
    IAS.step()
    G.drop_gone(action_state, action_press, action_finger, bindings, shown_preferred, shown_label, moving, ui_finger)
end

return IAS
