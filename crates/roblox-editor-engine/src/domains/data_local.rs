//! Local offline DataStores with lazy JSON disk persistence and full
//! v2 API parity (AllScopes, version history, listing, ordered min/max).
pub const SOURCE: &str = r###"local local_mode, create, set_props, io, encode, decode, wire = ...
local M = __rs_lua_methods
---------------------------------------------------------- DataStoreService
-- Explicit local/offline mode; never used as a successful live cloud backend.
local stores = {}
local warned_store = false
local db = nil
local db_loaded = false

local function copy(v, depth)
    if type(v) ~= "table" or (depth or 0) > 32 then return v end
    local t = {}
    for k, x in pairs(v) do t[k] = copy(x, (depth or 0) + 1) end
    return t
end

-- Every VM of the game (one for each Actor) has this table for itself. What
-- they have in common is either the file on disk (`io.load`/`io.save`, whose
-- `io.generation` tells when another VM wrote it) or, in an offline test copy,
-- the process's journal of writes (`io.since`/`io.append`, data_journal.rs).
local function fresh() return { version_n = 0, standard = {}, ordered = {} } end
local seen = 0
local apply

local function ensure_db()
    if io.since then
        db = db or fresh()
        local entries
        entries, seen = io.since(seen)
        for _, text in entries do apply(decode(text)) end
        return db
    end
    if db_loaded and not (io.generation and io.generation() ~= seen) then return db end
    db_loaded = true
    if io.load and decode then
        seen = io.generation()
        local raw = io.load()
        if type(raw) == "string" and #raw > 0 then
            local ok, parsed = pcall(decode, raw)
            if ok and type(parsed) == "table" then
                parsed.version_n = tonumber(parsed.version_n) or 0
                parsed.standard = type(parsed.standard) == "table" and parsed.standard or {}
                parsed.ordered = type(parsed.ordered) == "table" and parsed.ordered or {}
                db = parsed
                return db
            end
        end
    end
    db = fresh()
    return db
end

local function key_entry(d, store, key)
    local s = d.standard[store]
    return s and s.keys[key], s
end

-- One write: `w` a new version of a key (over `over`, when it replaces that
-- one), `x` a version removed, `o` an ordered store's value.
function apply(delta)
    local d = db
    if delta.k == "o" then
        local by_name = d.ordered[delta.store]
        if not by_name then by_name = {}; d.ordered[delta.store] = by_name end
        local by_scope = by_name[delta.scope]
        if not by_scope then by_scope = {}; by_name[delta.scope] = by_scope end
        by_scope[delta.key] = delta.value
        return
    end
    local entry, s = key_entry(d, delta.store, delta.key)
    if delta.k == "x" then
        for i, v in ipairs(entry and entry.versions or {}) do
            if v.version == delta.version then
                table.remove(entry.versions, i)
                if entry.current == i then entry.current = nil
                elseif entry.current and entry.current > i then entry.current -= 1 end
                break
            end
        end
        return
    end
    local rec = delta.rec
    d.version_n = math.max(tonumber(d.version_n) or 0, delta.n)
    if not s then
        s = { name = delta.store, created = rec.updated, updated = rec.updated, keys = {} }
        d.standard[delta.store] = s
    end
    s.updated = rec.updated
    if not entry then
        entry = { created = rec.created, current = nil, versions = {} }
        s.keys[delta.key] = entry
    end
    local last = entry.versions[#entry.versions]
    if delta.over and last and last.version == delta.over then table.remove(entry.versions) end
    table.insert(entry.versions, rec)
    entry.current = not rec.deleted and #entry.versions or nil
end

-- `id` names what the write stores; a later write `over` it takes its place.
local function commit(delta, id, over)
    if io.append then
        local text = encode(delta)
        seen = io.append(text, id, over)
        apply(decode(text)) -- (what a later session reads back)
        return
    end
    apply(delta)
    if io.save then
        local ok, text = pcall(encode, db)
        if ok and type(text) == "string" then
            pcall(io.save, text)
            seen = io.generation()
        end
    end
end

-- The request budgets of the live backend (data_budget.rs), so a game that
-- asks too often is throttled in a test as well.
local function request(method, path, operation, units)
    if not wire then return end
    local queued = false
    while not wire.consume(method, path, units) do
        if not queued then wire.queue(method, path, 1, operation); queued = true end
        task.wait()
    end
    if queued then wire.queue(method, path, -1, operation) end
end

local DataStore = {}
DataStore.__index = DataStore

local infos = setmetatable({}, { __mode = "k" }) -- DataStoreKeyInfo -> {metadata, ids}
local function now_ms()
    if DateTime then return DateTime.now().UnixTimestampMillis end
    return math.floor(os.time() * 1000)
end

local function make_props(class, tbl)
    if not create then return tbl end
    local o = create(class)
    if set_props then set_props(o, tbl) end
    return o
end

local function key_info(rec)
    if not rec or not create then return nil end
    local o = create("DataStoreKeyInfo")
    if set_props then
        set_props(o, {
            Version = rec.version,
            CreatedTime = rec.created,
            UpdatedTime = rec.updated,
        })
    end
    infos[o] = { metadata = copy(rec.metadata or {}), ids = copy(rec.ids or {}) }
    return o
end

local function options_metadata(options)
    if typeof(options) == "Instance" then
        local ok, m = pcall(function() return options:GetMetadata() end)
        if ok then return m end
    end
    return nil
end

-- `height`: the stack slot the value sits at (remote_xfer::check_nesting:
-- 1 for SetAsync, 6 for an UpdateAsync callback's result).
local function validate_value(value, is_ordered, height)
    if value == nil then error("Argument 2 missing or nil", 0) end
    if is_ordered and (type(value) ~= "number" or value % 1 ~= 0 or math.abs(value) == math.huge) then
        error("103: double is not allowed in data stores.", 0)
    end
    __rs_nesting(value, height)
    local function valid(v, seen)
        local t = type(v)
        if t == "string" then
            return (utf8 == nil) or utf8.len(v) ~= nil
        elseif t == "number" then
            return v == v and math.abs(v) ~= math.huge
        elseif t == "boolean" then
            return true
        elseif t ~= "table" then
            return false
        end
        seen = seen or {}
        if seen[v] then return false end
        seen[v] = true
        for k, x in pairs(v) do
            if not valid(k, seen) or not valid(x, seen) then return false end
        end
        seen[v] = nil
        return true
    end
    if not valid(value) then
        error("104: Cannot store " .. typeof(value) .. " in data store. Data stores can only accept valid UTF-8 characters.", 0)
    end
    if encode then
        local body = encode(value)
        if #body > 4194304 then
            error("105: Serialized value exceeds 4MB limit.", 0)
        end
    end
end

local function page_size(n, default, max)
    n = n or default
    if type(n) ~= "number" or n % 1 ~= 0 or n < (default == 0 and 0 or 1) or n > max then
        error("Invalid page size", 0)
    end
    return n
end

local function make_full_key(self, key)
    if key == nil then error("Argument 1 missing or nil", 0) end
    local k = tostring(key)
    local name = k
    if self.all then
        local slash = string.find(k, "/", 1, true)
        if not slash or slash == 1 then error("Invalid key format with allScopes = true.", 0) end
        if slash > 51 then error("DataStore scope is too long", 0) end
        name = string.sub(k, slash + 1)
    end
    if #name == 0 then error("101: Key name can't be empty.", 0) end
    if #name > 50 then error("102: Key name exceeds the 50 character limit.", 0) end
    if self.all or self.ordered then return k end
    return self.scope .. "/" .. k
end

local function std_store(self)
    return ensure_db().standard[self.store_key]
end

local function ord_store(self)
    local by_name = ensure_db().ordered[self.store_key]
    return by_name and by_name[self.scope]
end

local function set_ordered(self, key, value)
    local id = "o\0" .. self.store_key .. "\0" .. self.scope .. "\0" .. key
    commit({ k = "o", store = self.store_key, scope = self.scope, key = key, value = value }, id, id)
end

local function current_record(self, full_key)
    local s = std_store(self)
    if not s then return nil, nil end
    local entry = s.keys[full_key]
    if not entry or not entry.current then return nil, entry end
    return entry.versions[entry.current], entry
end

-- A key keeps one version for each UTC hour it is written in: a write over a
-- version of the same hour replaces it (creator docs, "Versioning, listing,
-- and caching"). A removal is a version of its own.
local HOUR = 3600000
local function write_std(self, full_key, value, ids, metadata, deleted)
    local last, entry = current_record(self, full_key)
    local t = now_ms()
    local n = (tonumber(db.version_n) or 0) + 1
    local over = last and not deleted and last.updated // HOUR == t // HOUR and last.version or nil
    local rec = {
        version = string.format("%016X.%010d.%016X.01", t, n, t),
        value = copy(value),
        created = entry and entry.created or t,
        updated = t,
        ids = copy(ids or {}),
        metadata = copy(metadata or {}),
        deleted = deleted == true,
    }
    commit({ k = "w", store = self.store_key, key = full_key, n = n, rec = rec, over = over }, rec.version, over)
    return rec
end

local priorMetadata, priorUserIds = M.GetMetadata, M.GetUserIds
M.GetMetadata = function(self, ...)
    if infos[self] then return copy(infos[self].metadata) end
    if priorMetadata then return priorMetadata(self, ...) end
    error("DataStoreKeyInfo has no metadata", 0)
end
M.GetUserIds = function(self, ...)
    if infos[self] then return copy(infos[self].ids) end
    if priorUserIds then return priorUserIds(self, ...) end
    error("DataStoreKeyInfo has no user ids", 0)
end

local function notify(self, key, value)
    local event = self.events and self.events[tostring(key)]
    if event then event:Fire(copy(value)) end
end

-- (a value read or written less than four seconds ago comes from the cache,
-- which costs no request)
local function read(self, fk, uncached)
    local at = self.cached[fk]
    if uncached or not at or time() - at >= 4 then
        request("GET", self.ordered and "/v1/" or "/v2/", "GetAsync")
        self.cached[fk] = time()
    end
end

local function write_path(self) return self.ordered and "/v1/" or "/v2/" end

function DataStore:GetAsync(key, options)
    local fk = make_full_key(self, key)
    read(self, fk, options ~= nil and options.UseCache == false)
    if self.ordered then
        local os_tbl = ord_store(self)
        return os_tbl and copy(os_tbl[fk]) or nil
    end
    local rec = current_record(self, fk)
    if not rec then return nil end
    return copy(rec.value), key_info(rec)
end

function DataStore:SetAsync(key, value, ids, options)
    validate_value(value, self.ordered, 1)
    local fk = make_full_key(self, key)
    request("POST", write_path(self), "SetAsync")
    self.cached[fk] = time()
    if self.ordered then
        set_ordered(self, fk, value)
        notify(self, key, value)
        return nil
    end
    local rec = write_std(self, fk, value, ids, options_metadata(options))
    notify(self, key, value)
    return rec.version
end

function DataStore:OnUpdate(key, callback)
    self.events = self.events or {}
    key = tostring(key)
    if not self.events[key] then self.events[key] = Instance.new("BindableEvent") end
    local connection = self.events[key].Event:Connect(function(v) callback(copy(v)) end)
    local cur = self:GetAsync(key)
    if cur ~= nil then
        local value = copy(cur)
        task.defer(function()
            if connection.Connected then callback(value) end
        end)
    end
    return connection
end

function DataStore:BatchGetAsync(keys)
    if not self.ordered then
        error('{"errorType":"BatchGetUnsupportedOperation","errorMessage":"BatchGetAsync is not supported.","callbackMessage":"BatchGetAsync is not supported."}', 0)
    end
    if type(keys) ~= "table" then error("Unable to cast value to Array", 0) end
    if #keys == 0 then error("OrderedDataStore BatchGetAsync keys array cannot be empty.", 0) end
    if #keys > 100 then error("OrderedDataStore BatchGetAsync exceeded the 100 key limit.", 0) end
    for _, key in ipairs(keys) do
        if type(key) ~= "string" then error("513: Attribute keys format is invalid", 0) end
        make_full_key(self, key)
    end
    request("POST", "/v1/multi-get", "BatchGetAsync", #keys)
    local os_tbl = ord_store(self) or {}
    local out = {}
    for _, key in ipairs(keys) do
        if os_tbl[key] ~= nil then out[key] = { value = copy(os_tbl[key]) } end
    end
    return out
end

function DataStore:UpdateAsync(key, fn)
    if type(fn) ~= "function" then error("Unable to cast value to Function", 0) end
    local fk = make_full_key(self, key)
    read(self, fk)
    if self.ordered then
        local os_tbl = ord_store(self)
        local new = __rs_transform(fn, os_tbl and os_tbl[fk])
        if new == nil then return nil end
        validate_value(new, true, 6)
        request("POST", "/v1/", "UpdateAsync")
        set_ordered(self, fk, new)
        notify(self, key, new)
        return new
    end
    local rec, new, ids, metadata
    repeat
        rec = current_record(self, fk)
        new, ids, metadata = __rs_transform(fn, rec and copy(rec.value), rec and key_info(rec))
        if new == nil then return nil end
        validate_value(new, false, 6)
        request("POST", "/v2/", "UpdateAsync")
        -- (written meanwhile by another script: the callback runs again)
    until (current_record(self, fk) or {}).version == (rec or {}).version
    if rec then
        if ids == nil then ids = rec.ids end
        if metadata == nil then metadata = rec.metadata end
    end
    local updated = write_std(self, fk, new, ids, metadata)
    notify(self, key, new)
    return copy(new), key_info(updated)
end

function DataStore:IncrementAsync(key, delta, ids, options)
    delta = delta == nil and 1 or delta
    if type(delta) ~= "number" or delta % 1 ~= 0 or math.abs(delta) == math.huge then
        error("Unable to cast value to int64", 0)
    end
    local fk = make_full_key(self, key)
    request("POST", write_path(self), "IncrementAsync")
    self.cached[fk] = time()
    if self.ordered then
        local os_tbl = ord_store(self)
        local v = (os_tbl and os_tbl[fk] or 0) + delta
        set_ordered(self, fk, v)
        notify(self, key, v)
        return v
    end
    local rec = current_record(self, fk)
    local cur = rec and rec.value or nil
    if cur ~= nil and type(cur) ~= "number" then
        error("104: Cannot increment non-numeric value", 0)
    end
    local v = (cur or 0) + delta
    local meta = options_metadata(options)
    if rec then
        if ids == nil then ids = rec.ids end
        if meta == nil then meta = rec.metadata end
    end
    local updated = write_std(self, fk, v, ids, meta)
    notify(self, key, v)
    return v, key_info(updated)
end

function DataStore:RemoveAsync(key)
    local fk = make_full_key(self, key)
    request(self.ordered and "POST" or "DELETE", self.ordered and "/v1/remove?" or "/v2/", "RemoveAsync")
    self.cached[fk] = nil
    if self.ordered then
        local os_tbl = ord_store(self)
        local old = os_tbl and os_tbl[fk]
        if old ~= nil then set_ordered(self, fk, nil) end
        notify(self, key, nil)
        return old
    end
    local rec = current_record(self, fk)
    if rec then write_std(self, fk, nil, nil, nil, true) end
    notify(self, key, nil)
    if rec then return copy(rec.value), key_info(rec) end
    return nil
end

function DataStore:GetVersionAsync(key, version)
    if self.ordered then error("GetVersionAsync is not supported on OrderedDataStore", 0) end
    if version == nil then error("Argument 2 missing or nil", 0) end
    local fk = make_full_key(self, key)
    request("GET", "/v2/&version=", "GetAsync")
    local _, entry = current_record(self, fk)
    if not entry then return nil, nil end
    local want = tostring(version)
    for _, v in ipairs(entry.versions) do
        if v.version == want then
            if v.deleted then return nil, key_info(v) end
            return copy(v.value), key_info(v)
        end
    end
    return nil, nil
end

function DataStore:GetVersionAtTimeAsync(key, timestamp)
    if self.ordered then error("GetVersionAtTimeAsync is not supported on OrderedDataStore", 0) end
    if type(timestamp) ~= "number" then error("Unable to cast value to int64", 0) end
    local fk = make_full_key(self, key)
    request("GET", "/v2/&version=", "GetAsync")
    local _, entry = current_record(self, fk)
    if not entry then return nil, nil end
    local best = nil
    for _, v in ipairs(entry.versions) do
        if (tonumber(v.updated) or 0) <= timestamp then
            best = v
        end
    end
    if not best then return nil, nil end
    if best.deleted then return nil, key_info(best) end
    return copy(best.value), key_info(best)
end

function DataStore:RemoveVersionAsync(key, version)
    if self.ordered then error("RemoveVersionAsync is not supported on OrderedDataStore", 0) end
    if version == nil then error("Argument 2 missing or nil", 0) end
    local fk = make_full_key(self, key)
    request("DELETE", "/v2/&version=", "RemoveAsync")
    commit({ k = "x", store = self.store_key, key = fk, version = tostring(version) })
end

local function make_cursor_pages(class, items, cursors)
    if #items == 0 then
        items = { {} }
        cursors = { "" }
    end
    local props = { Cursor = cursors[1] or "" }
    local obj = __rs_pages_list(class, items, function(idx)
        props.Cursor = cursors[idx] or ""
    end)
    if set_props then set_props(obj, props) end
    return obj
end

function DataStore:ListKeysAsync(prefix, n, cursor, excludeDeleted)
    if self.ordered then error("ListKeysAsync is not supported on OrderedDataStore", 0) end
    prefix = prefix or ""
    local limit = page_size(n, 0, 100)
    if limit == 0 then limit = 50 end
    cursor = cursor or ""
    request("GET", "/v2/objects?", "GetAsync")
    local s = std_store(self)
    local matched = {}
    if s then
        local scope_prefix = self.all and prefix or (self.scope .. "/" .. prefix)
        for fk, entry in pairs(s.keys) do
            if (not excludeDeleted or entry.current ~= nil) and string.sub(fk, 1, #scope_prefix) == scope_prefix then
                local display = self.all and fk or string.sub(fk, #self.scope + 2)
                if cursor == "" or display > cursor then
                    table.insert(matched, display)
                end
            end
        end
        table.sort(matched)
    end
    local pages, cursors = {}, {}
    for i = 1, #matched, limit do
        local page = {}
        local last = math.min(i + limit - 1, #matched)
        for j = i, last do
            table.insert(page, make_props("DataStoreKey", { KeyName = matched[j] }))
        end
        table.insert(pages, page)
        table.insert(cursors, last < #matched and matched[last] or "")
    end
    return make_cursor_pages("DataStoreKeyPages", pages, cursors)
end

function DataStore:ListVersionsAsync(key, sortDirection, minDate, maxDate, n)
    if self.ordered then error("ListVersionsAsync is not supported on OrderedDataStore", 0) end
    local limit = page_size(n, 0, 100)
    if limit == 0 then limit = 50 end
    local desc = sortDirection ~= nil and sortDirection.Name == "Descending"
    local fk = make_full_key(self, key)
    request("GET", "/v2/versions?", "GetAsync")
    local _, entry = current_record(self, fk)
    local matched = {}
    if entry then
        for idx, v in ipairs(entry.versions) do
            local ts = tonumber(v.updated) or 0
            local ok_min = (minDate == nil or minDate == 0 or ts >= minDate)
            local ok_max = (maxDate == nil or maxDate == 0 or ts <= maxDate)
            if ok_min and ok_max then
                table.insert(matched, { idx = idx, v = v, ts = ts })
            end
        end
        table.sort(matched, function(a, b)
            if a.ts ~= b.ts then
                if desc then return a.ts > b.ts end
                return a.ts < b.ts
            end
            if desc then return a.idx > b.idx end
            return a.idx < b.idx
        end)
    end
    local pages = {}
    for i = 1, #matched, limit do
        local page = {}
        local last = math.min(i + limit - 1, #matched)
        for j = i, last do
            local v = matched[j].v
            table.insert(page, make_props("DataStoreObjectVersionInfo", {
                Version = v.version,
                CreatedTime = v.updated,
                IsDeleted = v.deleted == true,
            }))
        end
        table.insert(pages, page)
    end
    if #pages == 0 then pages = { {} } end
    return __rs_pages_list("DataStoreVersionPages", pages)
end

function DataStore:GetSortedAsync(ascending, page_size_arg, min_value, max_value)
    local size = page_size(page_size_arg, 50, 100)
    request("GET", "/v1/list?", "GetSorted")
    local os_tbl = ord_store(self) or {}
    local rows = {}
    for k, v in pairs(os_tbl) do
        local num = tonumber(v)
        if num ~= nil then
            local ok_min = (min_value == nil or num >= min_value)
            local ok_max = (max_value == nil or num <= max_value)
            if ok_min and ok_max then
                table.insert(rows, { key = k, value = num })
            end
        end
    end
    table.sort(rows, function(a, b)
        if a.value ~= b.value then
            if ascending then return a.value < b.value end
            return a.value > b.value
        end
        return a.key < b.key
    end)
    local pages = {}
    for i = 1, #rows, size do
        local page = {}
        for j = i, math.min(i + size - 1, #rows) do table.insert(page, rows[j]) end
        table.insert(pages, page)
    end
    if #pages == 0 then pages = { {} } end
    return __rs_pages_list("DataStorePages", pages)
end

for _, mname in {
    "GetAsync", "SetAsync", "OnUpdate", "BatchGetAsync", "UpdateAsync",
    "IncrementAsync", "RemoveAsync", "GetSortedAsync",
    "ListKeysAsync", "ListVersionsAsync", "GetVersionAsync", "GetVersionAtTimeAsync", "RemoveVersionAsync",
} do
    local prior = M[mname]
    local impl = DataStore[mname]
    M[mname] = function(self, ...)
        local st = stores[self]
        if st then return impl(st, ...) end
        if prior then return prior(self, ...) end
        error("Unsupported " .. mname .. " receiver", 0)
    end
end

local function coerce_store_str(v)
    local t = typeof(v)
    if t == "string" then return v end
    if t == "number" or t == "boolean" then return tostring(v) end
    if t == "table" then return "{}" end
    if t == "Instance" then return "Instance" end
    if t == "EnumItem" then return v.Name end
    return tostring(v)
end

local function check_server()
    local ok_rs, rs = pcall(function() return game:GetService("RunService") end)
    if ok_rs and rs and not rs:IsServer() then
        error("DataStore can't be accessed from client", 0)
    end
end

local function get_store(self, name, scope, ordered, options, is_global)
    local all = not ordered and typeof(options) == "Instance" and options:IsA("DataStoreOptions") and options.AllScopes
    if not is_global then
        if name == nil then error("Argument 1 missing or nil", 0) end
        name = coerce_store_str(name)
        if #name == 0 then error("DataStore name can't be empty string", 0) end
        if #name > 50 then error("DataStore name is too long", 0) end
        if scope == nil then
            scope = "global"
        else
            scope = coerce_store_str(scope)
            -- (every scope is asked for with the empty one: DataStoreOptions.AllScopes)
            if #scope == 0 and not all then error("DataStore scope can't be empty string", 0) end
            if #scope > 50 then error("DataStore scope is too long", 0) end
            if #scope > 0 and all then error("DataStore scope must be an empty string when AllScopes is true", 0) end
        end
        if options ~= nil then
            if typeof(options) ~= "Instance" then error("Unable to cast value to Object", 0) end
            if not options:IsA("DataStoreOptions") then error("510: Options instance not of type DataStoreOptions", 0) end
        end
    else
        name = ""
        scope = "global"
    end
    check_server()
    if not warned_store then
        warned_store = true
        if io.since then
            -- (one line for the game, not one for each Actor's VM)
            if io.announce() then
                warn("DataStoreService: this is an offline test copy. Data is kept while this preview stays open and is never sent to Roblox.")
            end
        elseif io.save then
            warn("DataStores in Roblox editor are persisted locally for offline testing")
        else
            warn("DataStores in Roblox editor keep data in memory for this play session only")
        end
    end
    local store_key = is_global and "__global" or name
    local cache_key = (ordered and "ordered:" or "standard:") .. store_key .. "\0" .. scope .. "\0" .. tostring(all)
    if stores[cache_key] then return stores[cache_key] end
    local state = setmetatable({
        name = (ordered and "ordered:" or "") .. name,
        raw_name = name,
        store_key = store_key,
        scope = scope,
        ordered = ordered,
        all = all,
        cached = {},
    }, DataStore)
    if create then
        local obj = create(ordered and "OrderedDataStore" or "DataStore")
        obj.Name = name
        if typeof(self) == "Instance" then
            pcall(function() obj.Parent = self end)
        end
        stores[cache_key] = obj
        stores[obj] = state
        return obj
    end
    stores[cache_key] = state
    return state
end

-- Like Studio: an unpublished place (PlaceId 0) can't use DataStores.
local function published()
    if local_mode then return end
    if (tonumber(game.PlaceId) or 0) == 0 then
        error("You must publish this place to the web to access DataStore.", 0)
    end
    error("Roblox editor: session DataStore backend is not implemented", 0)
end

function M.GetDataStore(self, name, scope, options) published() return get_store(self, name, scope, false, options, false) end
function M.GetGlobalDataStore(self) published() return get_store(self, nil, nil, false, nil, true) end
function M.GetOrderedDataStore(self, name, scope) published() return get_store(self, name, scope, true, nil, false) end
function M.ListDataStoresAsync(self, prefix, n, cursor)
    published()
    check_server()
    prefix = prefix or ""
    local limit = page_size(n, 0, 100)
    if limit == 0 then limit = 50 end
    cursor = cursor or ""
    request("GET", "/v2/datastores?", "GetAsync")
    local d = ensure_db()
    local matched = {}
    for skey, s in pairs(d.standard) do
        if skey ~= "__global" and skey ~= "" then
            if string.sub(skey, 1, #prefix) == prefix and (cursor == "" or skey > cursor) then
                table.insert(matched, { name = skey, created = s.created or 0, updated = s.updated or 0 })
            end
        end
    end
    table.sort(matched, function(a, b) return a.name < b.name end)
    local pages, cursors = {}, {}
    for i = 1, #matched, limit do
        local page = {}
        local last = math.min(i + limit - 1, #matched)
        for j = i, last do
            local row = matched[j]
            table.insert(page, make_props("DataStoreInfo", {
                DataStoreName = row.name,
                CreatedTime = row.created,
                UpdatedTime = row.updated,
            }))
        end
        table.insert(pages, page)
        table.insert(cursors, last < #matched and matched[last].name or "")
    end
    return make_cursor_pages("DataStoreListingPages", pages, cursors)
end
"###;
