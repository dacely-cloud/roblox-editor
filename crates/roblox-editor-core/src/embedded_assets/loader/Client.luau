--!native
-- NexaAssetClient: points client-only instances at the meshes and textures the server rebuilt,
-- picks a texture size for this device and swaps in other stored levels, and in Studio plays
-- embedded WAV sounds through an AudioStreamWriter.

-- Codec: shared verbatim by Server.luau, Client.luau and Plugin.luau; the Lune tests check the copies match.
local Codec = {}

Codec.SCHEMA = "nexa.roblox.embedded.v1"
Codec.LOG = "[NexaAssets]"
-- Our device tiers (ours, not Roblox's): the largest texture side and the memory budget for each.
-- 4096 is the largest texture Roblox supports (Creator Hub, "Texture specifications").
Codec.TIER_SIZES = { 512, 1024, 2048, 4096 }
Codec.TIERS = {
	Low = { size = 512, budgetMb = 64 },
	Medium = { size = 1024, budgetMb = 160 },
	High = { size = 2048, budgetMb = 384 },
	Ultra = { size = 4096, budgetMb = 768 },
}
Codec.TIER_RANK = { Low = 1, Medium = 2, High = 3, Ultra = 4 }
-- Roblox's EditableMesh limit (engine API reference, EditableMesh, "Limitations").
Codec.MAX_MESH_VERTICES = 60000
Codec.MAX_MESH_TRIANGLES = 20000
-- Ours: steady frames before a desktop moves up to Ultra, and the device memory (MB) below which it stays Low.
Codec.ULTRA_STEADY_FRAMES = 600
Codec.LOW_MEMORY_MB = 1100
Codec.MIX_RATE = 48000

-- Content property, then its legacy string twin when there is one.
Codec.MESH_PROP = { "MeshContent", "MeshId" }
local decalProps = {
	{ "TextureContent", "Texture" },
	{ "ColorMapContent" },
	{ "NormalMapContent" },
	{ "MetalnessMapContent" },
	{ "RoughnessMapContent" },
	{ "EmissiveMaskContent" },
}
Codec.IMAGE_PROPS = {
	MeshPart = { { "TextureContent", "TextureID" } },
	Decal = decalProps,
	Texture = decalProps,
	Sky = {
		{ "SkyboxBackContent", "SkyboxBk" },
		{ "SkyboxDownContent", "SkyboxDn" },
		{ "SkyboxFrontContent", "SkyboxFt" },
		{ "SkyboxLeftContent", "SkyboxLf" },
		{ "SkyboxRightContent", "SkyboxRt" },
		{ "SkyboxUpContent", "SkyboxUp" },
		{ "SunTextureContent", "SunTextureId" },
		{ "MoonTextureContent", "MoonTextureId" },
	},
	ParticleEmitter = { { "TextureContent", "Texture" } },
	Beam = { { "TextureContent", "Texture" } },
	Trail = { { "TextureContent", "Texture" } },
	ImageLabel = { { "ImageContent", "Image" } },
	ImageButton = {
		{ "ImageContent", "Image" },
		{ "HoverImageContent", "HoverImage" },
		{ "PressedImageContent", "PressedImage" },
	},
}
-- CreateSurfaceAppearanceAsync key, then the readable SurfaceAppearance property.
Codec.SURFACE_MAPS = {
	{ "ColorMap", "ColorMapContent" },
	{ "NormalMap", "NormalMapContent" },
	{ "RoughnessMap", "RoughnessMapContent" },
	{ "MetalnessMap", "MetalnessMapContent" },
	{ "EmissiveMask", "EmissiveMaskContent" },
}
Codec.WATCHED = { MeshPart = true, SurfaceAppearance = true }
for className in Codec.IMAGE_PROPS do
	Codec.WATCHED[className] = true
end

local OPAQUE = 4278190080

-- Returns the decimal asset id of an rbxassetid:// or roblox.com/asset/?id= reference, without leading zeros.
function Codec.parseAssetId(value)
	if type(value) ~= "string" or value == "" then
		return nil
	end
	local s = string.lower((string.gsub(value, "%s", "")))
	local digits = string.match(s, "^rbxassetid://(%d+)")
	if not digits and string.find(s, "roblox%.com/asset") then
		digits = string.match(s, "[%?&]id=(%d+)")
	end
	if not digits then
		return nil
	end
	digits = string.match(digits, "^0*(%d+)$")
	if digits == "0" then
		return nil
	end
	return digits
end

-- Writes the base64 pieces into one buffer without building the joined string.
function Codec.joinPieces(pieces)
	local total = 0
	for i = 1, #pieces do
		total += #pieces[i]
	end
	local joined = buffer.create(total)
	local offset = 0
	for i = 1, #pieces do
		local piece = pieces[i]
		buffer.writestring(joined, offset, piece)
		offset += #piece
	end
	return joined
end

function Codec.decodePayload(pieces, encoding, algorithm, expectedBytes)
	if type(pieces) ~= "table" then
		error("payload module did not return a table", 0)
	end
	for i = 1, #pieces do
		if type(pieces[i]) ~= "string" then
			error("payload piece " .. i .. " is not a string", 0)
		end
	end
	local compressed = encoding:Base64Decode(Codec.joinPieces(pieces))
	local payload = encoding:DecompressBuffer(compressed, algorithm)
	if expectedBytes and buffer.len(payload) ~= expectedBytes then
		error(string.format("payload is %d bytes, expected %d", buffer.len(payload), expectedBytes), 0)
	end
	return payload
end

local function need(buf, size, what)
	if buffer.len(buf) < size then
		error(string.format("%s: need %d bytes, have %d", what, size, buffer.len(buf)), 0)
	end
end

-- Parses a FileMesh v2-v5 header; vertices and faces stay in the payload buffer.
function Codec.parseMesh(buf)
	local len = buffer.len(buf)
	local newline
	for i = 0, math.min(len, 32) - 1 do
		if buffer.readu8(buf, i) == 10 then
			newline = i
			break
		end
	end
	if not newline then
		error("mesh: no version line", 0)
	end
	local version = string.gsub(buffer.readstring(buf, 0, newline), "%s+$", "")
	local h = newline + 1
	local d = { version = version, boneCount = 0, lodCount = 0, lodSize = 4 }
	if version == "version 2.00" then
		need(buf, h + 12, "mesh header")
		d.headerSize = buffer.readu16(buf, h)
		d.vertexSize = buffer.readu8(buf, h + 2)
		d.faceSize = buffer.readu8(buf, h + 3)
		d.vertexCount = buffer.readu32(buf, h + 4)
		d.faceCount = buffer.readu32(buf, h + 8)
	elseif version == "version 3.00" or version == "version 3.01" then
		need(buf, h + 16, "mesh header")
		d.headerSize = buffer.readu16(buf, h)
		d.vertexSize = buffer.readu8(buf, h + 2)
		d.faceSize = buffer.readu8(buf, h + 3)
		d.lodSize = buffer.readu16(buf, h + 4)
		d.lodCount = buffer.readu16(buf, h + 6)
		d.vertexCount = buffer.readu32(buf, h + 8)
		d.faceCount = buffer.readu32(buf, h + 12)
	elseif version == "version 4.00" or version == "version 4.01" or version == "version 5.00" then
		need(buf, h + (if version == "version 5.00" then 32 else 24), "mesh header")
		d.headerSize = buffer.readu16(buf, h)
		d.vertexCount = buffer.readu32(buf, h + 4)
		d.faceCount = buffer.readu32(buf, h + 8)
		d.lodCount = buffer.readu16(buf, h + 12)
		d.boneCount = buffer.readu16(buf, h + 14)
		d.vertexSize = 40
		d.faceSize = 12
	else
		error("mesh: unsupported " .. version, 0)
	end
	if d.vertexSize < 36 or d.faceSize < 12 or d.headerSize < 12 then
		error(string.format("mesh: bad sizes (vertex %d, face %d, header %d)", d.vertexSize, d.faceSize, d.headerSize), 0)
	end
	if d.lodSize < 4 then
		d.lodCount = 0
	end
	d.vertexOffset = h + d.headerSize
	local envelopes = if d.boneCount > 0 then d.vertexCount * 8 else 0
	d.faceOffset = d.vertexOffset + d.vertexCount * d.vertexSize + envelopes
	d.lodOffset = d.faceOffset + d.faceCount * d.faceSize
	need(buf, d.lodOffset, "mesh faces")
	d.lod0Start, d.lod0End = 0, d.faceCount
	if d.lodCount >= 2 and d.lodOffset + d.lodCount * d.lodSize <= len then
		local first = buffer.readu32(buf, d.lodOffset)
		local second = buffer.readu32(buf, d.lodOffset + d.lodSize)
		if first < second and second <= d.faceCount then
			d.lod0Start, d.lod0End = first, second
		end
	end
	return d
end

function Codec.readVertex(buf, d, i)
	local o = d.vertexOffset + i * d.vertexSize
	local r, g, b, a = 255, 255, 255, 255
	if d.vertexSize >= 40 then
		r, g, b, a = buffer.readu8(buf, o + 36), buffer.readu8(buf, o + 37), buffer.readu8(buf, o + 38), buffer.readu8(buf, o + 39)
	end
	return buffer.readf32(buf, o),
		buffer.readf32(buf, o + 4),
		buffer.readf32(buf, o + 8),
		buffer.readf32(buf, o + 12),
		buffer.readf32(buf, o + 16),
		buffer.readf32(buf, o + 20),
		buffer.readf32(buf, o + 24),
		buffer.readf32(buf, o + 28),
		r,
		g,
		b,
		a
end

-- Keeps the LOD0 triangles and only the vertices they use; drops degenerate and out-of-range faces.
function Codec.prepareMesh(buf, d)
	local remap = buffer.create(d.vertexCount * 4)
	local order = buffer.create(math.max(1, d.vertexCount) * 4)
	local faces = buffer.create(math.max(1, d.lod0End - d.lod0Start) * 12)
	local used, tris, skipped = 0, 0, 0
	local vc = d.vertexCount
	for f = d.lod0Start, d.lod0End - 1 do
		local o = d.faceOffset + f * d.faceSize
		local a, b, c = buffer.readu32(buf, o), buffer.readu32(buf, o + 4), buffer.readu32(buf, o + 8)
		if a >= vc or b >= vc or c >= vc or a == b or b == c or a == c then
			skipped += 1
		else
			local fo = tris * 12
			for k = 0, 2 do
				local old = if k == 0 then a elseif k == 1 then b else c
				local mapped = buffer.readu32(remap, old * 4)
				if mapped == 0 then
					buffer.writeu32(order, used * 4, old)
					used += 1
					mapped = used
					buffer.writeu32(remap, old * 4, mapped)
				end
				buffer.writeu32(faces, fo + k * 4, mapped - 1)
			end
			tris += 1
		end
	end
	local anyColor = false
	if d.vertexSize >= 40 then
		for i = 0, used - 1 do
			if buffer.readu32(buf, d.vertexOffset + buffer.readu32(order, i * 4) * d.vertexSize + 36) ~= 0xFFFFFFFF then
				anyColor = true
				break
			end
		end
	end
	return { vertexCount = used, triangleCount = tris, skippedFaces = skipped, order = order, faces = faces, anyColor = anyColor }
end

local function rgb565(c)
	local r = bit32.rshift(c, 11)
	local g = bit32.band(bit32.rshift(c, 5), 63)
	local b = bit32.band(c, 31)
	return bit32.bor(bit32.lshift(r, 3), bit32.rshift(r, 2)),
		bit32.bor(bit32.lshift(g, 2), bit32.rshift(g, 4)),
		bit32.bor(bit32.lshift(b, 3), bit32.rshift(b, 2))
end

-- Packed RGB (alpha 0) palette; the last value says index 3 is transparent black.
local function colorPalette(c0, c1, forceFour)
	local r0, g0, b0 = rgb565(c0)
	local r1, g1, b1 = rgb565(c1)
	local p0 = r0 + g0 * 256 + b0 * 65536
	local p1 = r1 + g1 * 256 + b1 * 65536
	if forceFour or c0 > c1 then
		-- Match the hardware and native DDS decoder's nearest-byte thirds.
		local p2 = (2 * r0 + r1 + 1) // 3 + ((2 * g0 + g1 + 1) // 3) * 256 + ((2 * b0 + b1 + 1) // 3) * 65536
		local p3 = (r0 + 2 * r1 + 1) // 3 + ((g0 + 2 * g1 + 1) // 3) * 256 + ((b0 + 2 * b1 + 1) // 3) * 65536
		return p0, p1, p2, p3, false
	end
	return p0, p1, (r0 + r1) // 2 + ((g0 + g1) // 2) * 256 + ((b0 + b1) // 2) * 65536, 0, true
end

-- The two endpoint bytes encode the first two values of an eight-byte
-- palette. Use them as the cache key and the in-place validity check.
-- A normal map and its roughness map share the same interpolation.
-- Keep it alive for the current image, then let the GC reclaim scratch.
local palettes = setmetatable({}, { __mode = "v" })
local function alphaValues()
	local alphaLut = palettes.alpha
	if not alphaLut then
		alphaLut = buffer.create(65536 * 8)
		-- Only the (0, 0) pair already matches the zero-filled storage.
		buffer.writeu8(alphaLut, 7, 255)
		palettes.alpha = alphaLut
	end
	return alphaLut
end

local function alphaPalette(pal, pair)
	local at = pair * 8
	if buffer.readu16(pal, at) == pair then return at end
	buffer.writeu16(pal, at, pair)
	local a0, a1 = bit32.band(pair, 255), bit32.rshift(pair, 8)
	if a0 > a1 then
		for i = 1, 6 do
			buffer.writeu8(pal, at + 1 + i, ((7 - i) * a0 + i * a1) // 7)
		end
	else
		for i = 1, 4 do
			buffer.writeu8(pal, at + 1 + i, ((5 - i) * a0 + i * a1) // 5)
		end
		buffer.writeu8(pal, at + 7, 255)
	end
	return at
end

-- A complete block row always has four pixels. Read the fixed-width
-- selectors directly, without shifting a running index or branching on
-- each palette value. The right edge may have only one to three pixels.
function Codec.decodeBC1(src, w, h, yieldFn)
	local bw, bh = (w + 3) // 4, (h + 3) // 4
	need(src, bw * bh * 8, "bc1")
	local out = buffer.create(w * h * 4)
	local rgb = table.create(4, 0)
	local so = 0
	for by = 0, bh - 1 do
		local py = by * 4
		local rows = math.min(4, h - py)
		for bx = 0, bw - 1 do
			local px = bx * 4
			local cols = math.min(4, w - px)
			local p0, p1, p2, p3, three = colorPalette(buffer.readu16(src, so), buffer.readu16(src, so + 2), false)
			rgb[1], rgb[2], rgb[3], rgb[4] = p0 + OPAQUE, p1 + OPAQUE, p2 + OPAQUE, if three then 0 else p3 + OPAQUE
			local idx = buffer.readu32(src, so + 4)
			so += 8
			for row = 0, rows - 1 do
				local o = ((py + row) * w + px) * 4
				local bits = bit32.rshift(idx, row * 8)
				if cols == 4 then
					buffer.writeu32(out, o, rgb[bit32.extract(bits, 0, 2) + 1])
					buffer.writeu32(out, o + 4, rgb[bit32.extract(bits, 2, 2) + 1])
					buffer.writeu32(out, o + 8, rgb[bit32.extract(bits, 4, 2) + 1])
					buffer.writeu32(out, o + 12, rgb[bit32.extract(bits, 6, 2) + 1])
				else
					for col = 0, cols - 1 do
						buffer.writeu32(out, o + col * 4, rgb[bit32.extract(bits, col * 2, 2) + 1])
					end
				end
			end
		end
		if yieldFn then
			yieldFn()
		end
	end
	return out
end

function Codec.decodeBC3(src, w, h, yieldFn)
	local bw, bh = (w + 3) // 4, (h + 3) // 4
	need(src, bw * bh * 16, "bc3")
	local out = buffer.create(w * h * 4)
	local pal = alphaValues()
	local rgb = table.create(4, 0)
	local so = 0
	for by = 0, bh - 1 do
		local py = by * 4
		local rows = math.min(4, h - py)
		for bx = 0, bw - 1 do
			local px = bx * 4
			local cols = math.min(4, w - px)
			local base = alphaPalette(pal, buffer.readu16(src, so))
			local lo = bit32.rshift(buffer.readu32(src, so + 1), 8)
			local hi = bit32.rshift(buffer.readu32(src, so + 4), 8)
			rgb[1], rgb[2], rgb[3], rgb[4] = colorPalette(buffer.readu16(src, so + 8), buffer.readu16(src, so + 10), true)
			local idx = buffer.readu32(src, so + 12)
			so += 16
			for row = 0, rows - 1 do
				local o = ((py + row) * w + px) * 4
				local abits = bit32.rshift(if row < 2 then lo else hi, (row % 2) * 12)
				local cbits = bit32.rshift(idx, row * 8)
				if cols == 4 then
					buffer.writeu32(out, o, rgb[bit32.extract(cbits, 0, 2) + 1] + buffer.readu8(pal, base + bit32.extract(abits, 0, 3)) * 16777216)
					buffer.writeu32(out, o + 4, rgb[bit32.extract(cbits, 2, 2) + 1] + buffer.readu8(pal, base + bit32.extract(abits, 3, 3)) * 16777216)
					buffer.writeu32(out, o + 8, rgb[bit32.extract(cbits, 4, 2) + 1] + buffer.readu8(pal, base + bit32.extract(abits, 6, 3)) * 16777216)
					buffer.writeu32(out, o + 12, rgb[bit32.extract(cbits, 6, 2) + 1] + buffer.readu8(pal, base + bit32.extract(abits, 9, 3)) * 16777216)
				else
					for col = 0, cols - 1 do
						buffer.writeu32(out, o + col * 4, rgb[bit32.extract(cbits, col * 2, 2) + 1] + buffer.readu8(pal, base + bit32.extract(abits, col * 3, 3)) * 16777216)
					end
				end
			end
		end
		if yieldFn then
			yieldFn()
		end
	end
	return out
end

function Codec.decodeBC4(src, w, h, yieldFn)
	local bw, bh = (w + 3) // 4, (h + 3) // 4
	need(src, bw * bh * 8, "bc4")
	local out = buffer.create(w * h * 4)
	local pal = alphaValues()
	local so = 0
	for by = 0, bh - 1 do
		local py = by * 4
		local rows = math.min(4, h - py)
		for bx = 0, bw - 1 do
			local px = bx * 4
			local cols = math.min(4, w - px)
			local base = alphaPalette(pal, buffer.readu16(src, so))
			local lo = bit32.rshift(buffer.readu32(src, so + 1), 8)
			local hi = bit32.rshift(buffer.readu32(src, so + 4), 8)
			so += 8
			for row = 0, rows - 1 do
				local o = ((py + row) * w + px) * 4
				local bits = bit32.rshift(if row < 2 then lo else hi, (row % 2) * 12)
				if cols == 4 then
					buffer.writeu32(out, o, buffer.readu8(pal, base + bit32.extract(bits, 0, 3)) * 65793 + OPAQUE)
					buffer.writeu32(out, o + 4, buffer.readu8(pal, base + bit32.extract(bits, 3, 3)) * 65793 + OPAQUE)
					buffer.writeu32(out, o + 8, buffer.readu8(pal, base + bit32.extract(bits, 6, 3)) * 65793 + OPAQUE)
					buffer.writeu32(out, o + 12, buffer.readu8(pal, base + bit32.extract(bits, 9, 3)) * 65793 + OPAQUE)
				else
					for col = 0, cols - 1 do
						buffer.writeu32(out, o + col * 4, buffer.readu8(pal, base + bit32.extract(bits, col * 3, 3)) * 65793 + OPAQUE)
					end
				end
			end
		end
		if yieldFn then
			yieldFn()
		end
	end
	return out
end

local normalLut
-- Index blue by the two low bytes of the output pixel (red, green).
-- Keep just one byte per normal, including on memory-constrained clients.
local function normalZ()
	if normalLut then
		return normalLut
	end
	normalLut = buffer.create(65536)
	for r = 0, 255 do
		local x = r / 255 * 2 - 1
		for g = 0, 255 do
			local y = g / 255 * 2 - 1
			local z = math.sqrt(math.max(0, 1 - x * x - y * y))
			buffer.writeu8(normalLut, r + g * 256, math.min(255, math.floor((z * 0.5 + 0.5) * 255 + 0.5)))
		end
	end
	return normalLut
end

function Codec.decodeBC5(src, w, h, yieldFn)
	local bw, bh = (w + 3) // 4, (h + 3) // 4
	need(src, bw * bh * 16, "bc5")
	local out = buffer.create(w * h * 4)
	local lut = normalZ()
	local pal = alphaValues()
	local so = 0
	for by = 0, bh - 1 do
		local py = by * 4
		local rows = math.min(4, h - py)
		for bx = 0, bw - 1 do
			local px = bx * 4
			local cols = math.min(4, w - px)
			local red = alphaPalette(pal, buffer.readu16(src, so))
			local rlo = bit32.rshift(buffer.readu32(src, so + 1), 8)
			local rhi = bit32.rshift(buffer.readu32(src, so + 4), 8)
			local green = alphaPalette(pal, buffer.readu16(src, so + 8))
			local glo = bit32.rshift(buffer.readu32(src, so + 9), 8)
			local ghi = bit32.rshift(buffer.readu32(src, so + 12), 8)
			so += 16
			for row = 0, rows - 1 do
				local o = ((py + row) * w + px) * 4
				local shift = (row % 2) * 12
				local rbits = bit32.rshift(if row < 2 then rlo else rhi, shift)
				local gbits = bit32.rshift(if row < 2 then glo else ghi, shift)
				if cols == 4 then
					local rg0 = buffer.readu8(pal, red + bit32.extract(rbits, 0, 3)) + buffer.readu8(pal, green + bit32.extract(gbits, 0, 3)) * 256
					buffer.writeu32(out, o, rg0 + buffer.readu8(lut, rg0) * 65536 + OPAQUE)
					local rg1 = buffer.readu8(pal, red + bit32.extract(rbits, 3, 3)) + buffer.readu8(pal, green + bit32.extract(gbits, 3, 3)) * 256
					buffer.writeu32(out, o + 4, rg1 + buffer.readu8(lut, rg1) * 65536 + OPAQUE)
					local rg2 = buffer.readu8(pal, red + bit32.extract(rbits, 6, 3)) + buffer.readu8(pal, green + bit32.extract(gbits, 6, 3)) * 256
					buffer.writeu32(out, o + 8, rg2 + buffer.readu8(lut, rg2) * 65536 + OPAQUE)
					local rg3 = buffer.readu8(pal, red + bit32.extract(rbits, 9, 3)) + buffer.readu8(pal, green + bit32.extract(gbits, 9, 3)) * 256
					buffer.writeu32(out, o + 12, rg3 + buffer.readu8(lut, rg3) * 65536 + OPAQUE)
				else
					for col = 0, cols - 1 do
						local rg = buffer.readu8(pal, red + bit32.extract(rbits, col * 3, 3)) + buffer.readu8(pal, green + bit32.extract(gbits, col * 3, 3)) * 256
						buffer.writeu32(out, o + col * 4, rg + buffer.readu8(lut, rg) * 65536 + OPAQUE)
					end
				end
			end
		end
		if yieldFn then
			yieldFn()
		end
	end
	return out
end

-- Returns straight-alpha RGBA8 pixels, row-major from the top-left.
function Codec.decodeImage(payload, format, w, h, yieldFn)
	if w <= 0 or h <= 0 then
		error(string.format("image: bad size %dx%d", w, h), 0)
	end
	if format == "rgba8" then
		if buffer.len(payload) ~= w * h * 4 then
			error(string.format("rgba8: %d bytes for %dx%d", buffer.len(payload), w, h), 0)
		end
		return payload
	elseif format == "bc1" then
		return Codec.decodeBC1(payload, w, h, yieldFn)
	elseif format == "bc3" then
		return Codec.decodeBC3(payload, w, h, yieldFn)
	elseif format == "bc4" then
		return Codec.decodeBC4(payload, w, h, yieldFn)
	elseif format == "bc5" then
		return Codec.decodeBC5(payload, w, h, yieldFn)
	end
	error("image: unsupported format " .. tostring(format), 0)
end

-- 2x2 box filter; colour is weighted by alpha so transparent texels do not darken edges.
function Codec.downscale2x(src, w, h, yieldFn)
	local w2, h2 = math.max(1, w // 2), math.max(1, h // 2)
	local out = buffer.create(w2 * h2 * 4)
	for y = 0, h2 - 1 do
		local row0 = math.min(2 * y, h - 1) * w
		local row1 = math.min(2 * y + 1, h - 1) * w
		local o = y * w2 * 4
		for x = 0, w2 - 1 do
			local x0 = math.min(2 * x, w - 1)
			local x1 = math.min(2 * x + 1, w - 1)
			local i00, i01, i10, i11 = (row0 + x0) * 4, (row0 + x1) * 4, (row1 + x0) * 4, (row1 + x1) * 4
			local a00, a01 = buffer.readu8(src, i00 + 3), buffer.readu8(src, i01 + 3)
			local a10, a11 = buffer.readu8(src, i10 + 3), buffer.readu8(src, i11 + 3)
			local sa = a00 + a01 + a10 + a11
			local r, g, b
			if sa == 1020 or sa == 0 then
				r = (buffer.readu8(src, i00) + buffer.readu8(src, i01) + buffer.readu8(src, i10) + buffer.readu8(src, i11) + 2) // 4
				g = (buffer.readu8(src, i00 + 1) + buffer.readu8(src, i01 + 1) + buffer.readu8(src, i10 + 1) + buffer.readu8(src, i11 + 1) + 2) // 4
				b = (buffer.readu8(src, i00 + 2) + buffer.readu8(src, i01 + 2) + buffer.readu8(src, i10 + 2) + buffer.readu8(src, i11 + 2) + 2) // 4
			else
				local half = sa // 2
				r = (buffer.readu8(src, i00) * a00 + buffer.readu8(src, i01) * a01 + buffer.readu8(src, i10) * a10 + buffer.readu8(src, i11) * a11 + half) // sa
				g = (buffer.readu8(src, i00 + 1) * a00 + buffer.readu8(src, i01 + 1) * a01 + buffer.readu8(src, i10 + 1) * a10 + buffer.readu8(src, i11 + 1) * a11 + half) // sa
				b = (buffer.readu8(src, i00 + 2) * a00 + buffer.readu8(src, i01 + 2) * a01 + buffer.readu8(src, i10 + 2) * a10 + buffer.readu8(src, i11 + 2) * a11 + half) // sa
			end
			buffer.writeu32(out, o, r + g * 256 + b * 65536 + ((sa + 2) // 4) * 16777216)
			o += 4
		end
		if yieldFn then
			yieldFn()
		end
	end
	return out, w2, h2
end

-- Longest side to build at, and why.
function Codec.targetSize(w, h, maxSize, tierSize)
	local target, reason = math.max(w, h), "source"
	if maxSize and maxSize > 0 and maxSize < target then
		target, reason = maxSize, "MaxSize " .. maxSize
	end
	if tierSize and tierSize < target then
		target, reason = tierSize, "tier " .. tierSize
	end
	return target, reason
end

-- Index of the largest level whose longest side fits the target.
function Codec.pickLevel(levels, target)
	local best, bestSide = nil, -1
	for i, level in levels do
		local side = math.max(level.w, level.h)
		if level.w > 0 and level.h > 0 and side <= target and side > bestSide then
			best, bestSide = i, side
		end
	end
	return best
end

function Codec.smallestLevel(levels)
	local best, bestSide = nil, math.huge
	for i, level in levels do
		local side = math.max(level.w, level.h)
		if level.w > 0 and level.h > 0 and side < bestSide then
			best, bestSide = i, side
		end
	end
	return best
end

function Codec.nextLowerTier(size)
	for i = #Codec.TIER_SIZES, 1, -1 do
		if Codec.TIER_SIZES[i] < size then
			return Codec.TIER_SIZES[i]
		end
	end
	return nil
end

function Codec.formatLevels(levels)
	local parts = table.create(#levels)
	for i, level in levels do
		parts[i] = string.format("%d:%dx%d", level.level, level.w, level.h)
	end
	return table.concat(parts, ",")
end

function Codec.parseLevels(text)
	local levels = {}
	if type(text) ~= "string" then
		return levels
	end
	for n, w, h in string.gmatch(text, "(%d+):(%d+)x(%d+)") do
		table.insert(levels, { level = tonumber(n), w = tonumber(w), h = tonumber(h) })
	end
	return levels
end

function Codec.parseSize(text)
	if type(text) ~= "string" then
		return 0, 0
	end
	local w, h = string.match(text, "^(%d+)x(%d+)$")
	return tonumber(w) or 0, tonumber(h) or 0
end

-- Reads RIFF WAVE chunk layout; PCM 8/16/24/32-bit and float 32/64, plain or extensible.
function Codec.parseWav(buf)
	local len = buffer.len(buf)
	if len < 12 or buffer.readstring(buf, 0, 4) ~= "RIFF" or buffer.readstring(buf, 8, 4) ~= "WAVE" then
		error("wav: not a RIFF WAVE file", 0)
	end
	local info
	local dataOffset, dataLength
	local o = 12
	while o + 8 <= len do
		local id = buffer.readstring(buf, o, 4)
		local size = buffer.readu32(buf, o + 4)
		local body = o + 8
		if id == "fmt " and size >= 16 and body + 16 <= len then
			local tag = buffer.readu16(buf, body)
			if tag == 0xFFFE and size >= 40 and body + 26 <= len then
				tag = buffer.readu16(buf, body + 24)
			end
			info = {
				format = tag,
				channels = buffer.readu16(buf, body + 2),
				rate = buffer.readu32(buf, body + 4),
				blockAlign = buffer.readu16(buf, body + 12),
				bits = buffer.readu16(buf, body + 14),
			}
		elseif id == "data" then
			dataOffset = body
			dataLength = math.min(size, len - body)
		end
		o = body + size + size % 2
	end
	if not info then
		error("wav: no fmt chunk", 0)
	end
	if not dataOffset then
		error("wav: no data chunk", 0)
	end
	local f, bits = info.format, info.bits
	if not ((f == 1 and (bits == 8 or bits == 16 or bits == 24 or bits == 32)) or (f == 3 and (bits == 32 or bits == 64))) then
		error(string.format("wav: unsupported format %d with %d bits", f, bits), 0)
	end
	if info.channels < 1 or info.rate < 1 then
		error("wav: bad channel count or rate", 0)
	end
	local frameBytes = info.channels * bits // 8
	if info.blockAlign < frameBytes then
		info.blockAlign = frameBytes
	end
	info.dataOffset = dataOffset
	info.dataLength = dataLength
	info.frames = dataLength // info.blockAlign
	return info
end

-- Averages the channels into a float32 buffer at the file's own rate.
function Codec.wavToMono(buf, info, yieldFn)
	local frames, channels, block = info.frames, info.channels, info.blockAlign
	local bytes = info.bits // 8
	local f, bits = info.format, info.bits
	local out = buffer.create(frames * 4)
	local scale = 1 / channels
	local o = info.dataOffset
	for i = 0, frames - 1 do
		local sum = 0
		local so = o
		for _ = 1, channels do
			local s
			if f == 3 then
				s = if bits == 32 then buffer.readf32(buf, so) else buffer.readf64(buf, so)
			elseif bits == 16 then
				s = buffer.readi16(buf, so) / 32768
			elseif bits == 8 then
				s = (buffer.readu8(buf, so) - 128) / 128
			elseif bits == 24 then
				local v = buffer.readu16(buf, so) + buffer.readu8(buf, so + 2) * 65536
				if v >= 8388608 then
					v -= 16777216
				end
				s = v / 8388608
			else
				s = buffer.readi32(buf, so) / 2147483648
			end
			sum += s
			so += bytes
		end
		buffer.writef32(out, i * 4, sum * scale)
		o += block
		if yieldFn and i % 65536 == 65535 then
			yieldFn()
		end
	end
	return out, frames
end

function Codec.resampleLinear(src, frames, srcRate, dstRate, yieldFn)
	if srcRate == dstRate or frames == 0 then
		return src, frames
	end
	local outFrames = (frames * dstRate) // srcRate
	local out = buffer.create(outFrames * 4)
	local step = srcRate / dstRate
	local last = frames - 1
	for i = 0, outFrames - 1 do
		local p = i * step
		local i0 = p // 1
		local s0 = buffer.readf32(src, i0 * 4)
		local s1 = if i0 < last then buffer.readf32(src, i0 * 4 + 4) else s0
		buffer.writef32(out, i * 4, s0 + (s1 - s0) * (p - i0))
		if yieldFn and i % 65536 == 65535 then
			yieldFn()
		end
	end
	return out, outFrames
end

function Codec.decodeWavMono(buf, yieldFn)
	local info = Codec.parseWav(buf)
	local mono, frames = Codec.wavToMono(buf, info, yieldFn)
	local data, outFrames = Codec.resampleLinear(mono, frames, info.rate, Codec.MIX_RATE, yieldFn)
	return data, outFrames, info
end

-- Playback state for one sound in the mixer; times are seconds, positions are frames at MIX_RATE.
function Codec.newVoice(data, frames, options)
	local rate = Codec.MIX_RATE
	local startFrame, endFrame = 0, frames
	local rMin, rMax = options.regionMin, options.regionMax
	if rMin and rMax and rMin ~= rMax then
		startFrame = math.clamp(rMin * rate, 0, frames)
		endFrame = math.clamp(rMax * rate, startFrame, frames)
	end
	local loopStart, loopEnd = startFrame, endFrame
	local lMin, lMax = options.loopMin, options.loopMax
	if lMin and lMax and lMin ~= lMax then
		loopStart = math.clamp(lMin * rate, startFrame, endFrame)
		loopEnd = math.clamp(lMax * rate, loopStart, endFrame)
	end
	return {
		data = data,
		frames = frames,
		pos = math.max((options.start or 0) * rate, startFrame),
		speed = options.speed or 1,
		gain = options.gain or 1,
		looped = options.looped == true,
		endFrame = endFrame,
		loopStart = loopStart,
		loopEnd = loopEnd,
		finished = false,
	}
end

-- Mixes the voices into a float32 buffer of `frames` samples, clamped to [-1, 1]; sets voice.finished.
function Codec.mix(out, frames, voices)
	buffer.fill(out, 0, 0, frames * 4)
	for _, v in voices do
		if not v.finished then
			local data, last = v.data, v.frames - 1
			local pos, speed, gain = v.pos, math.max(v.speed, 0), v.gain
			local looped = v.looped and v.loopEnd > v.loopStart
			local stop = if looped then v.loopEnd else v.endFrame
			local span = v.loopEnd - v.loopStart
			for i = 0, frames - 1 do
				if pos >= stop then
					if not looped then
						v.finished = true
						break
					end
					while pos >= stop do
						pos -= span
					end
				end
				local i0 = pos // 1
				local s0 = buffer.readf32(data, i0 * 4)
				local s1 = if i0 < last then buffer.readf32(data, i0 * 4 + 4) else s0
				buffer.writef32(out, i * 4, buffer.readf32(out, i * 4) + (s0 + (s1 - s0) * (pos - i0)) * gain)
				pos += speed
			end
			if not v.finished and not looped and pos >= stop then
				v.finished = true
			end
			v.pos = pos
		end
	end
	for i = 0, frames - 1 do
		local s = buffer.readf32(out, i * 4)
		if s > 1 then
			buffer.writef32(out, i * 4, 1)
		elseif s < -1 then
			buffer.writef32(out, i * 4, -1)
		end
	end
end

-- RollOffMode values: 0 Inverse, 1 Linear, 2 LinearSquare, 3 InverseTapered.
function Codec.rolloffGain(mode, distance, minDistance, maxDistance)
	if distance >= maxDistance then
		return 0
	end
	if distance <= minDistance or distance <= 0 then
		return 1
	end
	local inverse = minDistance / distance
	local linear = (maxDistance - distance) / math.max(maxDistance - minDistance, 1e-6)
	if mode == 0 then
		return inverse
	elseif mode == 1 then
		return linear
	elseif mode == 2 then
		return linear * linear
	end
	return math.min(inverse, linear * linear)
end

-- Device texture tier. A touch device without a keyboard counts as mobile.
function Codec.chooseTier(touch, keyboard, savedLevel, memoryMb, steadyFastFrames, hadFailure)
	if hadFailure then
		return "Low"
	end
	local level = savedLevel or 0
	if touch and not keyboard then
		if level >= 1 and level <= 3 then
			return "Low"
		end
		if memoryMb and memoryMb > Codec.LOW_MEMORY_MB then
			return "Low"
		end
		if level >= 7 then
			return "High"
		end
		return "Medium"
	end
	if level >= 9 then
		return "Ultra"
	end
	if level == 0 then
		if (steadyFastFrames or 0) >= Codec.ULTRA_STEADY_FRAMES then
			return "Ultra"
		end
		return "High"
	end
	if level >= 6 then
		return "High"
	end
	return "Medium"
end

local warned = {}
function Codec.warnOnce(key, message)
	if warned[key] then
		return
	end
	warned[key] = true
	warn(Codec.LOG .. " " .. message)
end

function Codec.newPacer(budget)
	local last = os.clock()
	return function()
		if os.clock() - last >= budget then
			task.wait()
			last = os.clock()
		end
	end
end

-- Runs build once per key; concurrent callers wait for the first. Returns value, err.
function Codec.singleFlight(cache, key, build)
	local slot = cache[key]
	if slot then
		while slot.pending do
			task.wait()
		end
		return slot.value, slot.err
	end
	slot = { pending = true }
	cache[key] = slot
	local ok, value, err = pcall(build)
	if ok then
		slot.value, slot.err = value, err
	else
		slot.err = tostring(value)
	end
	slot.pending = false
	return slot.value, slot.err
end

function Codec.findStore(parent, name)
	local store = parent:FindFirstChild(name)
	if store and store:GetAttribute("Schema") == Codec.SCHEMA then
		return store
	end
	return nil
end

-- Stored asset id referenced by a property pair, read from the Content (or the legacy string).
function Codec.readContentId(inst, pair)
	local ok, uri = pcall(function()
		local content = inst[pair[1]]
		return if content == nil then nil else content.Uri
	end)
	if ok then
		return Codec.parseAssetId(uri)
	end
	if pair[2] then
		local okLegacy, text = pcall(function()
			return inst[pair[2]]
		end)
		if okLegacy then
			return Codec.parseAssetId(text)
		end
	end
	return nil
end

function Codec.hasContent(content)
	local ok, present = pcall(function()
		return content ~= nil and content.SourceType ~= Enum.ContentSourceType.None
	end)
	return ok and present
end

function Codec.copyAttributesAndTags(from, to)
	pcall(function()
		for name, value in from:GetAttributes() do
			to:SetAttribute(name, value)
		end
		for _, tag in from:GetTags() do
			to:AddTag(tag)
		end
	end)
end

function Codec.createSurfaceAppearance(assetService, maps, dropOrder)
	local current = table.clone(maps)
	local leftOut = {}
	local ok, result = pcall(assetService.CreateSurfaceAppearanceAsync, assetService, current)
	if ok and result then
		return result, leftOut
	end
	local lastError = result
	for _, key in dropOrder do
		if current[key] ~= nil then
			current[key] = nil
			table.insert(leftOut, key)
			ok, result = pcall(assetService.CreateSurfaceAppearanceAsync, assetService, current)
			if ok and result then
				return result, leftOut
			end
			lastError = result
		end
	end
	return nil, leftOut, tostring(lastError)
end

-- New unparented SurfaceAppearance with the maps `choose(key, content)` replaces, the others kept.
-- choose returns replacementContent?, storedId?. Returns nil when nothing was replaced.
function Codec.rebuildSurfaceAppearance(assetService, sa, choose)
	local maps, ids, kept, replaced = {}, {}, {}, {}
	for _, pair in Codec.SURFACE_MAPS do
		local key = pair[1]
		local okRead, current = pcall(function()
			return sa[pair[2]]
		end)
		local replacement, id = choose(key, if okRead then current else nil)
		if replacement then
			maps[key] = replacement
			ids[key] = id
			table.insert(replaced, key)
		elseif okRead and Codec.hasContent(current) then
			maps[key] = current
			table.insert(kept, key)
		end
	end
	if #replaced == 0 then
		return nil
	end
	local dropOrder = table.clone(kept)
	for _, key in replaced do
		table.insert(dropOrder, key)
	end
	local newSa, leftOut, err = Codec.createSurfaceAppearance(assetService, maps, dropOrder)
	if not newSa then
		return nil, leftOut, err
	end
	for _, prop in { "AlphaMode", "Color", "EmissiveStrength", "EmissiveTint", "ResampleMode" } do
		pcall(function()
			newSa[prop] = sa[prop]
		end)
	end
	newSa.Name = sa.Name
	Codec.copyAttributesAndTags(sa, newSa)
	for _, pair in Codec.SURFACE_MAPS do
		local id = ids[pair[1]]
		if id then
			newSa:SetAttribute("NexaImage_" .. pair[1], id)
		end
	end
	pcall(function()
		newSa:AddTag("NexaImage")
	end)
	return newSa, leftOut
end

local function finite(x)
	return if x ~= x or x == math.huge or x == -math.huge then 0 else x
end

-- Bones and vertex weights of a skinned FileMesh v4-v5 (layout as in our own reader, mesh.rs `read_skin`).
-- Weights are 0-1 and add up to 1. Returns nil for a mesh without bones.
function Codec.readSkin(buf, d)
	if d.boneCount == 0 then
		return nil
	end
	local h = d.vertexOffset - d.headerSize
	local namesLength, subsetCount = buffer.readu32(buf, h + 16), buffer.readu16(buf, h + 20)
	local boneOffset = d.lodOffset + d.lodCount * d.lodSize
	local nameOffset = boneOffset + d.boneCount * 60
	local subsetOffset = nameOffset + namesLength
	need(buf, subsetOffset + subsetCount * 72, "mesh skeleton")
	local bones = table.create(d.boneCount)
	for b = 1, d.boneCount do
		local o = boneOffset + (b - 1) * 60
		local at = nameOffset + buffer.readu32(buf, o)
		local stop = at
		while stop < subsetOffset and buffer.readu8(buf, stop) ~= 0 do
			stop += 1
		end
		local m = table.create(9)
		for k = 1, 9 do
			m[k] = buffer.readf32(buf, o + 8 + k * 4)
		end
		local parent = buffer.readu16(buf, o + 4)
		bones[b] = {
			name = if at < stop then buffer.readstring(buf, at, stop - at) else "Bone" .. b,
			parent = if parent < d.boneCount then parent + 1 else nil,
			cframe = CFrame.new(
				buffer.readf32(buf, o + 48),
				buffer.readf32(buf, o + 52),
				buffer.readf32(buf, o + 56),
				m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8], m[9]
			),
		}
	end
	-- An envelope counts within the bone list of the subset that holds its vertex.
	local subsetOf = buffer.create(math.max(1, d.vertexCount) * 2)
	for s = 1, subsetCount do
		local o = subsetOffset + (s - 1) * 72
		local first = buffer.readu32(buf, o + 8)
		for v = first, math.min(d.vertexCount, first + buffer.readu32(buf, o + 12)) - 1 do
			buffer.writeu16(subsetOf, v * 2, s)
		end
	end
	local envelopes = d.vertexOffset + d.vertexCount * d.vertexSize
	local function influences(v)
		local s = buffer.readu16(subsetOf, v * 2)
		local list = subsetOffset + (s - 1) * 72 + 16
		local ids, weights, sum = {}, {}, 0
		for k = 0, 3 do
			local weight = buffer.readu8(buf, envelopes + v * 8 + 4 + k)
			local bone = buffer.readu8(buf, envelopes + v * 8 + k)
			if s > 0 then
				bone = if bone < math.min(26, buffer.readu32(buf, list)) then buffer.readu16(buf, list + 4 + bone * 2) else d.boneCount
			end
			if weight > 0 and bone < d.boneCount then
				table.insert(ids, bone + 1)
				table.insert(weights, weight)
				sum += weight
			end
		end
		for k, weight in weights do
			weights[k] = weight / sum
		end
		return ids, weights
	end
	return { bones = bones, influences = influences }
end

-- Roblox's own head files shorten the names of the face controls; other files write them out.
local FACE_SIDES = { l_ = "Left", r_ = "Right", c_ = "" }
local FACE_CONTROLS = {
	COR = "Corrugator", CR = "ChinRaiser", CRUL = "ChinRaiserUpperLip", ELD = "EyesLookDown", ELL = "EyesLookLeft",
	ELR = "EyesLookRight", ELU = "EyesLookUp", FN = "Funneler", FP = "FlatPucker", JD = "JawDrop", JL = "JawLeft",
	JR = "JawRight", LLS = "LowerLipSuck", LP = "LipPresser", LPT = "LipsTogether", ML = "MouthLeft", MR = "MouthRight",
	PK = "Pucker", TD = "TongueDown", TO = "TongueOut", TU = "TongueUp", ULS = "UpperLipSuck", BL = "BrowLowerer",
	CHP = "CheekPuff", CHR = "CheekRaiser", DM = "Dimpler", EC = "EyeClosed", EULR = "EyeUpperLidRaiser",
	IBR = "InnerBrowRaiser", LCD = "LipCornerDown", LCP = "LipCornerPuller", LLD = "LowerLipDepressor",
	LS = "LipStretcher", NW = "NoseWrinkler", OBR = "OuterBrowRaiser", ULR = "UpperLipRaiser",
}

-- The face poses of a FileMesh v5 (layout as in our own reader, mesh.rs `parse_facs_block`), nil without any.
-- Each pose has 1 to 3 FacsActionUnits, the indices of the bones it moves and their CFrames.
function Codec.readFace(buf, d, skin)
	local h = d.vertexOffset - d.headerSize
	if d.version ~= "version 5.00" or buffer.readu32(buf, h + 28) == 0 then
		return nil
	end
	local at = d.lodOffset + d.lodCount * d.lodSize + d.boneCount * 60 + buffer.readu32(buf, h + 16) + buffer.readu16(buf, h + 20) * 72
	need(buf, at + buffer.readu32(buf, h + 28), "face poses")
	local boneBytes, controlBytes, matrixBytes = buffer.readu32(buf, at), buffer.readu32(buf, at + 4), buffer.readu32(buf, at + 8)
	local pairBytes, tripleBytes = buffer.readu32(buf, at + 16), buffer.readu32(buf, at + 20)
	at += 24
	local function names(length)
		local list = string.split(buffer.readstring(buf, at, length), "\0")
		if list[#list] == "" then
			table.remove(list)
		end
		at += length
		return list
	end
	local bones, controls = names(boneBytes), names(controlBytes)
	local slot = {}
	for b, bone in skin.bones do
		slot[bone.name] = b
	end
	for row, name in bones do
		bones[row] = slot[name] or 0
	end
	local units = {}
	for i, name in controls do
		local side, short = FACE_SIDES[string.sub(name, 1, 2)], FACE_CONTROLS[string.sub(name, 3)]
		local ok, unit = pcall(function()
			return Enum.FacsActionUnit[if side and short then side .. short else name]
		end)
		units[i] = if ok then unit else false
	end
	-- Six matrices, a row per bone and a column per pose: position, then rotation about X, Y, Z in degrees.
	local cells, cols, m = {}, 0, at
	for k = 1, 6 do
		local version, rows = buffer.readu16(buf, m), buffer.readu32(buf, m + 2)
		cols = buffer.readu32(buf, m + 6)
		m += 10
		if rows ~= #bones or (version ~= 1 and version ~= 2) then
			error("unknown face pose layout", 0)
		end
		local first = m
		if version == 1 then
			cells[k] = function(i)
				return buffer.readf32(buf, first + i * 4)
			end
			m += rows * cols * 4
		else
			local low, high = buffer.readf32(buf, m), buffer.readf32(buf, m + 4)
			cells[k] = function(i)
				return low + buffer.readu16(buf, first + 8 + i * 2) * (high - low) / 65535
			end
			m += 8 + rows * cols * 2
		end
	end
	at += matrixBytes
	local columns = {}
	for i in controls do
		columns[i] = { i }
	end
	for size, length in { [2] = pairBytes, [3] = tripleBytes } do
		local base = if size == 2 then #controls else #controls + pairBytes // 4
		local start = if size == 2 then at else at + pairBytes
		for i = 0, length // (size * 2) - 1 do
			local list = table.create(size)
			for k = 1, size do
				list[k] = buffer.readu16(buf, start + i * size * 2 + (k - 1) * 2) + 1
			end
			columns[base + i + 1] = list
		end
	end
	local poses = {}
	for col, list in columns do
		local pose = { units = {}, bones = {}, cframes = {} }
		for k, control in list do
			pose.units[k] = units[control] or nil
		end
		if #pose.units == #list and col <= cols then
			for row, b in bones do
				local v = table.create(6)
				for k = 1, 6 do
					v[k] = finite(cells[k]((row - 1) * cols + col - 1))
				end
				local moves = math.max(math.abs(v[1]), math.abs(v[2]), math.abs(v[3])) >= 1e-7
				local turns = math.max(math.abs(v[4]), math.abs(v[5]), math.abs(v[6])) >= 1e-5
				if b > 0 and (moves or turns) then
					table.insert(pose.bones, b)
					table.insert(pose.cframes, CFrame.new(v[1], v[2], v[3]) * CFrame.Angles(math.rad(v[4]), math.rad(v[5]), math.rad(v[6])))
				end
			end
		end
		if #pose.bones > 0 then
			table.insert(poses, pose)
		end
	end
	-- Only virtual bones, which FaceControls moves, take part in face poses.
	for _, b in bones do
		if b > 0 then
			skin.bones[b].virtual = true
		end
	end
	return poses
end

-- Names a part whose mesh has bones but came out of Roblox without them.
-- CreateDataModelContentAsync did that at release; Roblox staff report it fixed on 26 May 2026
-- (DevForum topic 4541898, posts 125 and 127).
function Codec.warnStiff(part, id, skinned)
	if skinned and not part.HasSkinnedMesh then
		Codec.warnOnce("stiff:" .. id, part:GetFullName() .. " does not bend: mesh " .. id .. " has bones, but Roblox built it without them")
	end
end

-- Gives an EditableMesh the skeleton and weights of `skin`; vIds[i] is the vertex made from prep.order[i].
-- Roblox joins these bones to Bone instances by name, as it does for an uploaded skinned mesh.
function Codec.addSkin(em, skin, prep, vIds, pace)
	local ids = table.create(#skin.bones)
	for b, bone in skin.bones do
		ids[b] = em:AddBone({ Name = bone.name, CFrame = bone.cframe, Virtual = bone.virtual == true })
	end
	for b, bone in skin.bones do
		if bone.parent then
			em:SetBoneParent(ids[b], ids[bone.parent])
		end
	end
	for i, vertex in vIds do
		local bones, weights = skin.influences(buffer.readu32(prep.order, (i - 1) * 4))
		if #bones > 0 then
			for k, b in bones do
				bones[k] = ids[b]
			end
			em:SetVertexBones(vertex, bones)
			em:SetVertexBoneWeights(vertex, weights)
		end
		if pace and i % 1024 == 0 then
			pace()
		end
	end
	return ids
end

-- Gives an EditableMesh the face poses of `poses`; ids[b] is the bone made from skin.bones[b].
function Codec.addFace(em, poses, ids)
	for _, pose in poses do
		local bones = table.create(#pose.bones)
		for k, b in pose.bones do
			bones[k] = ids[b]
		end
		if #pose.units == 1 then
			em:SetFacsPose(pose.units[1], bones, pose.cframes)
		else
			em:SetFacsCorrectivePose(pose.units, bones, pose.cframes)
		end
	end
end

local function batchFill(em, prep, positions, normals, uvs, colors, alphas)
	local A = Enum.MeshAttribute
	local vIds = em:BatchAdd(A.Vertex, positions)
	local nIds = em:BatchAdd(A.Normal, normals)
	local uIds = em:BatchAdd(A.UV, uvs)
	local cIds = if colors then em:BatchAdd(A.Color, colors, alphas) else nil
	local n = prep.vertexCount
	if #vIds ~= n or #nIds ~= n or #uIds ~= n or (cIds and #cIds ~= n) then
		error("BatchAdd returned the wrong number of ids", 0)
	end
	local count = prep.triangleCount
	local fv, fn, fu = table.create(count), table.create(count), table.create(count)
	local fc = if cIds then table.create(count) else nil
	for f = 1, count do
		local o = (f - 1) * 12
		local a = buffer.readu32(prep.faces, o) + 1
		local b = buffer.readu32(prep.faces, o + 4) + 1
		local c = buffer.readu32(prep.faces, o + 8) + 1
		fv[f] = { vIds[a], vIds[b], vIds[c] }
		fn[f] = { nIds[a], nIds[b], nIds[c] }
		fu[f] = { uIds[a], uIds[b], uIds[c] }
		if fc then
			fc[f] = { cIds[a], cIds[b], cIds[c] }
		end
	end
	local fIds = em:BatchAdd(A.Face, fv)
	if #fIds ~= count then
		error("BatchAdd(Face) returned the wrong number of ids", 0)
	end
	em:BatchSetFaceAttributes(fIds, fn)
	em:BatchSetFaceAttributes(fIds, fu)
	if fc then
		em:BatchSetFaceAttributes(fIds, fc)
	end
	em:RemoveUnused()
	return vIds
end

local function singleFill(em, prep, positions, normals, uvs, colors, alphas, pace)
	local n = prep.vertexCount
	local vIds, nIds, uIds = table.create(n), table.create(n), table.create(n)
	local cIds = if colors then table.create(n) else nil
	for i = 1, n do
		vIds[i] = em:AddVertex(positions[i])
		nIds[i] = em:AddNormal(normals[i])
		uIds[i] = em:AddUV(uvs[i])
		if cIds then
			cIds[i] = em:AddColor(colors[i], alphas[i])
		end
		if pace and i % 1024 == 0 then
			pace()
		end
	end
	for f = 1, prep.triangleCount do
		local o = (f - 1) * 12
		local a = buffer.readu32(prep.faces, o) + 1
		local b = buffer.readu32(prep.faces, o + 4) + 1
		local c = buffer.readu32(prep.faces, o + 8) + 1
		local fid = em:AddTriangle(vIds[a], vIds[b], vIds[c])
		em:SetFaceNormals(fid, { nIds[a], nIds[b], nIds[c] })
		em:SetFaceUVs(fid, { uIds[a], uIds[b], uIds[c] })
		if cIds then
			em:SetFaceColors(fid, { cIds[a], cIds[b], cIds[c] })
		end
		if pace and f % 1024 == 0 then
			pace()
		end
	end
	em:RemoveUnused()
	return vIds
end

-- Builds an EditableMesh from FileMesh bytes. Returns em or nil, err; a third value notes a fallback.
function Codec.buildEditableMesh(assetService, payload, d, prep, pace)
	local notes = {}
	local okSkin, skin = pcall(Codec.readSkin, payload, d)
	if not okSkin then
		table.insert(notes, "bones are unreadable, so the mesh does not bend: " .. tostring(skin))
		skin = nil
	end
	local okFace, poses = true, nil
	if skin then
		okFace, poses = pcall(Codec.readFace, payload, d, skin)
	end
	local function finish(em, vIds)
		if skin then
			local ok, err = pcall(Codec.addSkin, em, skin, prep, vIds, pace)
			if ok and okFace and poses then
				okFace, poses = pcall(Codec.addFace, em, poses, err)
			end
			if not okFace then
				table.insert(notes, "face poses could not be rebuilt, so the face does not move: " .. tostring(poses))
			end
			if not ok then
				for _, bone in em:GetBones() do
					em:RemoveBone(bone)
				end
				table.insert(notes, "bones could not be rebuilt, so the mesh does not bend: " .. tostring(err))
			end
		end
		return em, nil, if #notes > 0 then table.concat(notes, "; ") else nil
	end
	local n = prep.vertexCount
	local positions, normals, uvs = table.create(n), table.create(n), table.create(n)
	local colors = if prep.anyColor then table.create(n) else nil
	local alphas = if prep.anyColor then table.create(n) else nil
	for i = 1, n do
		local px, py, pz, nx, ny, nz, u, v, r, g, b, a = Codec.readVertex(payload, d, buffer.readu32(prep.order, (i - 1) * 4))
		positions[i] = Vector3.new(finite(px), finite(py), finite(pz))
		nx, ny, nz = finite(nx), finite(ny), finite(nz)
		normals[i] = if nx * nx + ny * ny + nz * nz > 1e-12 then Vector3.new(nx, ny, nz) else Vector3.yAxis
		uvs[i] = Vector2.new(finite(u), finite(v))
		if colors then
			colors[i] = Color3.fromRGB(r, g, b)
			alphas[i] = a / 255
		end
		if pace and i % 4096 == 0 then
			pace()
		end
	end
	local okCreate, em = pcall(assetService.CreateEditableMesh, assetService)
	if not okCreate or not em then
		return nil, "CreateEditableMesh failed (editable memory budget): " .. tostring(em)
	end
	local okBatch, filled = pcall(batchFill, em, prep, positions, normals, uvs, colors, alphas)
	if okBatch then
		return finish(em, filled)
	end
	table.insert(notes, "EditableMesh batch API failed (" .. tostring(filled) .. "); used the per-element API")
	em:Destroy()
	okCreate, em = pcall(assetService.CreateEditableMesh, assetService)
	if not okCreate or not em then
		return nil, "CreateEditableMesh failed (editable memory budget): " .. tostring(em)
	end
	okBatch, filled = pcall(singleFill, em, prep, positions, normals, uvs, colors, alphas, pace)
	if not okBatch then
		em:Destroy()
		return nil, "EditableMesh build failed: " .. tostring(filled)
	end
	return finish(em, filled)
end

-- Opaque DataModel content for an EditableMesh/EditableImage. Returns content or nil, err.
-- Roblox's release post says this content replicates server to client and works in published
-- experiences (DevForum, Roblox staff, "[Full Release] Introducing CreateDataModelContent", topic 4541898).
function Codec.dataModelContent(assetService, editable)
	local ok, result, content = pcall(function()
		return assetService:CreateDataModelContentAsync(Content.fromObject(editable))
	end)
	if not ok then
		return nil, "CreateDataModelContentAsync failed: " .. tostring(result)
	end
	if result ~= Enum.CreateContentResult.Success then
		return nil, "CreateDataModelContentAsync returned " .. tostring(result)
	end
	return content
end

-- Mesh content from FileMesh bytes. Returns content, err, note, keptEditable (object fallback only).
function Codec.meshContent(assetService, payload, allowObjectContent, pace)
	local d = Codec.parseMesh(payload)
	local prep = Codec.prepareMesh(payload, d)
	if prep.vertexCount > Codec.MAX_MESH_VERTICES or prep.triangleCount > Codec.MAX_MESH_TRIANGLES then
		return nil,
			string.format(
				"%d vertices / %d triangles exceed the EditableMesh limit (%d / %d)",
				prep.vertexCount,
				prep.triangleCount,
				Codec.MAX_MESH_VERTICES,
				Codec.MAX_MESH_TRIANGLES
			)
	end
	if prep.triangleCount == 0 then
		return nil, "mesh has no usable triangles"
	end
	local notes = {}
	local em, err, note = Codec.buildEditableMesh(assetService, payload, d, prep, pace)
	if not em then
		return nil, err
	end
	if note then
		table.insert(notes, note)
	end
	local content, contentError = Codec.dataModelContent(assetService, em)
	if content then
		em:Destroy()
		return content, nil, if #notes > 0 then table.concat(notes, "; ") else nil
	end
	if allowObjectContent then
		table.insert(notes, contentError .. "; using the EditableMesh directly")
		return Content.fromObject(em), nil, table.concat(notes, "; "), em
	end
	em:Destroy()
	return nil, contentError
end

function Codec.newEditableImage(assetService, w, h)
	local okCreate, ei = pcall(assetService.CreateEditableImage, assetService, { Size = Vector2.new(w, h) })
	if not okCreate or not ei then
		return nil, "CreateEditableImage " .. w .. "x" .. h .. " failed: " .. tostring(ei)
	end
	return ei
end

-- Image content from RGBA8 pixels written into `ei` (which this takes over).
-- Returns content, err, keptEditable (object fallback only).
function Codec.imageContent(assetService, ei, rgba, w, h, allowObjectContent)
	local okWrite, writeError = pcall(ei.WritePixelsBuffer, ei, Vector2.zero, Vector2.new(w, h), rgba)
	if not okWrite then
		ei:Destroy()
		return nil, "WritePixelsBuffer failed: " .. tostring(writeError)
	end
	local content, err = Codec.dataModelContent(assetService, ei)
	if content then
		ei:Destroy()
		return content
	end
	if allowObjectContent then
		return Content.fromObject(ei), err, ei
	end
	ei:Destroy()
	return nil, err
end

-- Builds an image at the largest stored level fitting `target`, one tier lower after every failure.
-- Roblox documents EditableImage.Size as at most 1024x1024 (engine API reference, EditableImage.Size);
-- trying larger stored levels first and stepping down is ours.
-- The EditableImage is created before the level is decoded, so a size the device refuses costs no
-- transfer or decoding. ctx: assetService, decode(level) -> rgba, pace, allowObjectContent. Returns
-- { content, w, h, editable?, notes, failed } or nil, err, failed; failed lists the sides that failed.
function Codec.buildImage(levels, target, ctx)
	local notes = {}
	local failed = {}
	local rgba, w, h, decodedLevel
	while true do
		local index = Codec.pickLevel(levels, target)
		local level = levels[index or Codec.smallestLevel(levels)]
		local pw, ph = level.w, level.h
		while math.max(pw, ph) > target do
			pw, ph = math.max(1, pw // 2), math.max(1, ph // 2)
		end
		local ei, err = Codec.newEditableImage(ctx.assetService, pw, ph)
		if ei then
			local okPixels, pixelError = pcall(function()
				if decodedLevel ~= level then
					rgba, w, h, decodedLevel = ctx.decode(level), level.w, level.h, level
					if level.level > 0 then
						table.insert(notes, "stored copy " .. level.level)
					end
				end
				if w ~= pw or h ~= ph then
					while w > pw or h > ph do
						rgba, w, h = Codec.downscale2x(rgba, w, h, ctx.pace)
					end
					table.insert(notes, "downscaled")
				end
			end)
			if not okPixels then
				ei:Destroy()
				error(pixelError, 0)
			end
			local content, contentError, editable = Codec.imageContent(ctx.assetService, ei, rgba, w, h, ctx.allowObjectContent)
			if content then
				if contentError then
					table.insert(notes, contentError .. "; using the EditableImage directly")
				end
				return { content = content, w = w, h = h, editable = editable, notes = table.concat(notes, ", "), failed = failed }
			end
			err = contentError
		end
		table.insert(failed, math.max(pw, ph))
		local lower = Codec.nextLowerTier(math.max(pw, ph))
		if not lower then
			return nil, err, failed
		end
		table.insert(notes, err)
		target = lower
	end
end

-- Scales GUI image rectangles from the size they were last scaled for to the new built/source ratio.
function Codec.rescaleGuiRects(inst, fx, fy)
	local okPrev, prev = pcall(inst.GetAttribute, inst, "NexaRectScale")
	local px, py = 1, 1
	if okPrev and typeof(prev) == "Vector2" and prev.X > 0 and prev.Y > 0 then
		px, py = prev.X, prev.Y
	end
	if fx == px and fy == py then
		return
	end
	pcall(function()
		local scale = Vector2.new(fx / px, fy / py)
		inst.ImageRectOffset *= scale
		inst.ImageRectSize *= scale
		local slice = inst.SliceCenter
		inst.SliceCenter = Rect.new(slice.Min.X * scale.X, slice.Min.Y * scale.Y, slice.Max.X * scale.X, slice.Max.Y * scale.Y)
		inst:SetAttribute("NexaRectScale", if fx == 1 and fy == 1 then nil else Vector2.new(fx, fy))
	end)
end
-- End of Codec.

if NEXA_TEST then
	return Codec
end

local AssetService = game:GetService("AssetService")
local CollectionService = game:GetService("CollectionService")
local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local RunService = game:GetService("RunService")
local SoundService = game:GetService("SoundService")
local UserInputService = game:GetService("UserInputService")
local Workspace = game:GetService("Workspace")

local LOG = Codec.LOG
local started = os.clock()
local player = Players.LocalPlayer
local DELIVERY = "NexaAssetDelivery"
local CONVERT_DELAY = 2
local DELIVERY_TIMEOUT = 30
local RETRY_AFTER = 30
local TIER_INTERVAL = 5
local MAX_MIX_FRAMES = 4096

local directory = ReplicatedStorage:WaitForChild("NexaContent", 300)
if not directory or directory:GetAttribute("Schema") ~= Codec.SCHEMA then
	return
end
local okEncoding, EncodingService = pcall(game.GetService, game, "EncodingService")
if not okEncoding then
	EncodingService = nil
end
local pace = Codec.newPacer(0.004)

local function readProp(inst, prop)
	local ok, value = pcall(function()
		return inst[prop]
	end)
	return if ok then value else nil
end

-- Strong keys: an Instance used as a weak key can drop out while the Instance still exists.
local consumed = {}

-- require() caches its result per ModuleScript, so a module already used is required through a clone.
local function decodeModule(module)
	if not EncodingService then
		error("EncodingService is unavailable", 0)
	end
	local source = module
	if consumed[module] then
		source = module:Clone()
		source:ClearAllChildren()
		source.Parent = module.Parent
	end
	consumed[module] = true
	local okRequire, pieces = pcall(require, source)
	if source ~= module then
		source:Destroy()
	end
	if not okRequire then
		error("require failed: " .. tostring(pieces), 0)
	end
	local payload = Codec.decodePayload(pieces, EncodingService, Enum.CompressionAlgorithm.Zstd, tonumber(module:GetAttribute("Bytes")))
	table.clear(pieces)
	return payload
end

local sounds = { tracked = 0 }

-- Studio only: mixes embedded WAV sounds into one AudioStreamWriter, since a Sound plays an uploaded
-- asset (engine API reference, Sound.SoundId). Roblox documents AudioStreamWriter as usable only in
-- Studio and not in Team Create (engine API reference, AudioStreamWriter). WAV-only decoding is ours.
local function runSoundShim()
	local count = tonumber(directory:GetAttribute("EmbeddedSounds")) or 0
	if not RunService:IsStudio() then
		if count > 0 then
			print(string.format("%s %d embedded sounds play only in Roblox Studio; upload them to Roblox for live games", LOG, count))
		end
		return
	end
	local store = ReplicatedStorage:FindFirstChild("NexaSounds") or ReplicatedStorage:WaitForChild("NexaSounds", 10)
	if not store or store:GetAttribute("Schema") ~= Codec.SCHEMA then
		return
	end
	local modules = {}
	for _, module in store:GetChildren() do
		local id = Codec.parseAssetId("rbxassetid://" .. module.Name)
		if id and module:IsA("ModuleScript") and module:GetAttribute("Kind") == "sound" then
			modules[id] = module
		end
	end
	if next(modules) == nil then
		return
	end
	local okWriter, writer = pcall(Instance.new, "AudioStreamWriter")
	local okOutput, output = pcall(Instance.new, "AudioDeviceOutput")
	local okWire, wire = pcall(Instance.new, "Wire")
	if not (okWriter and okOutput and okWire) then
		Codec.warnOnce("soundshim", "AudioStreamWriter is unavailable (Studio only, not in Team Create); embedded sounds stay silent")
		return
	end
	local shim = Instance.new("Folder")
	shim.Name = "NexaSoundShim"
	shim.Archivable = false
	pcall(function()
		writer.Layout = Enum.AudioChannelLayout.Mono
	end)
	local layoutChannels = { Mono = 1, Stereo = 2, Quad = 4, Surround_5 = 5, Surround_5_1 = 6, Surround_7_1 = 8, Surround_7_1_4 = 12 }
	local layout = readProp(writer, "Layout")
	local channels = if layout then layoutChannels[layout.Name] or 1 else 1
	writer.Parent = shim
	output.Parent = shim
	local okWiring, wiringError = pcall(function()
		wire.SourceInstance = writer
		wire.TargetInstance = output
		wire.Parent = shim
	end)
	if not okWiring then
		Codec.warnOnce("soundwire", "wiring the AudioStreamWriter failed, embedded sounds stay silent: " .. tostring(wiringError))
		return
	end
	shim.Parent = SoundService

	local decoded = {}
	local function soundData(id)
		local entry = decoded[id]
		if entry then
			return entry
		end
		entry = {}
		decoded[id] = entry
		task.spawn(function()
			local module = modules[id]
			local format = module:GetAttribute("Format")
			if format ~= "wav" then
				Codec.warnOnce("soundformat:" .. id, string.format("sound %s is %s; the Studio shim plays WAV only", id, tostring(format)))
				return
			end
			local ok, err = pcall(function()
				entry.data, entry.frames = Codec.decodeWavMono(decodeModule(module), pace)
			end)
			if not ok then
				Codec.warnOnce("sounddecode:" .. id, string.format("sound %s failed to decode: %s", id, tostring(err)))
			end
		end)
		return entry
	end

	local tracked = {}
	local SOUND_PROP = { "AudioContent", "SoundId" }

	local function untrack(sound)
		local st = tracked[sound]
		if st then
			for _, connection in st.connections do
				connection:Disconnect()
			end
			tracked[sound] = nil
			sounds.tracked -= 1
		end
	end

	local function track(sound)
		local id = Codec.readContentId(sound, SOUND_PROP)
		local st = tracked[sound]
		if st and st.id == id then
			return
		end
		untrack(sound)
		if not id or not modules[id] then
			return
		end
		st = { id = id, connections = {} }
		tracked[sound] = st
		sounds.tracked += 1
		soundData(id)
		local function flag(name)
			return function()
				st[name] = true
			end
		end
		for event, name in { Played = "restart", Stopped = "stop", Paused = "pause" } do
			pcall(function()
				table.insert(st.connections, sound[event]:Connect(flag(name)))
			end)
		end
		table.insert(st.connections, sound.Destroying:Connect(function()
			untrack(sound)
		end))
	end

	local function watch(sound)
		track(sound)
		pcall(function()
			sound:GetPropertyChangedSignal("SoundId"):Connect(function()
				track(sound)
			end)
		end)
	end

	-- Protected instances (CoreGui) raise on any member access, so the whole check runs in pcall.
	local function isSound(inst)
		local ok, result = pcall(function()
			return inst:IsA("Sound")
		end)
		return ok and result
	end
	local all = {}
	for _, root in { Workspace, SoundService, ReplicatedStorage, game:GetService("Lighting"), game:GetService("StarterGui"), player } do
		root.DescendantAdded:Connect(function(inst)
			if isSound(inst) then
				watch(inst)
			end
		end)
		local okList, list = pcall(root.GetDescendants, root)
		if okList then
			table.move(list, 1, #list, #all + 1, all)
		end
	end
	for i, inst in all do
		if isSound(inst) then
			watch(inst)
		end
		if i % 4096 == 0 then
			task.wait()
		end
	end

	local function groupVolume(sound)
		local volume = 1
		local group = readProp(sound, "SoundGroup")
		while group and group:IsA("SoundGroup") do
			volume *= group.Volume
			group = group.Parent
		end
		return volume
	end

	local function distanceGain(sound, listener)
		local parent = sound.Parent
		local position
		if parent and parent:IsA("BasePart") then
			position = parent.Position
		elseif parent and parent:IsA("Attachment") then
			position = parent.WorldPosition
		end
		if not position or not listener then
			return 1
		end
		return Codec.rolloffGain(sound.RollOffMode.Value, (position - listener).Magnitude, sound.RollOffMinDistance, sound.RollOffMaxDistance)
	end

	local function startVoice(sound, st)
		local entry = soundData(st.id)
		if not entry.data then
			return
		end
		local options = { start = sound.TimePosition, looped = sound.Looped }
		if readProp(sound, "PlaybackRegionsEnabled") then
			local region, loop = sound.PlaybackRegion, sound.LoopRegion
			options.regionMin, options.regionMax = region.Min, region.Max
			options.loopMin, options.loopMax = loop.Min, loop.Max
		end
		st.voice = Codec.newVoice(entry.data, entry.frames, options)
		st.paused = false
	end

	local function step()
		local camera = Workspace.CurrentCamera
		local listener = if camera then camera.CFrame.Position else nil
		local active = {}
		for sound, st in tracked do
			if st.stop then
				st.stop, st.voice, st.paused = false, nil, false
			end
			if st.restart then
				st.restart, st.voice = false, nil
			end
			if st.pause then
				st.pause, st.paused = false, st.voice ~= nil
			end
			if sound.Parent == nil then
				st.voice = nil
			elseif sound.Playing then
				if st.paused then
					st.paused = false
				elseif not st.voice then
					startVoice(sound, st)
				end
			elseif st.voice then
				st.paused = true
			end
			local voice = st.voice
			if voice and not st.paused then
				voice.gain = sound.Volume * groupVolume(sound) * distanceGain(sound, listener)
				voice.speed = sound.PlaybackSpeed
				voice.looped = sound.Looped
				table.insert(active, sound)
			end
		end
		if #active == 0 then
			return
		end
		local frames = math.min(writer:Space(), MAX_MIX_FRAMES)
		if frames <= 0 then
			return
		end
		local voices = table.create(#active)
		for i, sound in active do
			voices[i] = tracked[sound].voice
		end
		local out = buffer.create(frames * 4)
		Codec.mix(out, frames, voices)
		writer:Write(table.create(channels, out))
		for _, sound in active do
			local st = tracked[sound]
			if st and st.voice and st.voice.finished then
				st.voice = nil
				pcall(sound.Stop, sound)
			end
		end
	end

	local failing = false
	RunService.RenderStepped:Connect(function()
		local ok, err = pcall(step)
		if not ok and not failing then
			failing = true
			Codec.warnOnce("soundstep", "sound shim step failed: " .. tostring(err))
		end
	end)
end

task.spawn(function()
	local ok, err = pcall(runSoundShim)
	if not ok then
		Codec.warnOnce("soundshim", "sound shim stopped: " .. tostring(err))
	end
end)

while directory:GetAttribute("Ready") ~= true do
	directory:GetAttributeChangedSignal("Ready"):Wait()
end

local stored = {}
local index = directory:FindFirstChild("Index")
if index then
	for _, value in index:GetChildren() do
		if value:IsA("StringValue") then
			for id in string.gmatch(value.Value, "%d+") do
				stored[id] = true
			end
		end
	end
end

local requestEvent = directory:WaitForChild("Request", 30)
local deliveredEvent = directory:WaitForChild("Delivered", 30)
local stats = { converted = 0, failed = 0 }

local ensureQueue, ensureQueued, ensureFlushing = {}, {}, false

local function requestEnsure(id)
	if ensureQueued[id] or not requestEvent then
		return
	end
	ensureQueued[id] = true
	table.insert(ensureQueue, id)
	if not ensureFlushing then
		ensureFlushing = true
		task.delay(0.25, function()
			while #ensureQueue > 0 do
				local batch = {}
				for _ = 1, math.min(16, #ensureQueue) do
					table.insert(batch, table.remove(ensureQueue, 1))
				end
				requestEvent:FireServer({ op = "ensure", ids = batch })
				task.wait(1)
			end
			ensureFlushing = false
		end)
	end
end

-- The directory entry the server made for a stored id, asking the server to build it when missing.
local function carrierFor(id, className)
	local carrier = directory:FindFirstChild(id)
	if carrier and carrier.ClassName == className then
		return carrier
	end
	requestEnsure(id)
	local deadline = os.clock() + DELIVERY_TIMEOUT
	while os.clock() < deadline do
		task.wait(0.25)
		carrier = directory:FindFirstChild(id)
		if carrier and carrier.ClassName == className then
			return carrier
		end
	end
	return nil
end

local records = {}

-- Instances showing each stored image, read from the NexaImage tag and the NexaImage_<property>
-- attributes the server and this script set, so no Instance references are kept between passes.
local function imageUsers()
	local byId = {}
	local okTagged, tagged = pcall(CollectionService.GetTagged, CollectionService, "NexaImage")
	if not okTagged then
		return byId
	end
	for _, inst in tagged do
		local ok, attributes = pcall(inst.GetAttributes, inst)
		if ok then
			for name, value in attributes do
				if type(value) == "string" and stored[value] and string.sub(name, 1, 10) == "NexaImage_" then
					local entry = byId[value]
					if not entry then
						entry = { instances = {}, count = 0 }
						byId[value] = entry
					end
					local props = entry.instances[inst]
					if not props then
						props = {}
						entry.instances[inst] = props
						entry.count += 1
					end
					props[string.sub(name, 11)] = true
				end
			end
		end
	end
	return byId
end

local function imageRecord(id)
	return Codec.singleFlight(records, id, function()
		local carrier = carrierFor(id, "ImageLabel")
		if not carrier then
			return nil
		end
		local srcW, srcH = Codec.parseSize(carrier:GetAttribute("Source"))
		local builtW, builtH = Codec.parseSize(carrier:GetAttribute("Built"))
		return {
			id = id,
			carrier = carrier,
			priority = tonumber(carrier:GetAttribute("Priority")) or 0,
			maxSize = tonumber(carrier:GetAttribute("MaxSize")),
			srcW = srcW,
			srcH = srcH,
			builtW = builtW,
			builtH = builtH,
			levels = Codec.parseLevels(carrier:GetAttribute("Levels")),
			retryAfter = 0,
		}
	end)
end

local function currentContent(rec)
	if rec.localBuilt then
		return rec.localBuilt.content
	end
	return readProp(rec.carrier, "ImageContent")
end

local function currentSize(rec)
	if rec.localBuilt then
		return rec.localBuilt.w, rec.localBuilt.h
	end
	return rec.builtW, rec.builtH
end

local function setImage(inst, prop, rec)
	local content = currentContent(rec)
	if not content then
		return false
	end
	local ok, err = pcall(function()
		inst[prop] = content
	end)
	if not ok then
		Codec.warnOnce("clientassign:" .. prop, "setting " .. inst.ClassName .. "." .. prop .. " failed: " .. tostring(err))
		return false
	end
	if prop == "ImageContent" and rec.srcW > 0 and rec.srcH > 0 then
		local w, h = currentSize(rec)
		Codec.rescaleGuiRects(inst, w / rec.srcW, h / rec.srcH)
	end
	return true
end

-- Replaces a SurfaceAppearance with one using the current content of its stored maps.
local function replaceSurface(sa)
	local newSa, leftOut, err = Codec.rebuildSurfaceAppearance(AssetService, sa, function(key, current)
		local id = sa:GetAttribute("NexaImage_" .. key)
		if type(id) ~= "string" then
			id = if current then Codec.parseAssetId(current.Uri) else nil
		end
		local rec = id and stored[id] and imageRecord(id)
		if rec then
			return currentContent(rec), id
		end
		return nil, nil
	end)
	if leftOut and #leftOut > 0 then
		Codec.warnOnce("clientsaleft", "client CreateSurfaceAppearanceAsync rejected " .. table.concat(leftOut, ", ") .. "; left out")
	end
	if not newSa then
		if err then
			Codec.warnOnce("clientsa", "client SurfaceAppearance rebuild failed: " .. tostring(err))
		end
		return nil
	end
	newSa:SetAttribute("NexaLocal", true)
	newSa.Parent = sa.Parent
	sa:Destroy()
	return newSa
end

local protoCache = {}

local function convertMesh(part, id)
	local carrier = carrierFor(id, "MeshPart")
	if not carrier then
		Codec.warnOnce("clientmesh:" .. id, "mesh " .. id .. " has no directory entry; the part keeps its original mesh")
		return
	end
	local collision = readProp(part, "CollisionFidelity")
	local render = readProp(part, "RenderFidelity")
	local fluid = readProp(part, "FluidFidelity")
	local key = table.concat({ id, tostring(collision), tostring(render), tostring(fluid) }, "|")
	local proto = Codec.singleFlight(protoCache, key, function()
		local ok, result = pcall(function()
			return AssetService:CreateMeshPartAsync(carrier.MeshContent, {
				CollisionFidelity = collision,
				RenderFidelity = render,
				FluidFidelity = fluid,
			})
		end)
		if ok and result then
			return result
		end
		Codec.warnOnce("clientproto", "client CreateMeshPartAsync failed (" .. tostring(result) .. "); copying the directory MeshPart, whose collision fidelity is Box")
		return carrier
	end)
	local texture = readProp(part, "TextureContent")
	local ok, err = pcall(part.ApplyMesh, part, proto)
	if not ok then
		Codec.warnOnce("clientapply", "client ApplyMesh failed: " .. tostring(err))
		return
	end
	if texture then
		pcall(function()
			part.TextureContent = texture
		end)
	end
	Codec.warnStiff(part, id, carrier.HasSkinnedMesh)
	part:SetAttribute("NexaMeshId", id)
	stats.converted += 1
end

-- Converts an instance the server did not reach (client-created or client-changed).
local function convertLocal(inst)
	if not inst.Parent then
		return
	end
	if inst:IsA("MeshPart") then
		local id = Codec.readContentId(inst, Codec.MESH_PROP)
		if id and stored[id] then
			convertMesh(inst, id)
		end
	end
	if inst:IsA("SurfaceAppearance") then
		for _, pair in Codec.SURFACE_MAPS do
			local current = readProp(inst, pair[2])
			local id = if current then Codec.parseAssetId(current.Uri) else nil
			if id and stored[id] then
				if replaceSurface(inst) then
					stats.converted += 1
				end
				return
			end
		end
		return
	end
	local props = Codec.IMAGE_PROPS[inst.ClassName]
	if not props then
		return
	end
	for _, pair in props do
		local id = Codec.readContentId(inst, pair)
		if id and stored[id] then
			local rec = imageRecord(id)
			if rec and setImage(inst, pair[1], rec) then
				inst:SetAttribute("NexaImage_" .. pair[1], id)
				pcall(inst.AddTag, inst, "NexaImage")
				stats.converted += 1
			elseif not rec then
				stats.failed += 1
				Codec.warnOnce("clientimage:" .. id, "image " .. id .. " has no directory entry")
			end
		end
	end
end

local function referencesStored(inst)
	local ok, className = pcall(function()
		return inst.ClassName
	end)
	if not ok or not Codec.WATCHED[className] then
		return false
	end
	if className == "SurfaceAppearance" then
		for _, pair in Codec.SURFACE_MAPS do
			local current = readProp(inst, pair[2])
			local id = if current then Codec.parseAssetId(current.Uri) else nil
			if id and stored[id] then
				return true
			end
		end
		return false
	end
	if className == "MeshPart" then
		local id = Codec.readContentId(inst, Codec.MESH_PROP)
		if id and stored[id] then
			return true
		end
	end
	for _, pair in Codec.IMAGE_PROPS[className] do
		local id = Codec.readContentId(inst, pair)
		if id and stored[id] then
			return true
		end
	end
	return false
end

local due, converting = {}, false

-- Waits a moment first so the server's own conversion can replicate.
local function scheduleConvert(inst)
	if due[inst] or not referencesStored(inst) then
		return
	end
	due[inst] = os.clock() + CONVERT_DELAY
	if converting then
		return
	end
	converting = true
	task.spawn(function()
		while next(due) do
			task.wait(0.5)
			local now = os.clock()
			for item, at in due do
				if at <= now then
					due[item] = nil
					if referencesStored(item) then
						local ok, err = pcall(convertLocal, item)
						if not ok then
							stats.failed += 1
							Codec.warnOnce("clientconvert", "client conversion failed: " .. tostring(err))
						end
					end
					pace()
				end
			end
		end
		converting = false
	end)
end

local function watchGuiImage(inst)
	if not (inst:IsA("ImageLabel") or inst:IsA("ImageButton")) then
		return
	end
	for _, pair in Codec.IMAGE_PROPS[inst.ClassName] do
		for _, prop in pair do
			pcall(function()
				inst:GetPropertyChangedSignal(prop):Connect(function()
					scheduleConvert(inst)
				end)
			end)
		end
	end
end

local playerGui = player:WaitForChild("PlayerGui", 60)
local roots = { Workspace, game:GetService("Lighting") }
if playerGui then
	table.insert(roots, playerGui)
end
for _, root in roots do
	root.DescendantAdded:Connect(function(inst)
		watchGuiImage(inst)
		scheduleConvert(inst)
	end)
	for i, inst in root:GetDescendants() do
		watchGuiImage(inst)
		scheduleConvert(inst)
		if i % 4096 == 0 then
			task.wait()
		end
	end
end

local pendingDeliveries = {}
if deliveredEvent then
	deliveredEvent.OnClientEvent:Connect(function(payload)
		if type(payload) ~= "table" then
			return
		end
		for _, item in payload.delivered or {} do
			if type(item) == "table" and type(item.name) == "string" then
				pendingDeliveries[item.name] = "delivered"
			end
		end
		for _, item in payload.rejected or {} do
			if type(item) == "table" and item.id and item.level then
				pendingDeliveries[tostring(item.id) .. "_" .. tostring(item.level)] = "rejected"
			end
		end
	end)
end

-- Gets one stored level from the server through PlayerGui and decodes it to RGBA8.
local function fetchLevel(rec, level)
	if not requestEvent or not playerGui then
		error("no delivery channel", 0)
	end
	local name = rec.id .. "_" .. level.level
	local folder = playerGui:FindFirstChild(DELIVERY)
	local module = folder and folder:FindFirstChild(name)
	if not module then
		pendingDeliveries[name] = "waiting"
		requestEvent:FireServer({ op = "levels", items = { { id = rec.id, level = level.level } } })
		local deadline = os.clock() + DELIVERY_TIMEOUT
		while pendingDeliveries[name] == "waiting" and os.clock() < deadline do
			task.wait(0.1)
		end
		local state = pendingDeliveries[name]
		pendingDeliveries[name] = nil
		if state ~= "delivered" then
			error("level " .. name .. (if state == "rejected" then " was refused by the server" else " timed out"), 0)
		end
		folder = playerGui:WaitForChild(DELIVERY, DELIVERY_TIMEOUT)
		module = folder and folder:WaitForChild(name, DELIVERY_TIMEOUT)
		if not module then
			error("level " .. name .. " did not replicate", 0)
		end
	end
	local payload = decodeModule(module)
	return Codec.decodeImage(payload, module:GetAttribute("Format"), level.w, level.h, pace)
end

local session = { tier = nil, cap = 4096, hadFailure = false, steady = 0, ultra = false, budgetUsed = 0 }

RunService.RenderStepped:Connect(function(dt)
	if dt < 1 / 55 then
		session.steady = math.min(session.steady + 1, 100000)
	else
		session.steady = math.max(0, session.steady - 30)
	end
end)

local function deviceTier()
	local okLevel, level = pcall(function()
		return UserSettings():GetService("UserGameSettings").SavedQualityLevel.Value
	end)
	local okMemory, memory = pcall(function()
		return game:GetService("Stats"):GetTotalMemoryUsageMb()
	end)
	local steady = if session.ultra then Codec.ULTRA_STEADY_FRAMES else session.steady
	local tier = Codec.chooseTier(
		UserInputService.TouchEnabled,
		UserInputService.KeyboardEnabled,
		if okLevel then level else 0,
		if okMemory then memory else nil,
		steady,
		session.hadFailure
	)
	if tier == "Ultra" and not (okLevel and level >= 9) then
		-- Reached through steady frames; kept so textures do not flip between sizes.
		session.ultra = true
	end
	return tier
end

local function bytesOf(w, h)
	return w * h * 4
end

-- Size the record gets at this size cap; the last value says a stored level fits without downscaling.
local function plannedSize(rec, sizeCap)
	local target = Codec.targetSize(rec.srcW, rec.srcH, rec.maxSize, sizeCap)
	local indexFit = Codec.pickLevel(rec.levels, target)
	if indexFit then
		return target, rec.levels[indexFit].w, rec.levels[indexFit].h, true
	end
	local smallest = rec.levels[Codec.smallestLevel(rec.levels)]
	if not smallest then
		return target, rec.builtW, rec.builtH, false
	end
	local w, h = smallest.w, smallest.h
	while math.max(w, h) > target do
		w, h = math.max(1, w // 2), math.max(1, h // 2)
	end
	return target, w, h, false
end

local function repoint(rec, use)
	local w, h = currentSize(rec)
	local surfaces = {}
	for inst, props in use.instances do
		if inst.Parent then
			if inst:IsA("SurfaceAppearance") then
				table.insert(surfaces, inst)
			else
				for prop in props do
					setImage(inst, prop, rec)
				end
			end
		end
		pace()
	end
	for _, sa in surfaces do
		if sa.Parent then
			replaceSurface(sa)
		end
		pace()
	end
	return w, h
end

local function dropLocal(rec, use)
	local built = rec.localBuilt
	if built then
		rec.localBuilt = nil
		session.budgetUsed -= bytesOf(built.w, built.h)
		repoint(rec, use)
		if built.editable then
			built.editable:Destroy()
		end
	end
end

local function noteFailure(failedSides)
	local first = failedSides and failedSides[1]
	if not first then
		return
	end
	if first <= 1024 then
		session.hadFailure = true
		Codec.warnOnce("stepdown", string.format("Roblox refused a %d picture; this session uses the smallest stored copies", first))
	else
		local cap = math.min(session.cap, Codec.nextLowerTier(first) or 512)
		if cap < session.cap then
			print(string.format("%s Roblox refused a %d picture; this session builds pictures up to %d", LOG, first, cap))
		end
		session.cap = cap
	end
end

local function buildLocal(rec, target, use)
	local ctx = {
		assetService = AssetService,
		pace = pace,
		allowObjectContent = true,
		decode = function(level)
			return fetchLevel(rec, level)
		end,
	}
	local ok, built, err, failedSides = pcall(Codec.buildImage, rec.levels, target, ctx)
	if not ok then
		built, err = nil, built
	end
	noteFailure(if built then built.failed else failedSides)
	if not built then
		rec.retryAfter = os.clock() + RETRY_AFTER
		Codec.warnOnce("clientbuild:" .. rec.id, "image " .. rec.id .. " level build failed: " .. tostring(err))
		return false
	end
	if built.w == rec.builtW and built.h == rec.builtH then
		if built.editable then
			built.editable:Destroy()
		end
		dropLocal(rec, use)
		return false
	end
	local previous = rec.localBuilt
	rec.localBuilt = { content = built.content, w = built.w, h = built.h, editable = built.editable }
	session.budgetUsed += bytesOf(built.w, built.h) - (if previous then bytesOf(previous.w, previous.h) else 0)
	repoint(rec, use)
	if previous and previous.editable then
		previous.editable:Destroy()
	end
	return true
end

-- One pass over the used images: revert, downgrade or upgrade each toward the tier's size within the budget.
local function tierPass(tierName)
	local tier = Codec.TIERS[tierName]
	local sizeCap = math.min(tier.size, session.cap)
	local budget = tier.budgetMb * 1048576
	local failedBefore = session.hadFailure
	local reverts, changes = {}, {}
	for id, use in imageUsers() do
		local rec = imageRecord(id)
		if rec and rec.srcW > 0 and os.clock() >= rec.retryAfter then
			local target, w, h, fits = plannedSize(rec, sizeCap)
			local cw, ch = currentSize(rec)
			local up = w * h > cw * ch
			if w == rec.builtW and h == rec.builtH then
				if rec.localBuilt then
					table.insert(reverts, { rec = rec, use = use })
				end
			elseif (w ~= cw or h ~= ch) and (up or fits) then
				-- A downgrade with no stored level that size would fetch a larger level, so it is skipped.
				table.insert(changes, { rec = rec, use = use, target = target, w = w, h = h, up = up })
			end
		end
	end
	for _, revert in reverts do
		dropLocal(revert.rec, revert.use)
	end
	table.sort(changes, function(a, b)
		if a.up ~= b.up then
			return not a.up
		end
		if a.rec.priority ~= b.rec.priority then
			return if a.up then a.rec.priority > b.rec.priority else a.rec.priority < b.rec.priority
		end
		return a.use.count > b.use.count
	end)
	local done = 0
	for _, change in changes do
		local rec = change.rec
		local cw, ch = currentSize(rec)
		local localBytes = if rec.localBuilt then bytesOf(cw, ch) else 0
		if session.budgetUsed - localBytes + bytesOf(change.w, change.h) <= budget then
			if buildLocal(rec, change.target, change.use) then
				done += 1
			end
			if math.min(Codec.TIERS[tierName].size, session.cap) ~= sizeCap or session.hadFailure ~= failedBefore then
				break
			end
		end
	end
	return done + #reverts
end

local summarized = false
task.spawn(function()
	task.wait(1)
	while true do
		local tierName = deviceTier()
		if tierName ~= session.tier then
			session.tier = tierName
		end
		local ok, changed = pcall(tierPass, tierName)
		if not ok then
			Codec.warnOnce("tierpass", "texture tier pass failed: " .. tostring(changed))
		elseif changed > 0 then
			local upgraded = 0
			for _, rec in records do
				if rec.value and rec.value.localBuilt then
					upgraded += 1
				end
			end
			print(string.format("%s tier %s: upgraded %d images, %d MB", LOG, session.tier, upgraded, session.budgetUsed // 1048576))
		end
		if not summarized then
			summarized = true
			print(
				string.format(
					"%s client ready: tier %s, %d instances converted locally, %d failed, %d embedded sounds tracked, %.1f s",
					LOG,
					session.tier,
					stats.converted,
					stats.failed,
					sounds.tracked,
					os.clock() - started
				)
			)
		end
		task.wait(TIER_INTERVAL)
	end
end)
