-- A local clone keeps pose writes independent of server replication. The model
-- viewport retains orbit, zoom and pan during Play and while the track is paused.
local template = workspace:FindFirstChildOfClass("Model")
local rig = template:Clone()
template:Destroy()
rig.Name = "PreviewRig"
rig.Parent = workspace
rig:PivotTo(rig:GetPivot())
local sequence = workspace:FindFirstChildOfClass("KeyframeSequence")
local animation = Instance.new("Animation")
animation.AnimationId = game:GetService("KeyframeSequenceProvider"):RegisterKeyframeSequence(sequence)
local controller = rig:FindFirstChildOfClass("AnimationController")
local track = controller:FindFirstChildOfClass("Animator"):LoadAnimation(animation)
track.Looped = sequence.Loop
track:Play(0)

local paused, speed = false, 1
local function restart()
    track:Play(0, 1, speed)
    track.TimePosition = 0
    paused = false
end
local function toggle()
    if not track.IsPlaying then restart() return end
    paused = not paused
    track:AdjustSpeed(paused and 0 or speed)
end
local function seek(time)
    if not track.IsPlaying then restart() end
    paused = true
    track:AdjustSpeed(0)
    track.TimePosition = math.clamp(time, 0, math.max(0, track.Length - 0.00001))
end

local input = game:GetService("UserInputService")
local gui = Instance.new("ScreenGui")
gui.Name = "MotionReview"
gui.IgnoreGuiInset = true
gui.ResetOnSpawn = false
gui.Parent = game:GetService("Players").LocalPlayer:WaitForChild("PlayerGui")
local ink = Color3.fromRGB(237, 243, 250)
local mint = Color3.fromRGB(107, 232, 201)
local dark = Color3.fromRGB(20, 27, 39)
local function box(parent, class, name, pos, size, color, radius)
    local item = Instance.new(class)
    item.Name = name
    item.Position = pos
    item.Size = size
    item.BorderSizePixel = 0
    item.BackgroundColor3 = color
    if radius then
        local corner = Instance.new("UICorner", item)
        corner.CornerRadius = UDim.new(0, radius)
    end
    if class ~= "Frame" then
        item.Text = ""
        item.TextColor3 = ink
        item.TextSize = 13
        item.Font = Enum.Font.GothamMedium
    end
    item.Parent = parent
    return item
end
local panel = box(gui, "Frame", "Timeline", UDim2.new(0.5,0,1,-10), UDim2.new(1,-20,0,54), dark, 13)
panel.AnchorPoint = Vector2.new(0.5,1)
Instance.new("UISizeConstraint", panel).MaxSize = Vector2.new(440,54)
local play = box(panel, "TextButton", "Play", UDim2.fromOffset(9,10), UDim2.fromOffset(64,34), mint, 8)
play.TextColor3 = dark
play.Activated:Connect(toggle)
local pace = box(panel, "TextButton", "Speed", UDim2.new(1,-65,0,10), UDim2.fromOffset(56,34), Color3.fromRGB(47,60,78), 8)
pace.Text = "1x"
pace.Activated:Connect(function()
    speed = speed == 1 and 0.5 or speed == 0.5 and 0.25 or 1
    pace.Text = tostring(speed) .. "x"
    if track.IsPlaying and not paused then track:AdjustSpeed(speed) end
end)
local lane = box(panel, "TextButton", "Seek", UDim2.fromOffset(86,3), UDim2.new(1,-164,0,48), dark)
lane.AutoButtonColor = false
local clock = box(lane, "TextLabel", "Time", UDim2.fromOffset(0,2), UDim2.new(1,0,0,20), dark)
clock.TextSize = 12
local rail = box(lane, "Frame", "Rail", UDim2.fromOffset(0,29), UDim2.new(1,0,0,4), Color3.fromRGB(69,85,108), 2)
local fill = box(rail, "Frame", "Fill", UDim2.fromOffset(0,0), UDim2.fromScale(0,1), mint, 2)
box(fill, "Frame", "Thumb", UDim2.new(1,-5,0,-3), UDim2.fromOffset(10,10), mint, 5)

local dragging
local function scrub(x)
    if lane.AbsoluteSize.X > 0 then
        seek((x - lane.AbsolutePosition.X) / lane.AbsoluteSize.X * track.Length)
    end
end
lane.InputBegan:Connect(function(event)
    if event.UserInputType == Enum.UserInputType.MouseButton1 or event.UserInputType == Enum.UserInputType.Touch then
        dragging = event
        scrub(event.Position.X)
    end
end)
input.InputChanged:Connect(function(event)
    if dragging and (event == dragging or event.UserInputType == Enum.UserInputType.MouseMovement) then
        scrub(event.Position.X)
    end
end)
input.InputEnded:Connect(function(event)
    if event == dragging or event.UserInputType == Enum.UserInputType.MouseButton1 then dragging = nil end
end)
local last, caption
game:GetService("RunService").RenderStepped:Connect(function()
    if not panel.Visible then return end
    local time, duration = track.TimePosition, track.Length
    if last ~= time and duration > 0 then
        last = time
        clock.Text = string.format("%.2f / %.2f s", time, duration)
        fill.Size = UDim2.fromScale(math.clamp(time / duration, 0, 1), 1)
    end
    local action = track.IsPlaying and (paused and "Play" or "Pause") or "Replay"
    if caption ~= action then play.Text, caption = action, action end
end)
input.InputBegan:Connect(function(key, processed)
    if processed then return end
    if key.KeyCode == Enum.KeyCode.P or key.KeyCode == Enum.KeyCode.Space then
        toggle()
    elseif key.KeyCode == Enum.KeyCode.H then
        panel.Visible = not panel.Visible
        dragging = nil
    elseif key.KeyCode == Enum.KeyCode.R then
        restart()
    elseif key.KeyCode == Enum.KeyCode.Left then
        seek(track.TimePosition - 1/30)
    elseif key.KeyCode == Enum.KeyCode.Right then
        seek(track.TimePosition + 1/30)
    end
end)
