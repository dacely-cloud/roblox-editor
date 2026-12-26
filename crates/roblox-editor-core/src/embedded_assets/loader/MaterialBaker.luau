-- Reflected clones and streamed parts can request many different materials while
-- the initial scan is still running. Each bake owns an EditableImage until the
-- async conversion finishes. Share the limit across all arrivals in this client.
local bakingBytes = 0
local function bakeMaterialImage(service, rgba, w, h)
	local bytes = w * h * 4
	if bytes > BAKE_BYTES then
		return nil, "material picture exceeds the bake budget"
	end
	while bakingBytes + bytes > BAKE_BYTES do
		task.wait()
	end
	local image, err = Codec.newEditableImage(service, w, h)
	if not image then
		return nil, err
	end
	bakingBytes += bytes
	-- imageContent takes ownership and destroys the image on success or failure.
	local ok, content, problem = pcall(Codec.imageContent, service, image, rgba, w, h, false)
	bakingBytes -= bytes
	if not ok then
		image:Destroy()
		return nil, tostring(content)
	end
	return content, problem
end

-- The Studio exporter stores the surface's own attributes with an Own_ prefix.
-- Restore them once, before cloning for the parts, so scripts see Glows and the
-- other marks on the same frame that the new surface appears.
local function restoreMaterialMetadata(row, surface)
	for key, value in row:GetAttributes() do
		local own = string.match(key, "^Own_(.+)$")
		if own then
			local ok, err = pcall(surface.SetAttribute, surface, own, value)
			if not ok then
				Codec.warnOnce("surfaceattr", "material attribute " .. own .. ": " .. tostring(err))
			end
		end
	end
	local tags = row:GetAttribute("Tags")
	if type(tags) == "string" then
		for tag in string.gmatch(tags, "[^\n]+") do
			local ok, err = pcall(surface.AddTag, surface, tag)
			if not ok then
				Codec.warnOnce("surfacetag", "material tag " .. tag .. ": " .. tostring(err))
			end
		end
	end
end
