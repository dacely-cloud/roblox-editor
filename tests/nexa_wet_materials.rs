//! Exercise the Studio copy's actual LocalScript with a small in-memory asset
//! service. The dry loader, codec, cache and wet map transforms all run in Luau.
use roblox_editor_core::embedded_assets::block::{self, Block};
use roblox_editor_core::{mech, texture};

fn codec(loader: &str) -> &str {
    let (_, src) = loader.split_once("-- Codec: shared verbatim").unwrap();
    let (_, src) = src.split_once('\n').unwrap();
    src.split_once("-- End of Codec.").unwrap().0
}

const PLUGIN: &str =
    include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/Plugin.luau");

#[test]
fn studio_decoders_match_dds_on_full_rows_and_clipped_edges() {
    let client =
        include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/Client.luau");
    let server =
        include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/Server.luau");
    let source = codec(PLUGIN);
    assert!(source == codec(client) && source == codec(server));
    let lua = mlua::Lua::new();
    let check = r#"
        return function(src, format, w, h)
            local yields = 0
            local image = Codec.decodeImage(src, format, w, h, function() yields += 1 end)
            assert(yields == (h + 3) // 4)
            return image
        end
    "#;
    let decode: mlua::Function = lua.load([source, check].concat()).eval().unwrap();
    for (format, name) in [
        (Block::Bc1, "bc1"),
        (Block::Bc3, "bc3"),
        (Block::Bc4, "bc4"),
        (Block::Bc5, "bc5"),
    ] {
        for (w, h) in [(1, 1), (4, 4), (9, 5), (6, 7), (7, 6), (16, 12)] {
            // Alternating endpoint order, transparent selectors, both alpha
            // interpolation modes and distinct red/green normal channels.
            let blocks: Vec<u8> = (0..format.size(w, h))
                .map(|i| (i * 113 + (i / 8) * 7 + 19) as u8)
                .collect();
            let expected = texture::decode(&block::dds(format, w, h, &blocks)).unwrap();
            let input = lua.create_buffer(&blocks).unwrap();
            let output: mlua::Buffer = decode.call((input, name, w, h)).unwrap();
            assert_eq!(output.to_vec(), expected.pixels, "{name} {w}x{h}");
        }
    }
}

#[test]
fn wet_materials_share_their_maps_and_keep_the_visible_skin_on_failure() {
    let codec = codec(PLUGIN);
    let settings = format!(
        "local BAKE_BYTES, WET_SIDE, WET_DEFAULT, WET_GRAIN, WET_LIMIT = {}, 512, {}, {}, {}\n",
        mech::STUDIO_BAKE_BYTES,
        mech::REFLECTION_WET_DEFAULT,
        mech::REFLECTION_WET_GRAIN,
        mech::REFLECTION_WET_LIMIT
    );
    let program = [
        settings.as_str(),
        STUDIO,
        codec,
        include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/PoolWaves.luau"),
        include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/WetMaterials.luau"),
        include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/MaterialBaker.luau"),
        include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/Materials.luau"),
        CHECK,
    ]
    .concat();
    mlua::Lua::new().load(program).exec().unwrap();
}

const STUDIO: &str = r#"
local function scenario(live, fault, wave)
    local callbacks, jobs, warnings = {}, {}, {}
    local made, allocated, released, decoded = 0, 0, 0, 0
    local change
    local function print() end
    local function warn(s) table.insert(warnings, s) end
    local os = { clock = function() return 0 end }
    local task = {
        spawn = function(f, ...) f(...) end,
        defer = function(f) table.insert(jobs, f) end,
        wait = function() coroutine.yield("waiting") end,
    }
    local workspace = { GlobalWind = { X = 0, Z = 0 } }
    function workspace:GetAttribute(k) return self[k] end
    local refresh, writes = nil, 0
    local Content = { fromObject = function(image) return { SourceType = "Object", data = image.data } end }
    local Enum = {
        ContentSourceType = { None = "None" }, CompressionAlgorithm = { Zstd = "Zstd" },
        CreateContentResult = { Success = "Success" },
    }
    local Vector2 = { new = function(w, h) return { X = w, Y = h } end }
    local originalPower = {}
    local function typeof(value)
        if value == originalPower then return "Vector3" end
        return type(value)
    end
    local function require(module) return { module.bytes } end

    local function node(attrs, children)
        local o = { attrs = attrs, children = children or {}, tags = {} }
        function o:GetAttribute(key) return self.attrs[key] end
        function o:SetAttribute(key, value) self.attrs[key] = value end
        function o:GetAttributes() return self.attrs end
        function o:GetTags() return self.tags end
        function o:HasTag(tag) return table.find(self.tags, tag) ~= nil end
        function o:AddTag(value) table.insert(self.tags, value) end
        function o:GetChildren() return self.children end
        function o:FindFirstChild(key) return self.children[key] end
        return o
    end
    local function signal()
        local calls = {}
        return {
            Connect = function(_, call)
                calls[call] = true
                return { Disconnect = function() calls[call] = nil end }
            end,
            Fire = function(_, ...) for call in table.clone(calls) do call(...) end end,
        }
    end
    local function part(attrs)
        local item = node(attrs)
        item.Parent = workspace
        function item:IsA(class) return class == "MeshPart" end
        function item:IsDescendantOf(parent) return parent == self.Parent end
        function item:HasTag(tag) return tag == "NexaWetFinish" end
        function item:FindFirstChildWhichIsA() return self.skin end
        item.FindFirstChildOfClass = item.FindFirstChildWhichIsA
        return item
    end
    local mt = { __newindex = function(look, key, value)
        if key == "Parent" and value then value.skin = look end
        rawset(look, key, value)
    end }
    local service = {}
    function service:CreateEditableImage(options)
        local tile = options.Size.X == 32
        if tile and not wave then return nil end
        allocated += 1
        local image = {}
        function image:WritePixelsBuffer(_, _, pixels)
            if tile then
                assert(buffer.len(pixels) == 4096)
                writes += 1
            end
            self.data = pixels
        end
        function image:Destroy() assert(not self.dead) self.dead = true released += 1 end
        return image
    end
    function service:CreateDataModelContentAsync(content)
        return "Success", { SourceType = "Baked", data = content.data }
    end
    function service:CreateSurfaceAppearanceAsync(maps)
        if live and maps.ColorMap.SourceType == "Baked" then error("baked content unsupported") end
        if wave == "mixed" and maps.NormalMap and buffer.len(maps.NormalMap.data) == 4096 then
            error("unsupported map combination")
        end
        made += 1
        if fault == "shared" and made == 1 then coroutine.yield("creating") end
        if change then change() change = nil end
        if fault == "reject" and made > 1 then error("surface unsupported") end
        local look = setmetatable(node({}), mt)
        for key, value in maps do
            if fault == "omit" and made > 1 and key == "MetalnessMap" then continue end
            look[key .. "Content"] = value
        end
        look.Destroying = signal()
        function look:Clone()
            local copy = table.clone(self)
            copy.attrs, copy.tags = table.clone(self.attrs), table.clone(self.tags)
            copy.Parent, copy.Destroying = nil, signal()
            return copy
        end
        function look:Destroy() self.dead = true self.Destroying:Fire() end
        return look
    end

    local schema = { Schema = "nexa.roblox.files.v1" }
    local pictures = node({})
    local row = node({ Title = "Road", Own_NexaPBRSource = "grain", Own_Glows = false, Tags = "Paint" })
    for i, name in { "ColorMap", "NormalMap", "RoughnessMap", "MetalnessMap", "EmissiveMask" } do
        local image = node({ Format = "rgba8", Width = 2, Height = 1, Bytes = 8 })
        image.bytes = string.char(220, 66, 200, 255, 40, 180, 200, 255)
        pictures.children[tostring(i)] = image
        row.attrs[name] = "rbxasset://nexa/" .. i .. "-road.png"
    end
    if fault == "scalar" then row.attrs.RoughnessMap = nil end
    local folder = node(schema, { Images = pictures, road = row })
    if fault == "full" then
        -- 39 color pictures and four smaller map pictures reserve the
        -- 40 MiB live budget, including one file used in both roles.
        for i = 1, 37 do folder.children[i] = node({ ColorMap = "other" .. i }) end
        folder.children[38] = node({ ColorMap = row.attrs.NormalMap })
    end
    if fault == "shared" then
        schema.SharedMapRows = "1,2,3,4"
        row.attrs.Own_MetalTrace, row.attrs.Color = "trace1", "blue"
        for i = 1, 4 do
            local value = node(table.clone(row.attrs))
            value.Name = tostring(i)
            folder.children[value.Name] = value
        end
        local second = folder.children["2"].attrs
        second.Color, second.Own_MetalTrace, second.Tags = "red", "trace2", "LampMetal"
        second.Own_Glows, second.EmissiveStrength = true, 5
    end
    folder.Name = "NexaMaterials"
    local services = {
        AssetService = service,
        EncodingService = {
            Base64Decode = function(_, b) return b end,
            DecompressBuffer = function(_, b) decoded += 1 return b end,
        },
        ReplicatedStorage = node({}, { NexaMaterials = folder }),
        RunService = { Heartbeat = { Connect = function(_, tick)
            assert(not refresh, "shared water needs one update")
            refresh = tick
            return { Disconnect = function() refresh = nil end }
        end } },
        CollectionService = {
            GetInstanceRemovedSignal = function(_, tag)
                return { Connect = function(_, callback) callbacks[tag .. "Removed"] = callback end }
            end,
            GetTagged = function() return {} end,
            GetInstanceAddedSignal = function(_, tag)
                return { Connect = function(_, callback) callbacks[tag] = callback end }
            end,
        },
    }
    local game = { GetService = function(_, key) return services[key] end }
"#;

const CHECK: &str = r#"
    -- No base instances at boot. The first streamed part establishes
    -- whether Studio accepts baked Content or requires live images.
    assert(#jobs == 0 and made == 0 and allocated == 0)
    if fault == "shared" then
        local a, b = part({ NexaMaterial = "1" }), part({ NexaMaterial = "2" })
        local first, second = coroutine.wrap(callbacks.NexaMaterial), coroutine.wrap(callbacks.NexaMaterial)
        assert(first(a) == "creating" and second(b) == "waiting")
        first()
        second()
        assert(made == 1 and a.skin ~= b.skin and a.skin.ColorMapContent == b.skin.ColorMapContent)
        assert(a.skin.Color == "blue" and a.skin.attrs.MetalTrace == "trace1" and a.skin.tags[1] == "Paint")
        assert(b.skin.Color == "red" and b.skin.attrs.MetalTrace == "trace2" and b.skin.tags[1] == "LampMetal")
        assert(not a.skin.attrs.Glows and b.skin.attrs.Glows and b.skin.EmissiveStrength == 5)
        assert(not a.skin.EmissiveStrength and #b.skin.tags == 1 and #warnings == 0)
        -- Edit two rows after export. One drops a slot, the other swaps two.
        folder.children["3"].attrs.NormalMap = nil
        local fourth = folder.children["4"].attrs
        fourth.MetalnessMap, fourth.RoughnessMap = fourth.RoughnessMap, fourth.MetalnessMap
        local c, d = part({ NexaMaterial = "3" }), part({ NexaMaterial = "4" })
        callbacks.NexaMaterial(c)
        callbacks.NexaMaterial(d)
        assert(made == 3 and c.skin and not c.skin.NormalMapContent)
        assert(d.skin.MetalnessMapContent == a.skin.RoughnessMapContent)
        -- A shared paint can belong to two lamps with entirely different targets.
        folder.children["5"] = node(table.clone(row.attrs))
        folder.children["5"].attrs.Tags = "LampCloth"
        for _, target in { "left", "right" } do
            local cloth = part({ NexaMaterial = "5" })
            local lamp = node({ Was = originalPower })
            lamp.Name, lamp.Value = "ClothLamp", target
            function lamp:IsA(class) return class == "ObjectValue" end
            local stage = node({ Schema = "nexa.cloth-lamps.v1", Row = "5" }, { lamp })
            function stage:IsA(class) return class == "Folder" end
            function stage:GetChildren() return if lamp.Parent then {} else self.children end
            function stage:Destroy() self.dead = true end
            cloth.children.NexaClothLamps = stage
            callbacks.NexaMaterial(cloth)
            assert(stage.dead and lamp.Parent == cloth.skin and lamp.Value == target)
            assert(cloth.skin:HasTag("LampCloth"))
        end
        assert(made == 4)
        return
    end
    if fault == "template" then
        -- A script cloned a template from a folder and keeps its own clone.
        local first, second = part({}), part({})
        local given = node({ NexaMaterial = "road", Mine = 1 })
        given.Name, given.Color, given.Parent = "Sea", "green", first
        given.Destroying, given.Changed = signal(), signal()
        function given:IsA(class) return class == "SurfaceAppearance" end
        callbacks.NexaMaterial(given)
        local full = first.skin
        assert(full and full.ColorMapContent and full.NormalMapContent and not given.Parent)
        assert(full.Name == "Sea" and full.Color == "green" and full.attrs.Mine == 1 and not full.attrs.NexaMaterial)
        given.Color = "storm"
        given.Changed:Fire("Color")
        assert(full.Color == "storm")
        given.Parent = second
        given.Changed:Fire("Parent")
        table.remove(jobs, 1)()
        assert(full.Parent == second and not given.Parent)
        callbacks.NexaMaterial(given)
        assert(made == 1 and #warnings == 0)
        given.Destroying:Fire()
        assert(full.dead)
        return
    end
    local road = part({ NexaMaterial = "road" })
    callbacks.NexaMaterial(road)
    assert(road.skin and made == 1 and #warnings == 0)
    local dry = road.skin
    local initial, reads = allocated, decoded
    local function request(pool, tint, scalar)
        local item = part({ NexaWetMaterial = "road", NexaWetPool = pool, Mirrored = true })
        local clone = dry:Clone()
        clone.Color, clone.Roughness, clone.AlphaMode = tint, scalar, "Transparency"
        clone.EmissiveTint, clone.EmissiveStrength, clone.MetalnessScale = "red", 7, 0.8
        clone.Parent = item
        callbacks.NexaWetFinish(item)
        return item, clone
    end
    local function drain()
        assert(#jobs == 1, "streamed parts must share one worker")
        table.remove(jobs, 1)()
        assert(#jobs == 0 and #warnings == 0)
    end
    local shell, old = request(false, "dark", 0.8)
    if fault == "removed" then
        change = function() shell.Parent = nil end
    elseif fault == "replaced" then
        change = function() old.ColorMapContent = { SourceType = "Changed" } end
    else
        change = function() old.Color = "new" end
    end
    drain()
    if fault and fault ~= "scalar" then
        assert(not old.dead and shell.skin == old)
        if fault == "full" then assert(made == 1 and allocated == initial and decoded == reads) end
        if fault == "omit" or fault == "reject" then
            local nextPart, original = request(false, "again")
            drain()
            assert(made == 2 and nextPart.skin == original and not original.dead)
        end
        return
    end
    assert(old.dead and shell.skin.Color == "new" and not dry.dead)
    local pool = request(true, "pool", 0.8)
    local copies = {}
    for i = 1, 100 do copies[i] = request(false, i, 0.8) end
    drain()
    assert(made == 3 and allocated == initial + 4, "one map pair per input, independent of tile count")
    assert(decoded == reads + (if fault == "scalar" then 1 else 2))
    if not live then assert(allocated == released + (if wave then 1 else 0)) end
    for i, item in copies do
        assert(item.skin.Color == i and item.skin.NormalMapContent == shell.skin.NormalMapContent)
        assert(item.skin.RoughnessMapContent == shell.skin.RoughnessMapContent)
    end
    for _, skin in { shell.skin, pool.skin } do
        for _, key in { "ColorMapContent", "MetalnessMapContent", "EmissiveMaskContent" } do
            assert(skin[key] == dry[key], key)
        end
        assert(skin.AlphaMode == "Transparency" and skin.EmissiveStrength == 7 and skin.EmissiveTint == "red")
        assert(skin.MetalnessScale == 0.8 and skin.attrs.Glows == false and skin.tags[1] == "Paint")
    end
    local function channel(skin, key, at) return buffer.readu8(skin[key .. "MapContent"].data, at) end
    local r1, r2 = channel(shell.skin, "Roughness", 0), channel(pool.skin, "Roughness", 0)
    assert(0 < r2 and r2 < r1 and r1 < 100)
    if fault == "scalar" then
        local polished = request(false, "polished", 0.05)
        drain()
        assert(channel(polished.skin, "Roughness", 0) < r1 and made == 4)
    else
        assert(channel(dry, "Roughness", 0) == 220 and channel(shell.skin, "Roughness", 4) < r1)
        assert(channel(pool.skin, "Roughness", 4) < r2)
    end
    if wave then
        if wave == "mixed" then
            assert(not refresh and pool.skin.NormalMapContent == dry.NormalMapContent)
            return
        end
        local second = request(true, "new pool", 0.8)
        drain()
        local normal = pool.skin.NormalMapContent
        assert(normal == second.skin.NormalMapContent and normal ~= shell.skin.NormalMapContent)
        assert(writes == 1 and refresh)
        local grain = buffer.tostring(shell.skin.NormalMapContent.data)
        local previous = buffer.tostring(normal.data)
        refresh(0.25)
        assert(writes == 1, "still water should not upload a blank map every frame")
        workspace.Rain = 1.45
        for _ = 1, 80 do refresh(1 / 120) end
        local dapple = buffer.tostring(normal.data)
        assert(writes == 81 and previous ~= dapple and made == 3)
        callbacks.NexaWetFinishRemoved(pool)
        assert(refresh)
        refresh(1 / 240)
        assert(dapple ~= buffer.tostring(normal.data) and writes == 82)
        workspace.Rain = 0
        refresh(2)
        refresh(0.25)
        assert(previous == buffer.tostring(normal.data))
        workspace.GlobalWind.X = 12
        refresh(0.125)
        assert(previous ~= buffer.tostring(normal.data) and grain == buffer.tostring(shell.skin.NormalMapContent.data))
        callbacks.NexaWetFinishRemoved(second)
        assert(not refresh)
        local resumed = request(true, "reloaded pool", 0.8)
        drain()
        assert(refresh and resumed.skin.NormalMapContent == normal and made == 3 and allocated == initial + 4)
        return
    end
    for _, at in { 0, 4 } do
        local function normal(skin) return channel(skin, "Normal", at) - 127.5 end
        local base, wet, still = normal(dry), normal(shell.skin), normal(pool.skin)
        assert(base * wet > 0 and wet * still > 0 and math.abs(base) > math.abs(wet) and math.abs(wet) > math.abs(still))
    end
    assert(channel(dry, "Normal", 0) == 220 and channel(dry, "Normal", 4) == 40)
end
scenario(true, "full")
for _, live in { false, true } do
    scenario(live)
    scenario(live, nil, "moving")
    scenario(live, nil, "mixed")
    scenario(live, "shared")
    scenario(live, "template")
    for _, fault in { "omit", "reject", "replaced", "removed", "scalar" } do scenario(live, fault) end
end
"#;
