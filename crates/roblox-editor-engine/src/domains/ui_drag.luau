-- Dragging GuiObjects (domains/gui_input.rs loads it beside gui_input.luau).
-- The viewport reports presses / moves / releases on objects that are
-- Draggable or hold an enabled UIDragDetector. Draggable: DragBegin(Position
-- at the start), the object follows the mouse, DragStopped(x, y).
-- UIDragDetector (create.roblox.com/docs/ui/ui-drag-detectors and its
-- reference page): DragStart / DragContinue / DragEnd (input position),
-- DragUDim2 / DragRotation, DragStyle, constraint functions, the limits,
-- BoundingUI and ResponseStyle, in that order; and in UI selection mode a
-- controller's stick or the arrow keys at SelectionMode*Speed.
local G, S = ...
local fire, svc, isa, methods, set = G.fire, S.svc, S.isa, S.methods, S.set
local STYLE, RESPONSE = Enum.UIDragDetectorDragStyle, Enum.UIDragDetectorResponseStyle
local SPACE, RELATIVITY = Enum.UIDragDetectorDragSpace, Enum.UIDragDetectorDragRelativity
local BOUNDING, MAPPING = Enum.UIDragDetectorBoundingBehavior, Enum.UIDragSpeedAxisMapping
local D = {}

local constraints = setmetatable({}, { __mode = "k" })
local style_functions = setmetatable({}, { __mode = "k" })
methods["UIDragDetector.AddConstraintFunction"] = function(self, priority, fn)
    if tonumber(priority) == nil then error("Unable to cast value to int", 0) end
    if type(fn) ~= "function" then error("Unable to cast value to function", 0) end
    -- A real RBXScriptConnection, its Disconnect removing the function.
    local holder = Instance.new("BindableEvent")
    local conn = holder.Event:Connect(fn)
    local list = constraints[self] or {}
    constraints[self] = list
    -- "Called in the order of their priority value …, from least to greatest."
    local at = #list + 1
    while at > 1 and list[at - 1].priority > tonumber(priority) do at -= 1 end
    table.insert(list, at, { priority = tonumber(priority), fn = fn, conn = conn })
    return conn
end
methods["UIDragDetector.SetDragStyleFunction"] = function(self, fn)
    if fn ~= nil and type(fn) ~= "function" then error("Unable to cast value to function", 0) end
    style_functions[self] = fn
end
methods["UIDragDetector.GetReferencePosition"] = function(self)
    local ref = self.ReferenceUIInstance
    if isa(ref, "GuiObject") then return ref.Position end
    local p = self.Parent
    if isa(p, "GuiObject") then return p.Position end
    return UDim2.new()
end
methods["UIDragDetector.GetReferenceRotation"] = function(self)
    local ref = self.ReferenceUIInstance
    if isa(ref, "GuiObject") then return ref.Rotation end
    local p = self.Parent
    if isa(p, "GuiObject") then return p.Rotation end
    return 0
end

local drag = nil -- { obj, dd, … } while something is dragged
local function detector_of(o)
    for _, c in o:GetChildren() do
        if c:IsA("UIDragDetector") and c.Enabled then return c end
    end
    return nil
end

local function turned(v, degrees)
    if degrees == 0 then return v end
    local a = math.rad(degrees)
    local c, s = math.cos(a), math.sin(a)
    return Vector2.new(v.X * c - v.Y * s, v.X * s + v.Y * c)
end
local function pixels(u, size)
    return Vector2.new(u.X.Scale * size.X + u.X.Offset, u.Y.Scale * size.Y + u.Y.Offset)
end
-- Pixels as the UDim2 the detector's ResponseStyle writes.
local function response_units(v, size, scaled)
    if scaled then return UDim2.fromScale(v.X / math.max(size.X, 1), v.Y / math.max(size.Y, 1)) end
    return UDim2.fromOffset(v.X, v.Y)
end
-- A DragSpace: the point its positions are measured from (screen pixels),
-- its rotation and the size its scales are of. A reference instance's is its
-- absolute centre, any other's the top left corner.
local function space_of(o, dd, space)
    local p, ref = o.Parent, dd.ReferenceUIInstance
    if space == SPACE.Reference and isa(ref, "GuiObject") then
        return ref.AbsolutePosition + ref.AbsoluteSize / 2, ref.AbsoluteRotation, ref.AbsoluteSize
    end
    if space == SPACE.LayerCollector then p = o:FindFirstAncestorWhichIsA("LayerCollector") or p end
    if not isa(p, "GuiBase2d") then return Vector2.zero, 0, Vector2.one end
    local rot = isa(p, "GuiObject") and p.AbsoluteRotation or 0
    local half = p.AbsoluteSize / 2
    return p.AbsolutePosition + half - turned(half, rot), rot, p.AbsoluteSize
end

-- What a style or constraint function speaks: a position and a rotation in
-- its space, the final ones (Absolute) or since the drag began (Relative).
-- `delta` is the motion since then in the parent's space, in pixels.
local function to_function(dd, o, delta, rot, space, relative)
    local _, prot, psize = space_of(o, dd, SPACE.Parent)
    local scaled = dd.ResponseStyle == RESPONSE.Scale or dd.ResponseStyle == RESPONSE.CustomScale
    if space == SPACE.Parent then
        local by = response_units(delta, psize, scaled)
        if relative then return by, rot end
        return drag.start_pos + by, drag.start_rot + rot
    end
    local origin, srot, ssize = space_of(o, dd, space)
    if relative then return response_units(turned(delta, prot - srot), ssize, scaled), rot end
    local porigin = space_of(o, dd, SPACE.Parent)
    local at = porigin + turned(pixels(drag.start_pos, psize) + delta, prot)
    return response_units(turned(at - origin, -srot), ssize, scaled), drag.start_rot + rot + prot - srot
end
local function from_function(dd, o, u, rot, delta, was, space, relative)
    local porigin, prot, psize = space_of(o, dd, SPACE.Parent)
    local origin, srot, ssize = porigin, prot, psize
    if space ~= SPACE.Parent then origin, srot, ssize = space_of(o, dd, space) end
    if typeof(u) == "UDim2" then
        if relative then
            delta = turned(pixels(u, ssize), srot - prot)
        elseif space == SPACE.Parent then
            delta = pixels(u - drag.start_pos, psize)
        else
            local at = origin + turned(pixels(u, ssize), srot)
            delta = turned(at - porigin, -prot) - pixels(drag.start_pos, psize)
        end
    end
    if type(rot) == "number" then
        was = if relative then rot else rot - drag.start_rot + (srot - prot)
    end
    return delta, was
end
local function run_function(dd, o, fn, delta, rot, ...)
    local ok, u, r, relativity, space = pcall(fn, ...)
    if not ok then
        G.log("error", tostring(u))
        return delta, rot
    end
    if typeof(relativity) ~= "EnumItem" then relativity = dd.DragRelativity end
    if typeof(space) ~= "EnumItem" then space = dd.DragSpace end
    return from_function(dd, o, u, r, delta, rot, space, relativity == RELATIVITY.Relative)
end

-- The motion DragStyle proposes for the input at `at`: since the drag began,
-- in the parent's space, in pixels, and degrees.
local function proposed(dd, o, at)
    local style, ref = dd.DragStyle, dd.ReferenceUIInstance
    if not isa(ref, "GuiObject") then ref = nil end
    if style == STYLE.Rotate then
        if drag.turned then return Vector2.zero, drag.turned end
        local pivot = ref or o
        local c = pivot.AbsolutePosition + pivot.AbsoluteSize / 2
        local from, to = drag.from - c, at - c
        -- (turn by turn, so that going past half a circle goes on)
        local now = math.deg(math.atan2(to.Y, to.X) - math.atan2(from.Y, from.X))
        local last = drag.angle or 0
        drag.angle = last + (now - last + 180) % 360 - 180
        return Vector2.zero, drag.angle
    end
    if style == STYLE.Scriptable then
        local fn = style_functions[dd]
        -- "If the function returns nil, the object will not be moved."
        if not fn then return drag.delta, drag.rot end
        return run_function(dd, o, fn, drag.delta, drag.rot, at)
    end
    local delta = at - drag.from
    if style == STYLE.TranslateLine then
        -- "The axis is defined in the local space of the UIDragDetector
        -- unless ReferenceUIInstance is defined."
        local axis = dd.DragAxis
        axis = turned(axis.Magnitude > 0 and axis.Unit or Vector2.xAxis, (ref or o).AbsoluteRotation)
        delta = axis * delta:Dot(axis)
    end
    local _, prot = space_of(o, dd, SPACE.Parent)
    return turned(delta, -prot), 0
end

-- How far the object must come back to stay in BoundingUI, screen pixels.
local function bounded(dd, o, delta)
    local b = dd.BoundingUI
    if not isa(b, "GuiObject") then return Vector2.zero end
    local lo, hi = b.AbsolutePosition, b.AbsolutePosition + b.AbsoluteSize
    local moved = turned(delta, select(2, space_of(o, dd, SPACE.Parent)))
    local size, a = o.AbsoluteSize, math.rad(o.AbsoluteRotation)
    local c, s = math.abs(math.cos(a)), math.abs(math.sin(a))
    local half = Vector2.new(size.X * c + size.Y * s, size.X * s + size.Y * c) / 2
    local centre = drag.start_abs + size / 2 + moved
    local how = dd.BoundingBehavior
    if how == BOUNDING.Automatic then
        -- "The initial input position … will be used for bounding detection
        -- until the entirety of the dragged object is within the bounds."
        if not drag.inside then
            local now = o.AbsolutePosition + size / 2
            drag.inside = now.X - half.X >= lo.X - 0.5 and now.Y - half.Y >= lo.Y - 0.5
                and now.X + half.X <= hi.X + 0.5 and now.Y + half.Y <= hi.Y + 0.5
        end
        how = drag.inside and BOUNDING.EntireObject or BOUNDING.HitPoint
    end
    if how == BOUNDING.HitPoint then centre, half = drag.from + moved, Vector2.zero end
    local function back(v, h, from, to)
        return math.clamp(v, from + h, math.max(from + h, to - h)) - v
    end
    return Vector2.new(back(centre.X, half.X, lo.X, hi.X), back(centre.Y, half.Y, lo.Y, hi.Y))
end

local function write(i, name, v)
    if i[name] ~= v then i[name] = v end
end
local function detector_step(dd, o, at)
    local delta, rot = proposed(dd, o, at)
    for _, e in constraints[dd] or {} do
        if e.conn.Connected then
            local relative = dd.DragRelativity == RELATIVITY.Relative
            delta, rot = run_function(dd, o, e.fn, delta, rot, to_function(dd, o, delta, rot, dd.DragSpace, relative))
        end
    end
    -- The limits hold the total since the detector's first drag.
    local lo, hi = dd.MinDragAngle, dd.MaxDragAngle
    if lo < hi then rot = math.clamp(drag.base_rot + rot, lo, hi) - drag.base_rot end
    local _, prot, psize = space_of(o, dd, SPACE.Parent)
    local from, to = pixels(dd.MinDragTranslation, psize), pixels(dd.MaxDragTranslation, psize)
    local base = pixels(drag.base_udim2, psize)
    local function within(v, b, l, h)
        return if l < h then math.clamp(b + v, l, h) - b else v
    end
    delta = Vector2.new(within(delta.X, base.X, from.X, to.X), within(delta.Y, base.Y, from.Y, to.Y))
    local response = dd.ResponseStyle
    local moves = response == RESPONSE.Offset or response == RESPONSE.Scale
    if moves then delta += turned(bounded(dd, o, delta), -prot) end
    local by = response_units(delta, psize, response == RESPONSE.Scale or response == RESPONSE.CustomScale)
    drag.delta, drag.rot = delta, rot
    if delta ~= Vector2.zero or drag.moved then
        drag.moved = true
        write(dd, "DragUDim2", drag.base_udim2 + by)
        if moves then write(o, "Position", drag.start_pos + by) end
    end
    if rot ~= 0 or drag.spun then
        drag.spun = true
        write(dd, "DragRotation", drag.base_rot + rot)
        if moves then write(o, "Rotation", drag.start_rot + rot) end
    end
end
-- "This property can be changed while there is no active drag to move (or
-- rotate) the dragged object."
local function hand_moves(name, target)
    set["UIDragDetector." .. name] = function(dd, k, v)
        if typeof(v) ~= typeof(dd[k]) then return false end
        local o, was = dd.Parent, dd[k]
        local response = dd.ResponseStyle
        if v ~= was and not (drag and drag.dd == dd) and isa(o, "GuiObject")
            and (response == RESPONSE.Offset or response == RESPONSE.Scale) then
            o[target] += v - was
        end
        return false
    end
end
hand_moves("DragUDim2", "Position")
hand_moves("DragRotation", "Rotation")
set["UIDragDetector.SelectionModeRotateSpeed"] = function(dd, k, v)
    if type(v) ~= "number" or v >= 0 then return false end
    __rs_set_raw(dd, k, 0)
    return true
end
set["UIDragDetector.SelectionModeDragSpeed"] = function(dd, k, v)
    if typeof(v) ~= "UDim2" then return false end
    local x, y = v.X, v.Y
    if math.min(x.Scale, x.Offset, y.Scale, y.Offset) >= 0 then return false end
    __rs_set_raw(dd, k, UDim2.new(math.max(x.Scale, 0), math.max(x.Offset, 0), math.max(y.Scale, 0), math.max(y.Offset, 0)))
    return true
end

local function begin(o, x, y)
    local dd = detector_of(o)
    drag = {
        obj = o, dd = dd, from = Vector2.new(x, y), delta = Vector2.zero, rot = 0,
        start_pos = o.Position, start_rot = o.Rotation, start_abs = o.AbsolutePosition,
        last_x = x, last_y = y, rem_x = 0, rem_y = 0,
    }
    if dd then
        drag.base_udim2, drag.base_rot = dd.DragUDim2, dd.DragRotation
        fire(dd, "DragStart", drag.from)
    elseif o.Draggable then
        fire(o, "DragBegin", o.Position)
    end
end
local function step(kind, x, y)
    local o, dd = drag.obj, drag.dd
    if not o.Parent then return end
    if dd then
        local at = Vector2.new(x, y)
        detector_step(dd, o, at)
        fire(dd, kind == 2 and "DragEnd" or "DragContinue", at)
    elseif o.Draggable then
        if kind == 1 then
            -- Match Studio's `GuiObject::handleDrag`: incremental integer-offset delta
            -- on the current `o.Position` with fractional remainder accumulator.
            if x ~= drag.last_x or y ~= drag.last_y then
                local ax = drag.rem_x + (x - drag.last_x)
                local ay = drag.rem_y + (y - drag.last_y)
                local ix = math.modf(ax)
                local iy = math.modf(ay)
                drag.rem_x = ax - ix
                drag.rem_y = ay - iy
                local cur = o.Position
                o.Position = UDim2.new(cur.X.Scale, cur.X.Offset + ix, cur.Y.Scale, cur.Y.Offset + iy)
                drag.last_x, drag.last_y = x, y
            end
        else
            local ix = math.modf(x)
            local iy = math.modf(y)
            fire(o, "DragStopped", ix, iy)
        end
    end
end
local function guarded(...)
    local ok, err = pcall(...)
    if not ok then G.log("error", tostring(err)) end
end

-- Selection mode: the button or key that activates the selected object
-- takes hold of it while it is down, and the stick, the D-pad or the arrow
-- keys move it (which input holds and which moves is an estimate; the
-- speeds are documented). The selection stays where it is meanwhile
-- (`G.selection_drag`, read by the navigation). With the virtual cursor on
-- the object follows the cursor, as it does a mouse (`D.cursor` = where that
-- is, or nil; Roblox's version 746 notes name it dragging UIDragDetectors).
local HOLD = { ButtonA = true, Return = true }
local PUSH = {
    DPadUp = -Vector2.yAxis, DPadDown = Vector2.yAxis, DPadLeft = -Vector2.xAxis, DPadRight = Vector2.xAxis,
    Up = -Vector2.yAxis, Down = Vector2.yAxis, Left = -Vector2.xAxis, Right = Vector2.xAxis,
}
local pushes, stick = {}, Vector2.zero
local STICK_REST = 0.2
local function release()
    if drag and drag.selection then
        guarded(step, 2, drag.at.X, drag.at.Y)
        drag = nil
        G.selection_drag(false)
    end
end
function D.key(name, down)
    if PUSH[name] then
        pushes[name] = down or nil
    elseif HOLD[name] then
        if not down then
            release()
        elseif not drag and G.is_client() then
            local o = svc("GuiService").SelectedObject
            if o and detector_of(o) then
                local at = D.cursor() or o.AbsolutePosition + o.AbsoluteSize / 2
                guarded(begin, o, at.X, at.Y)
                drag.selection, drag.at = name, at
                G.selection_drag(true)
            end
        end
    end
end
function D.holds_selection()
    return drag ~= nil and drag.selection ~= nil
end
function D.stick(x, y)
    stick = Vector2.new(x, -y)
end
local function step_selection(dt)
    local o, dd = drag.obj, drag.dd
    if svc("GuiService").SelectedObject ~= o or not dd.Enabled or dd.Parent ~= o then release() return end
    local cursor = D.cursor()
    if cursor then
        if cursor ~= drag.at then
            drag.at = cursor
            guarded(step, 1, cursor.X, cursor.Y)
        end
        return
    end
    local push = if stick.Magnitude > STICK_REST then stick else Vector2.zero
    for name in pushes do push += PUSH[name] end
    if push.Magnitude > 1 then push = push.Unit end
    if push == Vector2.zero then return end
    if dd.DragStyle == STYLE.Rotate then
        local by = math.abs(push.X) >= math.abs(push.Y) and push.X or push.Y
        drag.turned = (drag.turned or 0) + by * dd.SelectionModeRotateSpeed * dt
    else
        local lc = o:FindFirstAncestorWhichIsA("LayerCollector")
        local size = lc and lc.AbsoluteSize or Vector2.zero
        local speed, mapping = dd.SelectionModeDragSpeed, dd.UIDragSpeedAxisMapping
        local x, y = speed.X.Scale * size.X, speed.Y.Scale * size.Y
        if mapping == MAPPING.XX then y = x elseif mapping == MAPPING.YY then x = y end
        drag.at += push * Vector2.new(x + speed.X.Offset, y + speed.Y.Offset) * dt
    end
    guarded(step, 1, drag.at.X, drag.at.Y)
    -- (held at a limit or a bound, the input waits there and not beyond it)
    if not drag or next(constraints[dd] or {}) then return end
    if dd.DragStyle == STYLE.Rotate then
        drag.turned = drag.rot
    elseif dd.DragStyle == STYLE.TranslatePlane then
        drag.at = drag.from + turned(drag.delta, select(2, space_of(o, dd, SPACE.Parent)))
    end
end

function D.step(dt)
    for _, e in G.drags() do
        if e.kind == 0 then
            release()
            guarded(begin, e.obj, e.x, e.y)
        elseif drag and drag.obj == e.obj and not drag.selection then
            guarded(step, e.kind, e.x, e.y)
            if e.kind == 2 then drag = nil end
        end
    end
    if drag and drag.selection then
        if not pcall(step_selection, dt) then
            drag = nil
            G.selection_drag(false)
        end
    elseif drag and not G.drag_held() then
        local _, _, mx, my = G.view()
        pcall(step, 2, mx, my - 58)
        drag = nil
    end
end
return D
