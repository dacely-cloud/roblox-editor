-- The controller's virtual cursor (domains/gui_input.rs loads it beside
-- gui_input.luau): GamepadService's reference page and Roblox's posts on it
-- (devforum.roblox.com/t/1130918, 1290377, 1508628, 1798094, 3269745).
-- The left stick moves a cursor that selects the button under it, slows down
-- over one and scrolls a ScrollingFrame at its edges; ButtonA then activates
-- the selection as it always does. "Virtual Cursor doesn't actually send
-- mouse events", but MouseEnter, MouseMoved, MouseLeave and GetMouseLocation
-- follow it. Its numbers are estimates (docs/MECHANICS.md, "Virtual cursor").
local G, S = ...
local fire, svc, isa, log = G.fire, S.svc, S.isa, G.log
local TUNE = G.pad_cursor_tuning()
local INSET = 58
local C = {}

local on = false
-- The middle of the cursor in GUI coordinates, and where it was last drawn.
local x, y = 0, 0
local stick, pad = Vector2.zero, "Gamepad1"
local moved = false
local over: { [Instance]: boolean } = {}
local chosen: Instance? = nil

local function gui_of()
    local me = svc("Players").LocalPlayer
    return me and me:FindFirstChildOfClass("PlayerGui")
end
local function show(sx, sy, hot)
    if on then G.pad_cursor(x, y + INSET, sx or 0, sy or 0, hot or false) else G.pad_cursor() end
end

-- "Virtual Cursor will ignore objects with Selectable set to false or Active
-- set to false."
local function takes(o)
    return isa(o, "GuiButton") and o.Selectable and o.Active and o.Interactable
end
local function gap(o, px, py)
    local a, s = o.AbsolutePosition, o.AbsoluteSize
    local dx = math.max(a.X - px, 0, px - a.X - s.X)
    local dy = math.max(a.Y - py, 0, py - a.Y - s.Y)
    return math.sqrt(dx * dx + dy * dy)
end
-- The topmost button under the middle, else the nearest the ring touches.
local function pick(gui, under)
    for _, o in under do
        if takes(o) then return o end
    end
    local best, least = nil, math.huge
    for ring = 1, 2 do
        for i = 0, 7 do
            local a, r = i * math.pi / 4, TUNE.radius * ring / 2
            for _, o in gui:GetGuiObjectsAtPosition(x + math.cos(a) * r, y + math.sin(a) * r) do
                if takes(o) then
                    local d = gap(o, x, y)
                    if d < least then best, least = o, d end
                    break
                end
            end
        end
    end
    return best
end
local function choose(o)
    if o == chosen then return end
    local gs = svc("GuiService")
    if o ~= nil or gs.SelectedObject == chosen then gs.SelectedObject = o end
    chosen = o
end

-- Which way the cursor at a frame's edge scrolls it.
local function edge(under)
    for _, f in under do
        if isa(f, "ScrollingFrame") and f.ScrollingEnabled then
            local a, s, way = f.AbsolutePosition, f.AbsoluteWindowSize, f.ScrollingDirection
            local canvas = f.AbsoluteCanvasSize
            local function side(p, from, size, whole, axis)
                if way ~= Enum.ScrollingDirection.XY and way ~= axis or whole <= size then return 0 end
                local zone = math.min(TUNE.scroll_zone, size / 4)
                return if p < from + zone then -1 elseif p > from + size - zone then 1 else 0
            end
            local sx = side(x, a.X, s.X, canvas.X, Enum.ScrollingDirection.X)
            local sy = side(y, a.Y, s.Y, canvas.Y, Enum.ScrollingDirection.Y)
            if sx ~= 0 or sy ~= 0 then return f, sx, sy end
        end
    end
    return nil, 0, 0
end

local function leave_all()
    for o in over do
        if o.Parent then fire(o, "MouseLeave", x, y) end
    end
    table.clear(over)
end
local function follow(under)
    local now = {}
    for _, o in under do now[o] = true end
    for o in over do
        if not now[o] then
            over[o] = nil
            if o.Parent then fire(o, "MouseLeave", x, y) end
        end
    end
    for _, o in under do
        if not over[o] then
            over[o] = true
            fire(o, "MouseEnter", x, y)
        elseif moved then
            fire(o, "MouseMoved", x, y)
        end
    end
end

-- Where the cursor starts on `obj`, or nil with the reason it cannot.
local function start_on(obj)
    local cur = obj
    while cur and not isa(cur, "BasePlayerGui") do
        if isa(cur, "GuiObject") and not cur.Visible then return nil, "is not visible" end
        if isa(cur, "BillboardGui") or isa(cur, "SurfaceGui") then return nil, "is not on the screen" end
        if isa(cur, "LayerCollector") and not cur.Enabled then return nil, "is in a ScreenGui that is not enabled" end
        cur = cur.Parent
    end
    -- A frame that clips scrolls to it.
    local f = obj:FindFirstAncestorWhichIsA("ScrollingFrame")
    if f and f.ClipsDescendants then
        local a, s = obj.AbsolutePosition + obj.AbsoluteSize / 2, f.AbsoluteWindowSize
        local d = a - f.AbsolutePosition
        if d.X < 0 or d.Y < 0 or d.X > s.X or d.Y > s.Y then
            local was = f.CanvasPosition
            f.CanvasPosition = was + d - s / 2
            local went = f.CanvasPosition - was
            return a - went
        end
    end
    local w, h = G.view()
    local a, b = obj.AbsolutePosition, obj.AbsolutePosition + obj.AbsoluteSize
    if a.X < 0 or a.Y < -INSET or b.X > w or b.Y > h - INSET then return nil, "is not all on the screen" end
    return (a + b) / 2
end

local function turn(to)
    if on == to then return end
    on = to
    __rs_set_raw(svc("GamepadService"), "GamepadCursorEnabled", to)
    if not to then
        leave_all()
        choose(nil)
    elseif stick ~= Vector2.zero then
        -- The character stops: the stick is the cursor's now.
        __rs_input_event("Change", pad, "Thumbstick1", 0, 0, 0, -stick.X, stick.Y, "cursor")
    end
    show()
end
function C.enable(obj)
    -- No cursor without a gamepad (Studio: GamepadCursorEnabled stays false).
    if obj ~= nil and typeof(obj) ~= "Instance" then error("Unable to cast value to Object", 0) end
    if obj ~= nil and not isa(obj, "GuiObject") then
        error(`EnableGamepadCursor: expected GuiObject, got {obj.ClassName}`, 0)
    end
    if obj ~= nil and not obj:FindFirstAncestorWhichIsA("BasePlayerGui") then
        error("EnableGamepadCursor: the GuiObject is not a descendant of a BasePlayerGui", 0)
    end
    if G.gamepads() == 0 then return end
    local at, why
    if obj then at, why = start_on(obj) end
    if why then log("warn", `EnableGamepadCursor: {obj:GetFullName()} {why}`) end
    if at then
        x, y = at.X, at.Y
    elseif not on then
        local w, h = G.view()
        x, y = w / 2, h / 2 - INSET
    end
    moved = true
    turn(true)
    show()
end
function C.disable()
    turn(false)
end
function C.is_on()
    return on
end
function C.at(): Vector2?
    return if on then Vector2.new(x, y) else nil
end

-- An input of a controller; whether the cursor keeps it from the game.
function C.input(state, uit, key, px, py)
    if key == "Thumbstick1" then
        stick, pad = Vector2.new(px or 0, -(py or 0)), uit
        return on
    elseif key == "ButtonSelect" then
        local gs = svc("GuiService")
        if state == "Begin" and gs.AutoSelectGuiEnabled and gs.GuiNavigationEnabled
            and svc("StarterGui").VirtualCursorMode == Enum.VirtualCursorMode.Enabled then
            if on then turn(false) else C.enable() end
        end
        return false
    end
    return on and key == "ButtonA"
end

function C.step(dt)
    if not on then return end
    if G.gamepads() == 0 then return turn(false) end
    local gui = gui_of()
    if not gui then return end
    local under = gui:GetGuiObjectsAtPosition(x, y)
    local frame, sx, sy = edge(under)
    local push = if stick.Magnitude > TUNE.rest then stick else Vector2.zero
    if push.Magnitude > 1 then push = push.Unit end
    if push ~= Vector2.zero then
        local w, h = G.view()
        local by = push * TUNE.speed * (if chosen or frame then TUNE.slow else 1) * dt
        local nx, ny = math.clamp(x + by.X, 0, w), math.clamp(y + by.Y, -INSET, h - INSET)
        moved = moved or nx ~= x or ny ~= y
        x, y = nx, ny
        under = gui:GetGuiObjectsAtPosition(x, y)
        frame, sx, sy = edge(under)
    end
    if frame then
        frame.CanvasPosition += Vector2.new(sx, sy) * TUNE.scroll_speed * dt
    end
    follow(under)
    -- (what it drags stays selected)
    if not S.drags() then choose(pick(gui, under)) end
    moved = false
    show(sx, sy, chosen ~= nil)
end
return C
