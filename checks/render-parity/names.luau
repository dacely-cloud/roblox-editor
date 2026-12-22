-- camera: [0,12,45,0,4,0,60]
-- expect: names over Open, ClearWall (0.995 transparent), Friend and BehindFriend; none over BehindWall, GlassWall (0.6) and ViewerDecides, whose own NoOcclusion does not count for a viewer with a Humanoid
local ws=workspace
local function npc(name,x,z,model)
 local m=Instance.new("Model") m.Name=name
 local function p(n,s,c) local q=Instance.new("Part") q.Name=n q.Size=s q.CFrame=CFrame.new(c) q.Anchored=true q.Color=Color3.fromRGB(240,200,150) q.Parent=m return q end
 p("HumanoidRootPart",Vector3.new(2,2,1),Vector3.new(x,3,z)).Color=Color3.fromRGB(40,90,200)
 p("Left Leg",Vector3.new(2,2,1),Vector3.new(x,1,z)).Color=Color3.fromRGB(60,140,60)
 m.PrimaryPart=p("Head",Vector3.new(1.2,1.2,1.2),Vector3.new(x,4.6,z))
 local h=Instance.new("Humanoid") h.DisplayName=name h.MaxHealth=100 h.Health=60 h.HealthDisplayType=Enum.HumanoidHealthDisplayType.AlwaysOn h.Parent=m
 m.Parent=ws return m,h
end
local function wall(x,z,t) local w=Instance.new("Part") w.Anchored=true w.Size=Vector3.new(6,9,1) w.CFrame=CFrame.new(x,4.5,z) w.Transparency=t w.Color=Color3.fromRGB(150,90,70) w.Parent=ws end
local b=Instance.new("Part") b.Anchored=true b.Size=Vector3.new(120,1,120) b.CFrame=CFrame.new(0,-.5,0) b.Color=Color3.fromRGB(110,130,110) b.Parent=ws
npc("Open",-20,0)
npc("BehindWall",-12,0) wall(-12,6,0)
npc("ClearWall",-4,0) wall(-4,6,0.995)
npc("GlassWall",4,0) wall(4,6,0.6)
npc("BehindFriend",12,0) npc("Friend",12,5)
local _,h=npc("ViewerDecides",20,0) h.NameOcclusion=Enum.NameOcclusion.NoOcclusion wall(20,6,0)
