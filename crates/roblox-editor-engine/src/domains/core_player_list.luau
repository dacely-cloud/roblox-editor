-- The player list: leaderstats as columns, teams as sections. Order and names
-- follow create.roblox.com/docs/players/leaderboards: stats in the order they
-- were added, `IsPrimary` first, a higher `Priority` earlier; the first column
-- sorts the players. Its look follows that page's picture of 2025-10-14: a small
-- cross in the corner over "People", a line above every row, numbers on the left
-- of their column, the player's own row brighter.
local function group_digits(whole)
	local grouped = string.format("%d", whole):reverse():gsub("(%d%d%d)", "%1,"):reverse()
	return (grouped:gsub("^,", ""))
end

local function stat_text(value)
	if value == nil then return "-" end
	if type(value) ~= "number" or value ~= value or math.abs(value) == math.huge then return tostring(value) end
	local size = math.abs(value)
	local sign = if value < 0 then "-" else ""
	if size < 10000 then
		local hundredths = math.floor(size * 100 + 0.5)
		local whole, rest = hundredths // 100, hundredths % 100
		local text = sign .. group_digits(whole)
		return if rest == 0 then text else (string.format("%s.%02d", text, rest):gsub("0$", ""))
	end
	for _, unit in { { 1e12, "T" }, { 1e9, "B" }, { 1e6, "M" }, { 1e3, "K" } } do
		if size >= unit[1] then
			-- (cut, not rounded: 999,999 is not a million yet)
			local short = string.format("%.1f", math.floor(size / unit[1] * 10) / 10)
			return sign .. (short:gsub("%.0$", "")) .. unit[2]
		end
	end
	return tostring(value)
end

-- The columns of all players' leaderstats, and each player's values by name.
local function read_stats(players)
	local MOST = 4
	local columns, known, values = {}, {}, {}
	local function mark(stat, name, class)
		local child = stat:FindFirstChild(name)
		return if child and child:IsA(class) then child.Value else nil
	end
	for _, player in players do
		local mine = {}
		values[player] = mine
		local stats = player:FindFirstChild("leaderstats")
		for _, stat in if stats then stats:GetChildren() else {} do
			if stat:IsA("ValueBase") and not stat:IsA("ObjectValue") and mine[stat.Name] == nil then
				mine[stat.Name] = stat.Value
				if not known[stat.Name] then
					known[stat.Name] = true
					table.insert(columns, {
						name = stat.Name,
						added = #columns,
						primary = mark(stat, "IsPrimary", "BoolValue") == true,
						priority = mark(stat, "Priority", "NumberValue") or 0,
					})
				end
			end
		end
	end
	table.sort(columns, function(a, b)
		if a.primary ~= b.primary then return a.primary end
		if a.priority ~= b.priority then return a.priority > b.priority end
		return a.added < b.added
	end)
	for index = #columns, MOST + 1, -1 do columns[index] = nil end
	return columns, values
end

-- The players by team, each section sorted by the first column.
local function team_sections(svc, players, values, primary)
	local joined = {}
	for index, player in players do joined[player] = index end
	local function before(a, b)
		local x = primary and values[a][primary]
		local z = primary and values[b][primary]
		if x ~= z then
			if type(x) == "number" and type(z) == "number" then return x > z end
			if type(x) == "string" and type(z) == "string" then return x < z end
			if (x == nil) ~= (z == nil) then return z == nil end
		end
		return joined[a] < joined[b]
	end
	local sections, by_team = {}, {}
	for _, team in svc.Teams:GetTeams() do
		by_team[team] = { title = team.Name, color = team.TeamColor.Color, players = {} }
		table.insert(sections, by_team[team])
	end
	local neutral = { title = "Neutral", color = THEME.muted, players = {} }
	for _, player in players do
		local section = not player.Neutral and player.Team and by_team[player.Team] or neutral
		table.insert(section.players, player)
	end
	if #neutral.players > 0 then
		if #sections == 0 then neutral.title = nil end
		table.insert(sections, neutral)
	end
	for _, section in sections do table.sort(section.players, before) end
	return sections
end

local function mount_player_list(R, svc, topbar)
	local STAT_WIDTH, NAME_WIDTH = 64, 204
	local HEADER, ROW, TEAM_ROW, INDENT = 40, 33, 24, 18
	local card = make("Frame", topbar, {
		Name = "PlayerList",
		AnchorPoint = Vector2.new(1, 0),
		Position = UDim2.new(1, -8, 0, 62),
		BackgroundColor3 = THEME.surface,
		BackgroundTransparency = 0.15,
		Visible = false,
		ZIndex = 8,
		InputSink = Enum.InputSink.All,
	})
	round(card, 8)
	local header = make("Frame", card, { Name = "Header", Size = UDim2.new(1, 0, 0, HEADER), BackgroundTransparency = 1 })
	local list = make("ScrollingFrame", card, {
		Name = "Rows",
		Position = UDim2.fromOffset(0, HEADER),
		Size = UDim2.new(1, 0, 1, -HEADER - 4),
		BackgroundTransparency = 1,
		ScrollBarThickness = 4,
		ScrollingDirection = Enum.ScrollingDirection.Y,
	})
	-- What the player chose; nil until then.
	local requested: boolean? = nil
	local elapsed = 0

	-- A line: a label for the name and one for each column. `shown` keeps what
	-- was written, so an idle list writes nothing.
	local function line(parent, name)
		return { frame = make("Frame", parent, { Name = name }), labels = {}, shown = {} }
	end
	local function put(at, key, item, property, value)
		if at.shown[key] == value then return end
		at.shown[key] = value
		item[property] = value
	end
	local function write(at, texts, columns, style)
		for index = 0, columns do
			local item = at.labels[index]
			if not item then
				item = label(at.frame, {
					Name = if index == 0 then "PlayerName" else "Stat" .. index,
					TextTruncate = Enum.TextTruncate.AtEnd,
				})
				at.labels[index] = item
			end
			if at.columns ~= columns or at.style ~= style then
				item.Position = if index == 0 then UDim2.fromOffset(style.indent, style.top) else UDim2.new(1, (index - 1 - columns) * STAT_WIDTH, 0, style.top)
				item.Size = if index == 0 then UDim2.new(1, -4 - style.indent - columns * STAT_WIDTH, 1, -style.top) else UDim2.new(0, STAT_WIDTH - 4, 1, -style.top)
				item.Visible = true
			end
			put(at, index, item, "Text", texts[index])
			put(at, "bold" .. index, item, "FontFace", style.font)
			put(at, "color" .. index, item, "TextColor3", style.color)
		end
		at.style = style
		if at.columns ~= columns then
			for index = columns + 1, #at.labels do at.labels[index].Visible = false end
			at.columns = columns
		end
	end

	local TITLES = { indent = INDENT, top = 12, font = THEME.regular, color = THEME.muted }
	local TEAM = { indent = INDENT, top = 0, font = THEME.bold, color = THEME.text }
	local OWN = { indent = INDENT + 14, top = 0, font = THEME.regular, color = THEME.text }
	local OTHER = { indent = INDENT + 14, top = 0, font = THEME.regular, color = THEME.muted }

	local titles = line(header, "Titles")
	titles.frame.BackgroundTransparency = 1
	titles.frame.Size = UDim2.fromScale(1, 1)
	local close = make("Frame", header, { Name = "Close", Size = UDim2.fromOffset(HEADER, HEADER), BackgroundTransparency = 1 })
	local close_light = highlight(close, UDim2.fromOffset(20, 20))
	close_light.Position = UDim2.fromOffset(11, 11)
	icon(R, close, "x", 14).Position = UDim2.fromOffset(11, 11)
	hit_area(close, "CloseButton", close_light, function() requested = false end)

	local rows = {}
	local function row(index, y, height, color, transparency)
		local at = rows[index]
		if not at then
			at = line(list, "Row" .. index)
			make("Frame", at.frame, {
				Name = "Line",
				Size = UDim2.new(1, 0, 0, 1),
				BackgroundColor3 = THEME.text,
				BackgroundTransparency = 0.8,
			})
			rows[index] = at
		end
		put(at, "position", at.frame, "Position", UDim2.fromOffset(0, y))
		put(at, "size", at.frame, "Size", UDim2.new(1, 0, 0, height))
		put(at, "color", at.frame, "BackgroundColor3", color)
		put(at, "alpha", at.frame, "BackgroundTransparency", transparency)
		put(at, "visible", at.frame, "Visible", true)
		return at
	end

	local function refresh()
		local players = svc.Players:GetPlayers()
		local columns, values = read_stats(players)
		local names = { [0] = "People" }
		for index, column in columns do names[index] = column.name end
		write(titles, names, #columns, TITLES)

		local used, y = 0, 0
		for _, section in team_sections(svc, players, values, names[1]) do
			if section.title then
				local texts = { [0] = section.title }
				for index, column in columns do
					local total: number? = nil
					for _, player in section.players do
						local value = values[player][column.name]
						if type(value) == "number" then total = (total or 0) + value end
					end
					texts[index] = if total then stat_text(total) else ""
				end
				used += 1
				write(row(used, y, TEAM_ROW, section.color, 0.35), texts, #columns, TEAM)
				y += TEAM_ROW
			end
			for _, player in section.players do
				local own = player == svc.Players.LocalPlayer
				local texts = { [0] = if player.DisplayName ~= "" then player.DisplayName else player.Name }
				for index, column in columns do texts[index] = stat_text(values[player][column.name]) end
				used += 1
				write(row(used, y, ROW, THEME.text, 1), texts, #columns, if own then OWN else OTHER)
				y += ROW
			end
		end
		for index = used + 1, #rows do put(rows[index], "visible", rows[index].frame, "Visible", false) end

		local view_w, view_h = R.viewport_size()
		local width = math.min(NAME_WIDTH + #columns * STAT_WIDTH, math.max(200, view_w - 16))
		local height = math.min(y, math.max(ROW * 2, math.floor(view_h * 0.5) - HEADER)) + HEADER + 4
		put(titles, "card", card, "Size", UDim2.fromOffset(width, height))
		put(titles, "canvas", list, "CanvasSize", UDim2.fromOffset(0, y))
	end

	local function wanted()
		if not R.core_gui_enabled("PlayerList") then return false end
		if requested ~= nil then return requested end
		-- Open from the start where it leaves the game room, as on a desktop.
		return R.viewport_size() >= 800 and not svc.UserInputService.TouchEnabled
	end
	return {
		toggle = function()
			if R.core_gui_enabled("PlayerList") then requested = not wanted() end
		end,
		step = function(dt, menu_open)
			local visible = wanted() and not menu_open
			elapsed += dt
			if visible and (not card.Visible or elapsed >= 0.25) then
				elapsed = 0
				refresh()
			end
			if card.Visible ~= visible then card.Visible = visible end
		end,
	}
end
