-- camera: [3.5,8,38,3.5,8,0,50]
-- expect: Decals above, Textures below: plain; UVScale 2; UVScale 2 and UVOffset -0.5; UVScale 0.5 and UVOffset 0.25; Rotation 30; Rotation 90; LocalTransparencyModifier 0.5; right: ZIndex 10 (red) over 1, and nothing (LocalTransparencyModifier 1)
local ws=workspace
local IMAGE="rbxasset://textures/A_Key.png"
local function board(i,row,text)
 local p=Instance.new("Part") p.Name=text p.Anchored=true p.Size=Vector3.new(6,6,1) p.CFrame=CFrame.new(-21+i*7,4+row*8.2,0)*CFrame.Angles(0,math.pi,0)
 p.Material=Enum.Material.SmoothPlastic p.Color=Color3.fromRGB(200,205,215) p.Parent=ws
 return p
end
local function img(class,p,props)
 local d=Instance.new(class) d.Texture=IMAGE d.Face=Enum.NormalId.Front
 for k,v in props do if k=="LocalTransparencyModifier" then d:SetAttribute("Local",v) else d[k]=v end end
 d.Parent=p return d
end
local function row(r,class,extra)
 local cases={
  {"plain",{}},
  {"scale2",{UVScale=Vector2.new(2,2)}},
  {"scale2 offset-.5",{UVScale=Vector2.new(2,2),UVOffset=Vector2.new(-.5,-.5)}},
  {"scale.5 offset.25",{UVScale=Vector2.new(.5,.5),UVOffset=Vector2.new(.25,.25)}},
  {"rotation30",{Rotation=30}},
  {"rotation90",{Rotation=90}},
  {"local.5",{LocalTransparencyModifier=.5}},
 }
 for i,c in cases do
  local props=table.clone(extra) for k,v in c[2] do props[k]=v end
  img(class,board(i-1,r,class.." "..c[1]),props)
 end
end
row(1,"Decal",{}) row(0,"Texture",{StudsPerTileU=3,StudsPerTileV=3})
-- ZIndex: red (10) is inserted first yet must lie over blue (1).
local z=board(7,1,"zindex")
img("Decal",z,{Color3=Color3.new(1,.1,.1),ZIndex=10})
img("Decal",z,{Color3=Color3.new(.1,.2,1),ZIndex=1})
img("Decal",board(7,0,"local1"),{LocalTransparencyModifier=1})
-- (LocalTransparencyModifier is not saved with a place: the client sets it.)
local fade=Instance.new("LocalScript")
fade.Source=[[for _,d in workspace:GetDescendants() do
 local v=d:GetAttribute("Local") if v then d.LocalTransparencyModifier=v end
end]]
fade.Parent=game:GetService("StarterPlayer"):FindFirstChildOfClass("StarterPlayerScripts") or game:GetService("ReplicatedFirst")
