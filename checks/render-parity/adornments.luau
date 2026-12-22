-- camera: [0,9,30,0,4,0,60]
-- expect: a wall in front of the right half of every shape. Back row (plain): cylinder ring, quarter ring, pie, open cone (its inside shows), capped cone, six-sided pyramid, hidden where the wall is. Front row: Default, Shaded, XRay, XRayShaded and AlwaysOnTop spheres (the last three show through the wall), then AlwaysOnTop with ZIndex -1 (hidden by it) and 5 (shown)
local function part(name,size,at,color)
	local p=Instance.new("Part") p.Name=name p.Anchored=true p.Size=size p.CFrame=CFrame.new(at) p.Color=color
	p.Material=Enum.Material.SmoothPlastic p.Parent=workspace
	return p
end
part("Floor",Vector3.new(80,1,60),Vector3.new(0,-.5,0),Color3.fromRGB(90,100,95))
local function adorn(class,at,props)
	local host=part(class,Vector3.new(.2,.2,.2),at,Color3.new(1,1,1))
	host.Transparency=1
	local a=Instance.new(class) a.Adornee=host a.Color3=Color3.fromRGB(255,170,40)
	for k,v in props do a[k]=v end
	a.Parent=host
end
local function wall(x,y,z) part("Wall",Vector3.new(1.4,4,.2),Vector3.new(x+.7,y,z),Color3.fromRGB(110,130,190)) end
local tilt=CFrame.Angles(math.rad(-35),math.rad(20),0)
local shapes={
	{"CylinderHandleAdornment",{Radius=1.6,InnerRadius=1.2,Height=.6}},
	{"CylinderHandleAdornment",{Radius=1.6,InnerRadius=1,Height=.6,Angle=90}},
	{"CylinderHandleAdornment",{Radius=1.6,Height=.6,Angle=250}},
	{"ConeHandleAdornment",{Radius=1.3,Height=2.4,Hollow=true,Shading=Enum.AdornShading.Shaded}},
	{"ConeHandleAdornment",{Radius=1.3,Height=2.4,Shading=Enum.AdornShading.Shaded}},
	{"PyramidHandleAdornment",{Size=2.6,Height=2.4,Sides=6}},
}
for i,s in shapes do
	local x=-17.5+i*5
	s[2].CFrame=tilt
	adorn(s[1],Vector3.new(x,8,0),s[2]) wall(x,8,3)
end
local S=Enum.AdornShading
local looks={
	{Shading=S.Default},{Shading=S.Shaded},{Shading=S.XRay},{Shading=S.XRayShaded},{Shading=S.AlwaysOnTop},
	{AlwaysOnTop=true},{AlwaysOnTop=true,ZIndex=5},
}
for i,look in looks do
	local x=-16+i*4
	look.Radius=1.3
	adorn("SphereHandleAdornment",Vector3.new(x,2.2,4),look) wall(x,2,6.5)
end
