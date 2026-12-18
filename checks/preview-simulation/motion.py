from pathlib import Path
def script(kind,name,source):
 return f'<Item class="{kind}"><Properties><string name="Name">{name}</string><ProtectedString name="Source"><![CDATA[{source}]]></ProtectedString></Properties></Item>'
common="""local players = game:GetService("Players")
local function part(name, x, class)
    local p = Instance.new(class or "Part")
    p.Name = name
    p.Anchored = true
    p.Size = Vector3.new(5,1,4)
    p.Position = Vector3.new(x,10,0)
    p.Parent = workspace
    return p
end
local seat = part("Chassis",0,"VehicleSeat")
local fish = part("Swimmer",8)
local lift = part("Platform",-8)
local driver = players:GetPlayers()[1] or players.PlayerAdded:Wait()
local character = driver.Character or driver.CharacterAdded:Wait()
local humanoid = character:WaitForChild("Humanoid")
task.wait(1)
character:PivotTo(seat.CFrame * CFrame.new(0,2,0))
seat:Sit(humanoid)
task.wait(0.5)
print("DRIVE",seat.Occupant == humanoid)
"""
before="""local t = 0
while task.wait(0.2) do
    t += 0.2
    seat.CFrame = CFrame.new(0,10,-3*t)
    fish.CFrame = CFrame.new(8,10+math.sin(t*2),-3*t)
    lift.Position = Vector3.new(-8,10+math.sin(t),0)
end
"""
after="""local function motor(p,v)
    local a = Instance.new("Attachment",p)
    local m = Instance.new("LinearVelocity")
    m.Attachment0 = a
    m.MaxForce = 1000000
    m.VectorVelocity = v
    m.Parent = p
    p.Anchored = false
    return m
end
local drive = motor(seat,Vector3.new(0,0,-3))
seat:SetNetworkOwner(driver)
local rise = motor(lift,Vector3.yAxis)
local t = 0
game:GetService("RunService").PreSimulation:Connect(function(dt)
    t += dt
    rise.VectorVelocity = Vector3.new(0,math.cos(t),0)
    drive.VectorVelocity = Vector3.new(0,0,-3 * (1+seat.ThrottleFloat))
end)
"""
client="""local fish = workspace:WaitForChild("Swimmer")
local t = 0
game:GetService("RunService").PreRender:Connect(function(dt)
    t += dt
    fish.CFrame = CFrame.new(8,10+math.sin(t*2),-3*t)
end)
"""
for fixed in [False,True]:
 server=script('Script','Drive',common+(after if fixed else before))
 local=script('LocalScript','Swim',client) if fixed else ''
 Path(('after' if fixed else 'before')+'.rbxlx').write_text(f'<roblox version="4"><Item class="Workspace"></Item><Item class="ServerScriptService">{server}</Item><Item class="StarterPlayer"><Item class="StarterPlayerScripts">{local}</Item></Item></roblox>')
