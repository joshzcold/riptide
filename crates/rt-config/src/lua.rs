//! `config.lua`. A full Lua 5.4 with the standard library: the file is the
//! user's own code, trusted like a shell rc file.
//!
//! ```lua
//! c.hints.chars = "asdfjkl"                -- same as rt.set("hints.chars", ...)
//! rt.bind("<Ctrl-x>", "quit")             -- normal mode by default
//! rt.bind("<Ctrl-e>", "mode-leave", "insert")
//! rt.unbind("d")
//! if rt.platform == "macos" then c.hints.uppercase = true end
//! require("work")                          -- loads lua/work.lua from the config dir
//!
//! -- Scripting: the VM stays alive after the file runs.
//! rt.bind("<Ctrl-g>", function() rt.message("on " .. rt.url()) end)
//! rt.command("wiki", function(args) rt.open("https://en.wikipedia.org/wiki/" .. args, "tab") end)
//! rt.on("load_finished", function(e) if e.url:find("example") then rt.run("zoom-in") end end)
//! ```
//!
//! Callbacks don't touch the browser directly: they read a [`Context`]
//! (URL, title, mode, count) and return [`Action`]s for the browser to carry out.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use mlua::{Lua, LuaSerdeExt, Value};
use rt_core::Mode;
use rt_core::config::ConfigOp;
use rt_core::key::Key;
use rt_core::settings::{self, Settings};

use crate::paths::{Paths, Platform};

/// `c.a.b = v` → `rt.set("a.b", v)`; reading a full name returns its value.
const PRELUDE: &str = r##"
local function proxy(prefix)
  return setmetatable({}, {
    __index = function(_, key)
      local name = prefix .. key
      if rt._is_setting(name) then return rt.get(name) end
      return proxy(name .. ".")
    end,
    __newindex = function(_, key, value) rt.set(prefix .. key, value) end,
  })
end
c = proxy("")

-- rt.on: hooks per event, with a URL pattern, a group to clear them by, and
-- once. rt._dispatch runs them; the browser calls it for each event.
local events = {}
for _, name in ipairs(rt.EVENTS) do events[name] = true end
local hooks, next_id = {}, 0

function rt.on(event, opts, fn)
  if type(opts) == "function" then opts, fn = {}, opts end
  if not events[event] then
    error(("unknown event %q; events: %s"):format(event, table.concat(rt.EVENTS, ", ")), 2)
  end
  if type(fn) ~= "function" then error("rt.on needs a function", 2) end
  opts = opts or {}
  next_id = next_id + 1
  hooks[event] = hooks[event] or {}
  table.insert(hooks[event], { id = next_id, fn = fn, pattern = opts.pattern, group = opts.group, once = opts.once })
  rt._hooked(event)
  return next_id
end

-- Remove one hook (its id from rt.on), or every hook of a group.
function rt.off(id)
  for _, list in pairs(hooks) do
    for i = #list, 1, -1 do
      if list[i].id == id or (type(id) == "string" and list[i].group == id) then table.remove(list, i) end
    end
  end
end

-- A name for hooks that belong together; { clear = true } first removes the
-- group's hooks, so a script can run again without doubling them.
function rt.group(name, opts)
  if opts and opts.clear then rt.off(name) end
  return name
end

rt._entry = {}
function rt._dispatch(event, payload)
  local list = hooks[event]
  if not list then return end
  for _, hook in ipairs({ table.unpack(list) }) do
    local wanted = hook.pattern == nil
      or (payload.url ~= nil and rt._matches(hook.pattern, payload.url))
    if wanted then
      if hook.once then rt.off(hook.id) end
      hook.fn(payload)
    end
  end
end
rt._entry[0] = rt._dispatch
-- Like rt._dispatch, but the first hook that returns true stops it: true.
function rt._dispatch_cancel(event, payload)
  local list = hooks[event]
  if not list then return false end
  for _, hook in ipairs({ table.unpack(list) }) do
    local wanted = hook.pattern == nil
      or (payload.url ~= nil and rt._matches(hook.pattern, payload.url))
    if wanted then
      if hook.once then rt.off(hook.id) end
      if hook.fn(payload) == true then return true end
    end
  end
  return false
end

-- rt.defer and rt.every: the browser calls rt._fire(id) after the delay.
local timers, next_timer = {}, 0
local function start(ms, fn, every)
  if type(ms) ~= "number" or ms < 0 then error("the delay is in milliseconds, 0 or more", 3) end
  if type(fn) ~= "function" then error("needs a function", 3) end
  next_timer = next_timer + 1
  local id = next_timer
  timers[id] = { fn = fn, ms = math.floor(ms), every = every }
  rt._timer(id, math.floor(ms))
  return { id = id, stop = function() timers[id] = nil end }
end
function rt.defer(ms, fn) return start(ms, fn, false) end
function rt.every(ms, fn)
  if type(ms) == "number" and ms < 10 then error("rt.every needs 10 ms or more", 2) end
  return start(ms, fn, true)
end
function rt._fire(id)
  local timer = timers[id]
  if not timer then return end
  if timer.every then rt._timer(id, timer.ms) else timers[id] = nil end
  timer.fn()
end
rt._entry[1] = rt._fire

-- Neovim's name for it.
rt.notify = rt.message

-- rt.statusbar.widget(name, fn): fn gives the text of "lua:<name>" in
-- statusbar.widgets each time the bar is drawn; nil removes the widget.
rt.statusbar = {}
local widgets = {}
function rt.statusbar.widget(name, fn)
  if type(name) ~= "string" or not name:match("^[%w_-]+$") then
    error("widget names use letters, digits, - and _", 2)
  end
  if fn ~= nil and type(fn) ~= "function" then error("rt.statusbar.widget takes a function", 2) end
  widgets[name] = fn
end
-- The texts of the widgets in names; a widget that fails is removed.
function rt._widget_texts(names)
  local texts, errors = {}, {}
  for _, name in ipairs(names) do
    local fn = widgets[name]
    if fn then
      local ok, text = pcall(fn)
      if ok and (text == nil or type(text) == "string" or type(text) == "number") then
        texts[name] = text == nil and "" or tostring(text):sub(1, 200)
      else
        widgets[name] = nil
        errors[#errors + 1] = "widget " .. name .. ": " .. (ok and "return a string" or tostring(text))
      end
    end
  end
  return texts, errors
end

-- rt.pack.add(spec or list of specs): plugins, loaded once config.lua has
-- run (after installing or approving them). A spec is a git URL, or a table:
-- { "url" or src = "url" or dir = "~/folder", name, version, trusted, opts, config,
--   event, cmd, keys }; event, cmd and keys make it wait for one of them to load.
rt.pack = {}
local pack_specs = {}
local function add_spec(spec)
  if type(spec) == "string" then spec = { spec } end
  local src = spec.src or spec[1]
  if src == nil and spec.dir == nil then error("a plugin needs a git URL or dir", 3) end
  if spec.subdir ~= nil and src == nil then error("subdir is a folder in a plugin's git repository", 3) end
  local name = spec.name or rt._plugin_name(spec.subdir or src or spec.dir)
  local function list(value)
    if value == nil then return {} end
    if type(value) ~= "table" then return { value } end
    return value
  end
  local keys = {}
  for _, k in ipairs(list(spec.keys)) do
    if type(k) == "table" then
      keys[#keys + 1] = { k[1], k.mode or "normal" }
    else
      keys[#keys + 1] = { k, "normal" }
    end
  end
  rt._pack_spec(name, src or "", spec.dir, spec.version, spec.trusted == true,
    list(spec.event), list(spec.cmd), keys, spec.subdir, spec.riptide)
  pack_specs[name] = spec
end
function rt.pack.add(specs)
  if type(specs) == "string" or specs.src or specs.dir or type(specs[1]) == "string" then
    add_spec(specs)
  else
    for _, spec in ipairs(specs) do add_spec(spec) end
  end
end

-- After a plugin loads: its spec's config function, or require(name).setup(opts).
function rt._pack_ready(name)
  local spec = pack_specs[name]
  if not spec then return end
  if spec.config then
    spec.config()
  elseif spec.opts then
    local module = require(name)
    if type(module) == "table" and type(module.setup) == "function" then module.setup(spec.opts) end
  end
end

-- rt._health(name, required, health): plugin name's required options that
-- are unset, then what its health(report) says, as { level, text } pairs.
function rt._health(name, required, health)
  local results = {}
  local function add(level, text) results[#results + 1] = { level, tostring(text) } end
  local spec = pack_specs[name] or {}
  if spec.config == nil or spec.opts ~= nil then
    local opts = spec.opts or {}
    for _, option in ipairs(required) do
      if opts[option] == nil then add("error", ("option %s is required and not set"):format(option)) end
    end
  end
  if health then
    local report = {}
    for _, level in ipairs({ "ok", "warn", "error" }) do report[level] = function(text) add(level, text) end end
    local ok, err = pcall(health, report)
    if not ok then add("error", "its health check failed: " .. tostring(err)) end
  end
  return results
end

-- A plugin's globals: the safe parts of Lua, its own copy of rt with only the
-- functions its permissions allow, and require limited to plugin modules.
local SAFE = {
  "assert", "error", "ipairs", "next", "pairs", "pcall", "rawequal", "rawget", "rawlen",
  "rawset", "select", "setmetatable", "getmetatable", "tonumber", "tostring", "type", "xpcall",
}
local GATED = {
  spawn = "spawn", which = "spawn", run = "commands", set = "settings", get = "settings",
  history = "history", bookmarks = "history", quickmarks = "history",
  set_bookmarks = "marks", set_quickmarks = "marks",
  -- Answering an upload field hands a site any file.
  answer_fileselect = "files",
}
-- Defined further down, with rt.ui and rt.page.
local ui_for, page_for, secret_for
local function copy(t)
  local out = {}
  for k, v in pairs(t) do out[k] = v end
  return out
end
function rt._sandbox(name, permissions, require_fn)
  local env = {}
  for _, key in ipairs(SAFE) do env[key] = _G[key] end
  for _, lib in ipairs({ "string", "table", "math", "utf8", "coroutine" }) do env[lib] = copy(_G[lib]) end
  if permissions.files then
    env.io, env.os = io, os
  else
    env.os = { time = os.time, date = os.date, clock = os.clock, difftime = os.difftime }
  end
  -- Text only, and in the plugin's globals unless it gives others.
  env.load = function(chunk, chunkname, _, globals) return load(chunk, chunkname, "t", globals or env) end
  env.print = function(...)
    local parts = {}
    for i = 1, select("#", ...) do parts[#parts + 1] = tostring((select(i, ...))) end
    rt.notify(name .. ": " .. table.concat(parts, " "))
  end
  env.require = require_fn
  local api = {}
  for key, value in pairs(rt) do
    if type(key) == "string" and key:sub(1, 1) ~= "_" and key ~= "pack" then
      local needs = GATED[key]
      if needs == nil or permissions[needs] then
        api[key] = type(value) == "table" and copy(value) or value
      end
    end
  end
  -- A key bound to a command line could run anything, :spawn included.
  if not permissions.commands then
    local function only_functions(rhs)
      if type(rhs) ~= "function" then
        error("binding keys to a command line needs the commands permission; bind a function", 3)
      end
    end
    local bind, set = api.bind, api.keymap.set
    api.bind = function(keys, rhs, mode, pattern) only_functions(rhs) return bind(keys, rhs, mode, pattern) end
    api.keymap.set = function(mode, keys, rhs, opts) only_functions(rhs) return set(mode, keys, rhs, opts) end
  end
  -- Questions name the plugin asking. rt.page acts as this plugin, only with
  -- the pages permission, and the browser checks the site again when it runs.
  local own = ui_for(name)
  api.ui = copy(rt.ui)
  api.ui.select, api.ui.input, api.ui.pick_files = own.select, own.input, own.pick_files
  api.ui.float = rt._float_for(name)
  api.ui.panel = rt._panel_for(name)
  api.ui.page = rt._page_for(name)
  -- The bars show riptide's questions; CSS could hide or reword one.
  if permissions.ui then
    api.ui.css = rt._css_for(name)
  else
    api.ui.css = function() error("rt.ui.css needs the ui permission", 2) end
  end
  api.secret = secret_for(name)
  if permissions.pages and #permissions.pages > 0 then
    api.page = page_for(name)
  else
    api.page = nil
  end
  -- Each plugin's stores are its own.
  api.store = function(store) return rt.store(name .. "--" .. (store or "data")) end
  if permissions.settings then env.c = c end
  -- Events that can stop what riptide does, or show every command's
  -- arguments (the URLs and searches you type), need the permission for it.
  local on = api.on
  api.on = function(event, opts, fn)
    if (event == "command" or event == "command_before") and not permissions.commands then
      error(event .. " needs the commands permission", 2)
    end
    if event == "key" and not permissions.keys then
      error("the key event needs the keys permission", 2)
    end
    if event == "fileselect" and not permissions.files then
      error("the fileselect event needs the files permission", 2)
    end
    return on(event, opts, fn)
  end
  -- Passthrough gives the page every key, riptide's included: a plugin that
  -- kept going back to it would lock you out, so it takes the keys permission.
  if not permissions.keys then
    local enter_mode = api.enter_mode
    api.enter_mode = function(mode)
      if mode == "passthrough" then
        error("rt.enter_mode(\"passthrough\") needs the keys permission", 2)
      end
      return enter_mode(mode)
    end
  end
  env.rt = api
  env._G = env
  return env
end

-- A trusted plugin's globals: the shared ones, read and written through,
-- with an rt whose questions, floats, panels, pages and secrets are its own.
function rt._trusted(name)
  local own = ui_for(name)
  local ui = setmetatable({
    select = own.select,
    input = own.input,
    pick_files = own.pick_files,
    float = rt._float_for(name),
    panel = rt._panel_for(name),
    page = rt._page_for(name),
  }, { __index = rt.ui })
  local api = setmetatable({ ui = ui, secret = secret_for(name) }, { __index = rt, __newindex = rt })
  return setmetatable({ rt = api }, { __index = _G, __newindex = _G })
end

-- Nobody changes the string methods for everyone else.
getmetatable("").__metatable = false

-- rt.ui: pickers and questions in the prompt area, as vim.ui has them.
function ui_for(source)
  local ui = {}
  function ui.select(items, opts, on_choice)
    if type(opts) == "function" then opts, on_choice = {}, opts end
    opts = opts or {}
    if #items == 0 then return on_choice(nil, nil) end
    local labels = {}
    for i, item in ipairs(items) do
      labels[i] = tostring(opts.format and opts.format(item) or item)
    end
    rt._ask(source, "select", opts.prompt or "Pick one", labels, function(answer)
      local i = tonumber(answer)
      if i then on_choice(items[i + 1], i + 1) else on_choice(nil, nil) end
    end)
  end
  function ui.input(opts, on_confirm)
    if type(opts) == "function" then opts, on_confirm = {}, opts end
    opts = opts or {}
    rt._ask(source, "input", opts.prompt or "Answer", { default = opts.default, secret = opts.secret }, on_confirm)
  end
  function ui.pick_files(opts, on_choice)
    if type(opts) == "function" then opts, on_choice = {}, opts end
    opts = opts or {}
    local mode = opts.folder and "folder" or (opts.multiple and "files" or "file")
    local data = { mode = mode, dir = opts.dir, extensions = opts.extensions or {} }
    rt._ask(source, "files", opts.prompt or "Choose a file", data, function(answer)
      if answer == nil then return on_choice(nil) end
      on_choice(rt.json.decode(answer))
    end)
  end
  return ui
end

-- rt.page: the current tab's page, as `source` (nil for config.lua).
-- The browser answers with JSON, {"ok": value} or {"error": why}; fn gets
-- (value) or (nil, why).
local function page_result(fn)
  return function(json)
    local ok, answer = pcall(rt.json.decode, json or "")
    if not ok or type(answer) ~= "table" then return fn(nil, "the page's answer wasn't JSON") end
    if answer.error ~= nil then return fn(nil, tostring(answer.error)) end
    return fn(answer.ok, nil, answer.frame)
  end
end
function page_for(source)
  return {
    type = function(text) rt._page(source, "type", text) end,
    key = function(keys) rt._page(source, "key", keys) end,
    fill_login = function(login) rt._page(source, "fill_login", login) end,
    eval = function(code, fn, opts)
      if type(code) ~= "string" or type(fn) ~= "function" then error("rt.page.eval takes code and a function", 2) end
      local frame = opts and opts.frame
      if frame ~= nil and type(frame) ~= "string" then error("rt.page.eval: frame is \"focused\" or a frame's id", 2) end
      rt._page(source, "eval", { code = code, fn = page_result(fn), frame = frame })
    end,
    css = function(css) rt._page(source, "css", css) end,
    selection = function(fn)
      if type(fn) ~= "function" then error("rt.page.selection takes a function", 2) end
      rt._page(source, "selection", { fn = page_result(fn) })
    end,
    hint = function(opts)
      if type(opts) ~= "table" or type(opts.selector) ~= "string" or #opts.selector > 1000
        or type(opts.action) ~= "function" then
        error("rt.page.hint takes { selector = \"css\", action = function(element) }", 2)
      end
      rt._page(source, "hint", { selector = opts.selector, fn = page_result(opts.action) })
    end,
  }
end
-- rt.secret.get(option, fn): one of the plugin's own secret options, from
-- the OS keyring; fn gets (value), (nil) when it isn't set, or (nil, why).
function secret_for(source)
  return {
    get = function(option, fn)
      if source == nil then error("rt.secret: only plugins have secret options", 2) end
      if type(option) ~= "string" or type(fn) ~= "function" then
        error("rt.secret.get takes an option's name and a function", 2)
      end
      rt._secret(source, option, page_result(fn))
    end,
  }
end
rt.ui = ui_for(nil)
rt.page = page_for(nil)
rt.secret = secret_for(nil)

-- rt.history, rt.bookmarks, rt.quickmarks: lists, answered later; see rt.meta.lua.
function rt.history(pattern, fn)
  if type(pattern) ~= "string" or type(fn) ~= "function" then
    error("rt.history takes text to look for and a function", 2)
  end
  rt._read("history", pattern, page_result(fn))
end
function rt.bookmarks(fn)
  if type(fn) ~= "function" then error("rt.bookmarks takes a function", 2) end
  rt._read("bookmarks", "", page_result(fn))
end
function rt.quickmarks(fn)
  if type(fn) ~= "function" then error("rt.quickmarks takes a function", 2) end
  rt._read("quickmarks", "", page_result(fn))
end
-- rt.set_bookmarks, rt.set_quickmarks: replace a list; see rt.meta.lua.
local function marks_arg(list, a, b, what)
  if type(list) ~= "table" then error(what .. " takes a list", 3) end
  local out = {}
  for i, mark in ipairs(list) do
    if type(mark) ~= "table" or type(mark[a]) ~= "string" or mark[a] == ""
      or (mark[b] ~= nil and type(mark[b]) ~= "string") then
      error(("%s: entry %d needs %s and %s, as text"):format(what, i, a, b), 3)
    end
    out[i] = { mark[a], mark[b] or "" }
  end
  return out
end
function rt.set_bookmarks(list, fn)
  rt._write("bookmarks", marks_arg(list, "url", "title", "rt.set_bookmarks"), page_result(fn or function() end))
end
function rt.set_quickmarks(list, fn)
  local marks = marks_arg(list, "name", "url", "rt.set_quickmarks")
  local names = {}
  for i, mark in ipairs(marks) do
    if mark[2] == "" then error(("rt.set_quickmarks: entry %d needs a url"):format(i), 2) end
    if mark[1]:find("%s") then error(("rt.set_quickmarks: entry %d's name has a space"):format(i), 2) end
    if names[mark[1]] then error(("rt.set_quickmarks: %q is named twice"):format(mark[1]), 2) end
    names[mark[1]] = true
  end
  rt._write("quickmarks", marks, page_result(fn or function() end))
end
function rt.close_tab(index)
  if math.type(index) ~= "integer" or index < 1 then error("rt.close_tab takes a tab's index, from 1", 2) end
  rt._tab_action("close", index, 0)
end
function rt.move_tab(from, to)
  if math.type(from) ~= "integer" or math.type(to) ~= "integer" or from < 1 or to < 1 then
    error("rt.move_tab takes two tabs' indexes, from 1", 2)
  end
  rt._tab_action("move", from, to)
end
-- The modes a plugin may switch to; the others belong to riptide's own prompts.
local ENTERABLE = { normal = true, insert = true, caret = true, passthrough = true }
function rt.enter_mode(mode, opts)
  if not ENTERABLE[mode] then error("rt.enter_mode takes normal, insert, caret or passthrough", 2) end
  local frame = opts and opts.frame
  if frame ~= nil and type(frame) ~= "string" then error("rt.enter_mode: frame is a frame's id", 2) end
  rt._enter_mode(mode, frame)
end
function rt.select_tab(index)
  if math.type(index) ~= "integer" or index < 1 then error("rt.select_tab takes a tab's index, from 1", 2) end
  rt._select_tab(index)
end

-- rt.store(name): data kept between runs, saved on every change.
local stores = {}
function rt.store(name)
  if stores[name] then return stores[name] end
  local data = rt._store_load(name)
  local store = {}
  function store.get(key) return data[key] end
  function store.set(key, value)
    data[key] = value
    rt._store_save(name, data)
  end
  function store.all() return data end
  function store.clear()
    data = {}
    rt._store_save(name, data)
  end
  stores[name] = store
  return store
end

-- rt.keymap.set(mode, keys, fn_or_command, { desc = "…" }), as vim.keymap.set:
-- one mode or a list; desc shows in the key hints.
rt.keymap = {}
local function modes_of(mode)
  if mode == nil then return { "normal" } end
  if type(mode) == "string" then return { mode } end
  return mode
end
function rt.keymap.set(mode, keys, rhs, opts)
  for _, m in ipairs(modes_of(mode)) do
    local command = rt.bind(keys, rhs, m, opts and opts.pattern)
    if opts and opts.desc then rt._describe(command, opts.desc) end
  end
end
function rt.keymap.del(mode, keys)
  for _, m in ipairs(modes_of(mode)) do rt.unbind(keys, m) end
end

-- rt.ui.float(opts): a box of text over the page; see rt.meta.lua. A
-- plugin's floats carry its name, so they can't pass for riptide's own.
local floats, last_float = {}, 0
local function float_spec(opts)
  local spec = {}
  for _, key in ipairs({ "title", "lines", "width", "position", "timeout" }) do spec[key] = opts[key] end
  spec.keys = {}
  for key, fn in pairs(opts.keys or {}) do
    if type(key) ~= "string" or type(fn) ~= "function" then error("keys maps key names to functions", 3) end
    spec.keys[#spec.keys + 1] = key
  end
  return spec
end
function rt._float_for(source)
  return function(opts)
    if type(opts) ~= "table" then error("rt.ui.float takes a table", 2) end
    last_float = last_float + 1
    local id = last_float
    local handle = { id = id }
    local current = opts
    floats[id] = { opts = opts, handle = handle }
    function handle:update(changes)
      if not floats[id] then return end
      local merged = {}
      for k, v in pairs(current) do merged[k] = v end
      for k, v in pairs(changes or {}) do merged[k] = v end
      current = merged
      floats[id].opts = merged
      rt._float(id, source or "", float_spec(merged))
    end
    function handle:close()
      if floats[id] then
        floats[id] = nil
        rt._float_close(id)
      end
    end
    function handle:is_open() return floats[id] ~= nil end
    rt._float(id, source or "", float_spec(opts))
    return handle
  end
end
function rt._float_key(id, key)
  local float = floats[id]
  local fn = float and float.opts.keys and float.opts.keys[key]
  if fn then fn(float.handle) end
end
function rt._float_closed(id)
  local float = floats[id]
  floats[id] = nil
  if float and float.opts.on_close then float.opts.on_close() end
end
rt.ui.float = rt._float_for(nil)

-- rt.ui.panel(opts): lines beside or below the page; see rt.meta.lua.
local panels, last_panel = {}, 0
local function panel_spec(opts)
  local spec = {}
  for _, key in ipairs({ "title", "lines", "side", "size" }) do spec[key] = opts[key] end
  spec.keys = {}
  for key, fn in pairs(opts.keys or {}) do
    if type(key) ~= "string" or type(fn) ~= "function" then error("keys maps key names to functions", 3) end
    spec.keys[#spec.keys + 1] = key
  end
  return spec
end
function rt._panel_for(source)
  return function(opts)
    if type(opts) ~= "table" then error("rt.ui.panel takes a table", 2) end
    last_panel = last_panel + 1
    local id = last_panel
    local handle = { id = id }
    panels[id] = { opts = opts, handle = handle }
    function handle:update(changes)
      local panel = panels[id]
      if not panel then return end
      local merged = {}
      for k, v in pairs(panel.opts) do merged[k] = v end
      for k, v in pairs(changes or {}) do merged[k] = v end
      panel.opts = merged
      rt._panel(id, source or "", panel_spec(merged))
    end
    function handle:close()
      if panels[id] then
        panels[id] = nil
        rt._panel_close(id)
      end
    end
    function handle:focus() if panels[id] then rt._panel_focus(id) end end
    function handle:is_open() return panels[id] ~= nil end
    rt._panel(id, source or "", panel_spec(opts))
    return handle
  end
end
function rt._panel_key(id, key, line)
  local panel = panels[id]
  local fn = panel and panel.opts.keys and panel.opts.keys[key]
  if fn then fn(panel.handle, line) end
end
function rt._panel_closed(id)
  local panel = panels[id]
  panels[id] = nil
  if panel and panel.opts.on_close then panel.opts.on_close() end
end
rt.ui.panel = rt._panel_for(nil)

-- rt.ui.css(css): a stylesheet for riptide's own parts; see rt.meta.lua.
function rt._css_for(source)
  return function(css)
    if css ~= nil and type(css) ~= "string" then error("rt.ui.css takes a string or nil", 2) end
    rt._ui_css(source or "", css or "")
  end
end
rt.ui.css = rt._css_for(nil)

-- rt.ui.page(opts): one of a plugin's own pages, in a tab; see rt.meta.lua.
local plugin_pages, last_page = {}, 0
function rt._page_for(source)
  return function(opts)
    opts = opts or {}
    if source == nil then error("rt.ui.page: only plugins have pages", 2) end
    local path = opts.path or "index.html"
    if type(path) ~= "string" or path:find("%.%.") or path:find("[?#]") then
      error("rt.ui.page: path is a file in the plugin's pages folder", 2)
    end
    last_page = last_page + 1
    local id = last_page
    local handle = { id = id }
    plugin_pages[id] = { source = source, opts = opts, handle = handle }
    function handle:send(name, data)
      rt._page_send(source, id, tostring(name), data == nil and "null" or rt.json.encode(data))
    end
    function handle:resize(width, height)
      if type(width) ~= "number" or type(height) ~= "number" then
        error("page:resize(width, height): sizes in pixels", 2)
      end
      rt._page_resize(source, id, width, height)
    end
    function handle:close()
      if plugin_pages[id] then
        plugin_pages[id] = nil
        rt._page_close(source, id)
      end
    end
    rt._page_open(source, id, path, opts)
    return handle
  end
end
function rt._page_moved(source, id, x, y)
  local page = plugin_pages[id]
  if not page or page.source ~= source or not page.opts.on_move then return end
  page.opts.on_move(x, y, page.handle)
end
function rt._page_message(source, id, name, json)
  local page = plugin_pages[id]
  if not page or page.source ~= source or not page.opts.on_message then return end
  local ok, data = pcall(rt.json.decode, json)
  if not ok then error("a page sent a message that isn't JSON: " .. tostring(data)) end
  page.opts.on_message(name, data, page.handle)
end
rt.ui.page = rt._page_for(nil)
"##;

/// The events `rt.on` takes, with what each one's table carries.
pub const EVENTS: &[(&str, &str)] = &[
    ("startup", "riptide has started and loaded config.lua"),
    ("quit", "riptide is about to quit"),
    ("load_started", "a tab started loading a page (url)"),
    ("load_finished", "a tab finished loading a page (url)"),
    ("url_changed", "a tab's address changed (url)"),
    ("title_changed", "a tab's title changed (url, title)"),
    (
        "page_error",
        "a tab's page failed to load (url, error: Chromium's name for it, e.g. ERR_NAME_NOT_RESOLVED)",
    ),
    ("tab_opened", "a tab was opened (url)"),
    ("tab_closed", "a tab was closed (url)"),
    (
        "tab_moved",
        "the current tab moved in the tab bar (url, from, to; indexes from 1)",
    ),
    (
        "tab_selected",
        "another tab became the current one (url, index from 1)",
    ),
    (
        "window_opened",
        "a window was opened (private: \"true\" or \"false\")",
    ),
    ("window_closed", "a window was closed"),
    ("focus_gained", "a riptide window became the active window"),
    (
        "focus_lost",
        "a riptide window stopped being the active window",
    ),
    ("mode_changed", "the mode changed (from, to)"),
    (
        "insert_entered",
        "a text field took focus and riptide entered insert mode (url)",
    ),
    (
        "command",
        "a command ran, typed, bound to a key or run by a script (name, args)",
    ),
    (
        "command_before",
        "a command is about to run (name, args, url); a hook that returns true cancels it",
    ),
    (
        "key",
        "keys in normal mode that nothing is bound to (keys, e.g. x, gx or <Ctrl-x>; mode; url); a hook that returns true keeps them from the page",
    ),
    ("setting_changed", "a setting changed (name, value as text)"),
    (
        "theme_changed",
        "the theme in use changed, by ui.theme or the system's light or dark mode (theme)",
    ),
    (
        "prompt_shown",
        "riptide asked a question (topic: dialog, permission, login, download, certificate, files or confirm; title, message, url)",
    ),
    (
        "permission_answered",
        "you answered a site's permission request (site, permissions, answer: allow, block or not_now, remembered: \"true\" or \"false\")",
    ),
    ("download_started", "a download started (url, path)"),
    (
        "download_finished",
        "a download finished (url, path, state: done, failed or cancelled)",
    ),
    (
        "fileselect",
        "an upload field asks for files (mode: file, files or folder; dir; extensions, comma-separated; title; url; id); a hook that returns true answers it later with rt.answer_fileselect(e.id, paths)",
    ),
];

struct State {
    ops: Vec<ConfigOp>,
    settings: Settings,
    /// False while `config.lua` runs; afterwards `rt.set` becomes a `:set`.
    loaded: bool,
    context: Context,
    actions: Vec<Action>,
    next_callback: u32,
    commands: Vec<(String, String)>,
    /// `rt.keymap.set`'s `desc`, by the command a key runs (`lua-call 3`).
    descriptions: std::collections::BTreeMap<String, String>,
    /// Plugins from `rt.pack.add`, in order.
    specs: Vec<PluginSpec>,
    /// Plugins loaded so far, whose modules `require` finds.
    plugins: Vec<LoadedPlugin>,
    /// The config's own modules `require` read, and how they were then.
    modules: Vec<(PathBuf, crate::watch::Stamp)>,
    /// Events some `rt.on` hooked since the config loaded.
    hooked: std::collections::BTreeSet<String>,
}

/// A plugin `rt.pack.add` asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginSpec {
    pub name: String,
    /// A git URL; empty for a local folder.
    pub src: String,
    /// A local folder, already expanded.
    pub dir: Option<std::path::PathBuf>,
    /// A tag, branch or commit to use.
    pub version: String,
    /// Run without the sandbox, with all permissions.
    pub trusted: bool,
    /// Load only once one of these events fires, commands runs or keys are
    /// pressed; with none of them, load at startup.
    pub events: Vec<String>,
    pub commands: Vec<String>,
    pub keys: Vec<(Mode, String)>,
    /// The plugin's folder inside its git repository, for a repository of
    /// several plugins; empty for its root.
    pub subdir: String,
    /// A riptide build, by its commit, that loads it even though its
    /// manifest's `riptide` requirement leaves this riptide out.
    pub riptide: Option<String>,
    /// From `plugins.toml` (the Plugins tab or `:pack-add`), not config.lua.
    pub added: bool,
}

impl PluginSpec {
    /// Whether it waits for an event, command or key to load.
    pub fn is_lazy(&self) -> bool {
        !(self.events.is_empty() && self.commands.is_empty() && self.keys.is_empty())
    }
}

#[derive(Clone)]
struct LoadedPlugin {
    name: String,
    dir: std::path::PathBuf,
    /// Its globals: a sandbox, or the shared ones when trusted.
    env: mlua::Table,
    /// The sites `rt.page` may act on; `None` when trusted.
    pages: Option<Vec<String>>,
}

/// What callbacks see of the browser.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub url: String,
    pub title: String,
    pub mode: String,
    pub count: Option<u32>,
    /// The tabs of the current window, in order.
    pub tabs: Vec<TabInfo>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabInfo {
    pub title: String,
    pub url: String,
    pub current: bool,
    pub pinned: bool,
}

/// Part of the current page, in CSS pixels from its viewport's top left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Where `rt.ui.page` shows a page (its `where`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PagePlace {
    Tab,
    Panel {
        side: String,
        size: u32,
    },
    /// A box over the page, as an extension's popup; sized to its content
    /// unless `size` gives the width and height, or `over` the part of the
    /// current page it covers (CSS pixels, as `getBoundingClientRect`).
    /// `all_keys` gives it every key, bindings and Escape included.
    Float {
        size: Option<(u32, u32)>,
        over: Option<PageRect>,
        /// From where `over` puts it, in CSS pixels.
        offset: Option<(i32, i32)>,
        /// The frame `over` is measured in, by id; the main frame without one.
        frame: Option<String>,
        /// In the middle of the page area rather than at its top right.
        center: bool,
        all_keys: bool,
    },
}

/// What callbacks ask the browser to do, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A command line, e.g. `open -t x`.
    Run(String),
    Message {
        level: rt_core::engine::Level,
        text: String,
    },
    /// `rt.open`: open a URL, never through a command line (a URL could
    /// otherwise carry `;;` and a second command).
    Open { url: String, target: OpenTarget },
    /// `rt.defer`/`rt.every`: call timer `id` back after `ms` milliseconds.
    Timer { id: u32, ms: u32 },
    /// `rt.spawn`: run a program; [`spawned`] hands the result to `callback`.
    Spawn(SpawnRequest),
    /// `rt.bind` after loading: bind for this run only, never saved.
    Bind {
        mode: Mode,
        keys: String,
        command: String,
    },
    /// `rt.keymap.set(…, { pattern })` after loading: for matching pages only.
    BindFor {
        pattern: String,
        mode: Mode,
        keys: String,
        command: String,
    },
    /// `rt.unbind` after loading, never saved.
    Unbind { mode: Mode, keys: String },
    /// `rt.ui.select`/`rt.ui.input`: ask in the prompt area; [`answered`]
    /// hands the answer to callback `id`. `source` names who asks.
    Ask {
        id: u32,
        source: String,
        prompt: String,
        ask: Ask,
    },
    /// `rt.page.*` on the current tab, never through a command line, so the
    /// text stays out of history, `.` and messages. `pages` is where the
    /// plugin may act (`None`: config.lua or a trusted plugin), checked
    /// against the tab when it runs.
    Page {
        plugin: Option<String>,
        pages: Option<Vec<String>>,
        request: PageRequest,
    },
    /// `rt.ui.float` or a float's `update`: show float `id`. `source` is the
    /// plugin that drew it, empty for `config.lua`.
    Float {
        id: u32,
        source: String,
        spec: FloatSpec,
    },
    /// A float's `close`.
    FloatClose { id: u32 },
    /// `rt.ui.panel` or a panel's `update`.
    Panel {
        id: u32,
        source: String,
        spec: PanelSpec,
    },
    /// A panel's `close`.
    PanelClose { id: u32 },
    /// `rt.ui.css`: `source`'s stylesheet for riptide's own bars, overlay,
    /// floats and panels, replacing its last one; empty removes it.
    UiCss { source: String, css: String },
    /// A panel's `focus`: its keys work until Escape.
    PanelFocus { id: u32 },
    /// `rt.ui.page`: open page `id` of plugin `source`, its `pages/<path>`.
    PluginPage {
        source: String,
        id: u32,
        path: String,
        title: String,
        place: PagePlace,
    },
    /// A page handle's `close`.
    PluginPageClose { source: String, id: u32 },
    /// A float page handle's `resize`.
    PluginPageResize {
        source: String,
        id: u32,
        width: u32,
        height: u32,
    },
    /// The plugin test runner presses riptide keys.
    Keys(String),
    /// `rt.secret.get`: plugin `plugin`'s secret `option` goes to callback
    /// `callback` (in `rt._answers`). Only names here, never the value.
    Secret {
        plugin: String,
        option: String,
        callback: u32,
    },
    /// `rt.history`, `rt.bookmarks`, `rt.quickmarks`: the list `kind` (with
    /// `pattern` for history) goes to callback `callback`.
    Read {
        kind: String,
        pattern: String,
        callback: u32,
    },
    /// `rt.select_tab`: show tab `index` (from 0) of the current window.
    SelectTab(usize),
    /// `rt.enter_mode`: switch to `mode`, as `:mode-enter` does; caret mode
    /// in frame `.1` when given.
    EnterMode(Mode, Option<String>),
    /// `rt.close_tab`: close tab `index` (from 0) of the current window.
    CloseTab(usize),
    /// `rt.move_tab`: move tab `from` to `to` (from 0) in the current window.
    MoveTab { from: usize, to: usize },
    /// `rt.set_bookmarks`, `rt.set_quickmarks`: replace list `kind` with
    /// `marks`, then answer callback `callback`.
    Write {
        kind: String,
        marks: Vec<(String, String)>,
        callback: u32,
    },
    /// The plugin test runner is done: quit with this exit code.
    Exit(i32),
    /// `rt.answer_fileselect`: answer upload field `id`, which a
    /// `fileselect` hook took; `None` cancels it.
    AnswerFileselect { id: u64, paths: Option<Vec<String>> },
    /// A page handle's `send`: `json` to plugin `source`'s page `id`.
    PluginPageSend {
        source: String,
        id: u32,
        name: String,
        json: String,
    },
}

/// What `rt.ui` asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Pick one of these labels.
    Select(Vec<String>),
    /// Type an answer; `secret` masks it.
    Input { default: String, secret: bool },
    /// Choose files in the file picker, starting in `dir` (`~` allowed; none
    /// means `fileselect.directory`). The answer is a JSON list of paths.
    Files {
        mode: rt_core::fileselect::FileMode,
        dir: Option<String>,
        extensions: Vec<String>,
    },
}

/// What `rt.page` does to the current page.
#[derive(Clone, PartialEq, Eq)]
pub enum PageRequest {
    /// Type text into the focused field.
    Type(String),
    /// Press keys, as `:fake-key` does.
    Key(String),
    /// Fill the page's login form, only while the tab is still on `host`.
    FillLogin {
        host: String,
        username: Option<String>,
        password: Option<String>,
        submit: bool,
    },
    /// Evaluate a JavaScript expression in the page; its JSON value goes to
    /// callback `callback` (in `rt._answers`). `frame` is `"focused"` or a
    /// frame's id, and the main frame without one.
    Eval {
        code: String,
        callback: u32,
        frame: Option<String>,
    },
    /// Add a stylesheet to the page.
    Css(String),
    /// The selected text goes to callback `callback`.
    Selection { callback: u32 },
    /// Hint the elements `selector` matches; the picked one goes to `callback`.
    Hint { selector: String, callback: u32 },
}

// Debug output never shows what's typed or filled.
impl std::fmt::Debug for PageRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Type(_) => f.write_str("Type(..)"),
            Self::Key(keys) => write!(f, "Key({keys:?})"),
            Self::FillLogin { host, submit, .. } => {
                write!(f, "FillLogin {{ host: {host:?}, submit: {submit}, .. }}")
            }
            Self::Eval { callback, .. } => write!(f, "Eval {{ callback: {callback}, .. }}"),
            Self::Css(_) => f.write_str("Css(..)"),
            Self::Selection { callback } => write!(f, "Selection {{ callback: {callback} }}"),
            Self::Hint { selector, callback } => {
                write!(f, "Hint {{ selector: {selector:?}, callback: {callback} }}")
            }
        }
    }
}

/// What `rt.ui.float` draws: text in lines of highlighted chunks, never HTML.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct FloatSpec {
    pub title: String,
    /// Each line's chunks: text and an optional highlight group from [`FLOAT_GROUPS`].
    pub lines: Lines,
    /// The widest it gets, in characters.
    pub width: u32,
    /// One of [`FLOAT_POSITIONS`].
    pub position: String,
    /// Close by itself after this many milliseconds.
    pub timeout: Option<u32>,
    /// The keys it takes while it's the newest float with keys.
    pub keys: Vec<String>,
    /// The line to mark and keep in view; only riptide's own floats set it.
    pub cursor: Option<usize>,
}

/// Highlight groups a float's text can use; the theme gives their colours.
pub const FLOAT_GROUPS: &[&str] = &[
    "title", "muted", "accent", "match", "url", "key", "info", "warning", "error",
];

pub const FLOAT_POSITIONS: &[&str] = &["center", "top", "bottom", "top-right", "bottom-right"];

const FLOAT_MAX_LINES: usize = 500;

/// Text lines for a float or panel: each a list of `(text, highlight)` chunks.
pub type Lines = Vec<Vec<(String, Option<String>)>>;

/// `opts.lines` for `what` (`rt.ui.float`), at most `max` lines.
fn lines_from_lua(what: &str, table: &mlua::Table, max: usize) -> mlua::Result<Lines> {
    let bad = |text: String| mlua::Error::runtime(format!("{what}: {text}"));
    let shape = "a line is a string or a list of { text, highlight }";
    let chunk = |value: mlua::Value| -> mlua::Result<(String, Option<String>)> {
        match value {
            mlua::Value::String(s) => Ok((s.to_str()?.to_string(), None)),
            mlua::Value::Table(t) => {
                let text: String = t.get(1)?;
                let group: Option<String> = t.get(2)?;
                if let Some(g) = &group
                    && !FLOAT_GROUPS.contains(&g.as_str())
                {
                    return Err(bad(format!(
                        "no highlight {g:?}; use {}",
                        FLOAT_GROUPS.join(", ")
                    )));
                }
                Ok((text, group))
            }
            _ => Err(bad(shape.into())),
        }
    };
    let mut lines = Vec::new();
    let raw: Option<mlua::Table> = table.get("lines")?;
    for line in raw.iter().flat_map(|t| t.sequence_values::<mlua::Value>()) {
        match line? {
            mlua::Value::String(s) => {
                for text in s.to_str()?.split('\n') {
                    lines.push(vec![(text.to_string(), None)]);
                }
            }
            mlua::Value::Table(chunks) => {
                let line = chunks
                    .sequence_values::<mlua::Value>()
                    .map(|c| chunk(c?))
                    .collect::<mlua::Result<_>>()?;
                lines.push(line);
            }
            _ => return Err(bad(shape.into())),
        }
        if lines.len() > max {
            return Err(bad(format!("at most {max} lines")));
        }
    }
    Ok(lines)
}

/// `opts.keys`' names (the prelude passes the names, keeping the functions): each one key.
fn keys_from_lua(what: &str, table: &mlua::Table) -> mlua::Result<Vec<String>> {
    let mut keys = Vec::new();
    for key in table.get::<Vec<String>>("keys")? {
        match Key::parse_sequence(&key) {
            Ok(seq) if seq.len() == 1 => keys.push(key),
            _ => {
                return Err(mlua::Error::runtime(format!(
                    "{what}: {key:?} isn't one key"
                )));
            }
        }
    }
    Ok(keys)
}

impl FloatSpec {
    fn from_lua(table: &mlua::Table) -> mlua::Result<Self> {
        let what = "rt.ui.float";
        let title: Option<String> = table.get("title")?;
        let width: Option<u32> = table.get("width")?;
        let position: Option<String> = table.get("position")?;
        let position = position.unwrap_or_else(|| "center".into());
        if !FLOAT_POSITIONS.contains(&position.as_str()) {
            return Err(mlua::Error::runtime(format!(
                "{what}: position is one of {}",
                FLOAT_POSITIONS.join(", ")
            )));
        }
        Ok(Self {
            title: title.unwrap_or_default(),
            lines: lines_from_lua(what, table, FLOAT_MAX_LINES)?,
            width: width.unwrap_or(60).clamp(10, 200),
            position,
            timeout: table.get("timeout")?,
            keys: keys_from_lua(what, table)?,
            cursor: None,
        })
    }
}

/// What `rt.ui.panel` draws: a list of lines beside or below the page.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct PanelSpec {
    pub title: String,
    pub lines: Lines,
    /// `left`, `right` or `bottom`.
    pub side: String,
    /// Its width beside the page, or height below it, in pixels.
    pub size: u32,
    /// The keys it takes while focused; `j`/`k` move its cursor.
    pub keys: Vec<String>,
    /// A plugin page's URL to show instead of lines (`rt.ui.page` in a panel).
    pub page: Option<String>,
}

pub const PANEL_SIDES: &[&str] = &["left", "right", "bottom"];

const PANEL_MAX_LINES: usize = 5000;

impl PanelSpec {
    fn from_lua(table: &mlua::Table) -> mlua::Result<Self> {
        let what = "rt.ui.panel";
        let side: Option<String> = table.get("side")?;
        let side = side.unwrap_or_else(|| "left".into());
        if !PANEL_SIDES.contains(&side.as_str()) {
            return Err(mlua::Error::runtime(format!(
                "{what}: side is one of {}",
                PANEL_SIDES.join(", ")
            )));
        }
        let size: Option<u32> = table.get("size")?;
        let default = if side == "bottom" { 200 } else { 300 };
        Ok(Self {
            title: table.get::<Option<String>>("title")?.unwrap_or_default(),
            lines: lines_from_lua(what, table, PANEL_MAX_LINES)?,
            side,
            size: size.unwrap_or(default).clamp(80, 2000),
            keys: keys_from_lua(what, table)?,
            page: None,
        })
    }
}

/// A key pressed while panel `id` is focused, its cursor on `line` (from 1).
pub fn panel_key(id: u32, key: &str, line: u32, context: &Context) -> Result<Vec<Action>, String> {
    let key = key.to_string();
    run_guarded(context, move |lua, _| {
        let api: mlua::Table = lua.globals().get("rt")?;
        api.get::<mlua::Function>("_panel_key")?
            .call::<()>((id, key, line))
    })
}

/// A message from page `id` of plugin `source`: its handle's `on_message`.
pub fn page_message(
    source: &str,
    id: u32,
    name: &str,
    json: &str,
    context: &Context,
) -> Result<Vec<Action>, String> {
    let (source, name, json) = (source.to_string(), name.to_string(), json.to_string());
    run_guarded(context, move |lua, _| {
        let api: mlua::Table = lua.globals().get("rt")?;
        api.get::<mlua::Function>("_page_message")?
            .call::<()>((source, id, name, json))
    })
}

/// Float page `id` of plugin `source` was dragged: its `on_move(x, y)`.
pub fn page_moved(
    source: &str,
    id: u32,
    x: i32,
    y: i32,
    context: &Context,
) -> Result<Vec<Action>, String> {
    let source = source.to_string();
    run_guarded(context, move |lua, _| {
        let api: mlua::Table = lua.globals().get("rt")?;
        api.get::<mlua::Function>("_page_moved")?
            .call::<()>((source, id, x, y))
    })
}

/// Panel `id` was closed by riptide (its window closed): its `on_close`.
pub fn panel_closed(id: u32, context: &Context) -> Result<Vec<Action>, String> {
    run_guarded(context, move |lua, _| {
        let api: mlua::Table = lua.globals().get("rt")?;
        api.get::<mlua::Function>("_panel_closed")?.call::<()>(id)
    })
}

/// A key pressed while float `id` takes keys: call its function.
pub fn float_key(id: u32, key: &str, context: &Context) -> Result<Vec<Action>, String> {
    let key = key.to_string();
    run_guarded(context, move |lua, _| {
        let api: mlua::Table = lua.globals().get("rt")?;
        api.get::<mlua::Function>("_float_key")?
            .call::<()>((id, key))
    })
}

/// Float `id` was closed by riptide (Escape, its timeout, its window): its `on_close`.
pub fn float_closed(id: u32, context: &Context) -> Result<Vec<Action>, String> {
    run_guarded(context, move |lua, _| {
        let api: mlua::Table = lua.globals().get("rt")?;
        api.get::<mlua::Function>("_float_closed")?.call::<()>(id)
    })
}

/// Where `rt.open` opens a URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    Current,
    Tab,
    Background,
    Window,
    Private,
}

/// A program for the browser to run for `rt.spawn`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnRequest {
    pub argv: Vec<String>,
    pub stdin: Option<String>,
    pub cwd: Option<String>,
    pub env: Vec<(String, String)>,
    /// Kept in `rt._spawned`; `None` when there's no callback.
    pub callback: Option<u32>,
}

/// How an `rt.spawn` program ended, for its callback.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnResult {
    /// The exit code; `None` if it was killed by a signal or didn't start.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// Why it couldn't run.
    pub error: Option<String>,
}

/// The Lua VM `config.lua` ran in, kept for its callbacks. It lives on the
/// thread that loads the config (CEF's UI thread).
struct Runtime {
    lua: Lua,
    state: Rc<RefCell<State>>,
    config_dir: std::path::PathBuf,
}

thread_local! {
    static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

/// Forget the VM, e.g. because `config.lua` no longer exists.
pub fn clear_runtime() {
    RUNTIME.with(|r| *r.borrow_mut() = None);
}

/// Commands defined with `rt.command`, as `(name, description)`.
pub fn user_commands() -> Vec<(String, String)> {
    RUNTIME.with(|r| {
        r.borrow()
            .as_ref()
            .map(|rt| rt.state.borrow().commands.clone())
            .unwrap_or_default()
    })
}

/// The modules in the config dir that `config.lua` required, and how they
/// were when read.
pub fn config_modules() -> Vec<(PathBuf, crate::watch::Stamp)> {
    RUNTIME.with(|r| {
        r.borrow()
            .as_ref()
            .map(|rt| rt.state.borrow().modules.clone())
            .unwrap_or_default()
    })
}

/// How long one callback may run before it's stopped.
const CALLBACK_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Call a Lua function from the runtime's tables with `args`.
fn invoke(
    table: &str,
    key: mlua::Value,
    args: mlua::MultiValue,
    context: &Context,
) -> Result<Vec<Action>, String> {
    let table = table.to_string();
    run_guarded(context, move |lua, _| {
        let api: mlua::Table = lua.globals().get("rt")?;
        let table: mlua::Table = api.get(table)?;
        match table.get::<mlua::Value>(key)? {
            mlua::Value::Function(f) => f.call::<()>(args),
            mlua::Value::Table(hooks) => {
                for hook in hooks.sequence_values::<mlua::Function>() {
                    hook?.call::<()>(args.clone())?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    })
}

/// Run `f` in the runtime with `context`, stopping it after
/// [`CALLBACK_LIMIT`], and return the actions it asked for.
fn run_guarded(
    context: &Context,
    f: impl FnOnce(&Lua, &Rc<RefCell<State>>) -> mlua::Result<()>,
) -> Result<Vec<Action>, String> {
    run_limited(CALLBACK_LIMIT, context, f)
}

/// [`run_guarded`] with its own time limit.
fn run_limited(
    limit: std::time::Duration,
    context: &Context,
    f: impl FnOnce(&Lua, &Rc<RefCell<State>>) -> mlua::Result<()>,
) -> Result<Vec<Action>, String> {
    RUNTIME.with(|r| {
        let runtime = r.borrow();
        let Some(rt) = runtime.as_ref() else {
            return Err("config.lua isn't loaded".to_string());
        };
        rt.state.borrow_mut().context = context.clone();
        RUNNING.with(|r| r.set(true));
        // A callback runs on the browser's UI thread: one that doesn't
        // finish (a loop) would freeze the browser, so stop it instead.
        let deadline = std::time::Instant::now() + limit;
        let _ = rt.lua.set_hook(
            mlua::HookTriggers::new().every_nth_instruction(10_000),
            move |_, _| {
                if std::time::Instant::now() > deadline {
                    Err(mlua::Error::runtime(format!(
                        "stopped after {} ms; long work belongs in rt.spawn or a timer",
                        limit.as_millis()
                    )))
                } else {
                    Ok(mlua::VmState::Continue)
                }
            },
        );
        let result = f(&rt.lua, &rt.state);
        RUNNING.with(|r| r.set(false));
        rt.lua.remove_hook();
        let actions = std::mem::take(&mut rt.state.borrow_mut().actions);
        result
            .map(|()| actions)
            .map_err(|e| tidy_error(&e.to_string(), &rt.config_dir))
    })
}

/// Whether some `rt.on(event, …)` hook was set since the config loaded.
pub fn has_hooks(event: &str) -> bool {
    RUNTIME.with(|r| {
        r.borrow()
            .as_ref()
            .is_some_and(|rt| rt.state.borrow().hooked.contains(event))
    })
}

thread_local! {
    /// A guarded call is running; another would take its actions.
    static RUNNING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Ask the `command_before` hooks about command `name` with `args`: true if
/// one cancelled it. What else they asked for comes back to be done after.
pub fn command_before(
    name: &str,
    args: &str,
    context: &Context,
) -> Result<(bool, Vec<Action>), String> {
    cancellable("command_before", &[("name", name), ("args", args)], context)
}

/// Ask the `fileselect` hooks about an upload field: true if one took it,
/// to answer with `rt.answer_fileselect`.
pub fn fileselect(
    fields: &[(&str, &str)],
    context: &Context,
) -> Result<(bool, Vec<Action>), String> {
    cancellable("fileselect", fields, context)
}

/// How long `key` hooks get, since they run as you type.
const KEY_LIMIT: std::time::Duration = std::time::Duration::from_millis(50);

/// Ask the `key` hooks about `keys`, unbound in normal mode: true if one
/// keeps them from the page. What else they asked for comes back too.
pub fn key_unbound(keys: &str, context: &Context) -> Result<(bool, Vec<Action>), String> {
    cancellable_within(
        KEY_LIMIT,
        "key",
        &[("keys", keys), ("mode", "normal")],
        context,
    )
}

/// Run `event`'s hooks with `fields` and the URL until one returns true.
fn cancellable(
    event: &str,
    fields: &[(&str, &str)],
    context: &Context,
) -> Result<(bool, Vec<Action>), String> {
    cancellable_within(CALLBACK_LIMIT, event, fields, context)
}

/// [`cancellable`], with its own time limit.
fn cancellable_within(
    limit: std::time::Duration,
    event: &str,
    fields: &[(&str, &str)],
    context: &Context,
) -> Result<(bool, Vec<Action>), String> {
    if RUNNING.with(std::cell::Cell::get) {
        return Ok((false, Vec::new()));
    }
    let cancelled = std::cell::Cell::new(false);
    let actions = run_limited(limit, context, |lua, _| {
        let api: mlua::Table = lua.globals().get("rt")?;
        let dispatch: mlua::Function = api.get("_dispatch_cancel")?;
        let payload = lua.create_table()?;
        for (key, value) in fields {
            payload.set(*key, *value)?;
        }
        payload.set("url", context.url.as_str())?;
        cancelled.set(dispatch.call((event, payload))?);
        Ok(())
    })?;
    Ok((cancelled.get(), actions))
}

/// Status bar widgets get this long each time the bar is drawn.
const WIDGET_LIMIT: std::time::Duration = std::time::Duration::from_millis(50);

/// The texts of the `rt.statusbar.widget`s named, and the errors of any
/// that failed (which are removed). What else they ask for is ignored.
pub fn widget_texts(
    names: &[String],
    context: &Context,
) -> (std::collections::BTreeMap<String, String>, Vec<String>) {
    let out = RefCell::new(Default::default());
    let result = run_limited(WIDGET_LIMIT, context, |lua, _| {
        let api: mlua::Table = lua.globals().get("rt")?;
        let texts: mlua::Function = api.get("_widget_texts")?;
        *out.borrow_mut() = texts.call(names.to_vec())?;
        Ok(())
    });
    let (texts, mut errors): (std::collections::BTreeMap<String, String>, Vec<String>) =
        out.into_inner();
    if let Err(e) = result {
        errors.push(e);
    }
    (texts, errors)
}

/// What a plugin's health check found: `"ok"`, `"warn"` or `"error"`, and what.
pub type HealthItem = (String, String);

/// Plugin `name`'s health: its `required` options that are unset, then, once
/// it has `loaded`, what its module's `health(report)` says. What else it
/// asks for is ignored.
pub fn plugin_health(
    name: &str,
    required: &[String],
    loaded: bool,
    context: &Context,
) -> Vec<HealthItem> {
    let out: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
    let mut items = Vec::new();
    let result = run_guarded(context, |lua, state| {
        let mut health = None;
        if loaded {
            match plugin_module(lua, state, name, Some(&[name.to_string()])) {
                Ok(Some(Value::Table(module))) => {
                    health = module
                        .get::<Option<mlua::Function>>("health")
                        .ok()
                        .flatten();
                }
                Ok(_) => {}
                Err(e) => items.push(("error".to_string(), format!("its module failed: {e}"))),
            }
        }
        let api: mlua::Table = lua.globals().get("rt")?;
        let check: mlua::Function = api.get("_health")?;
        *out.borrow_mut() = check.call((name, required.to_vec(), health))?;
        Ok(())
    });
    if let Err(e) = result {
        items.push(("error".to_string(), e));
    }
    let found = out
        .into_inner()
        .into_iter()
        .filter_map(|pair| match pair.as_slice() {
            [level, text] => Some((level.clone(), text.clone())),
            _ => None,
        });
    found.chain(items).collect()
}

/// Add a plugin another needs (its `dependencies`) and config.lua didn't
/// list. False if one by that name is there already.
pub fn add_plugin_spec(spec: PluginSpec) -> bool {
    RUNTIME.with(|r| {
        let runtime = r.borrow();
        let Some(rt) = runtime.as_ref() else {
            return false;
        };
        let mut state = rt.state.borrow_mut();
        if state.specs.iter().any(|s| s.name == spec.name) {
            return false;
        }
        state.specs.push(spec);
        true
    })
}

/// The plugins `rt.pack.add` asked for, in order.
pub fn plugin_specs() -> Vec<PluginSpec> {
    RUNTIME.with(|r| {
        r.borrow()
            .as_ref()
            .map(|rt| rt.state.borrow().specs.clone())
            .unwrap_or_default()
    })
}

/// Load plugin `name` from `dir`: give it its globals (a sandbox allowing
/// `permissions`, or the shared ones when `trusted`), run its `plugin/*.lua`,
/// then its spec's `opts` or `config`.
pub fn load_plugin(
    name: &str,
    dir: &Path,
    permissions: &crate::plugins::Permissions,
    trusted: bool,
    dependencies: &[String],
    context: &Context,
) -> Result<Vec<Action>, String> {
    let (name, dir, permissions) = (name.to_string(), dir.to_path_buf(), permissions.clone());
    // Its own modules and its dependencies': calling another plugin's code
    // borrows that plugin's permissions, so only declared ones may be used.
    let mut reachable = vec![name.clone()];
    reachable.extend(dependencies.iter().cloned());
    run_guarded(context, move |lua, state| {
        if state.borrow().plugins.iter().any(|p| p.name == name) {
            return Ok(());
        }
        let env = if trusted {
            let api: mlua::Table = lua.globals().get("rt")?;
            let trusted: mlua::Function = api.get("_trusted")?;
            trusted.call::<mlua::Table>(name.as_str())?
        } else {
            let s = state.clone();
            let require = lua.create_function(move |lua, module: String| {
                plugin_module(lua, &s, &module, Some(&reachable))?.ok_or_else(|| {
                    mlua::Error::runtime(format!(
                        "module {module:?} not found; a plugin can require its own modules and those of the plugins its riptide-plugin.toml lists in dependencies"
                    ))
                })
            })?;
            let api: mlua::Table = lua.globals().get("rt")?;
            let sandbox: mlua::Function = api.get("_sandbox")?;
            sandbox.call::<mlua::Table>((name.as_str(), lua.to_value(&permissions)?, require))?
        };
        state.borrow_mut().plugins.push(LoadedPlugin {
            name: name.clone(),
            dir: dir.clone(),
            env: env.clone(),
            pages: (!trusted).then(|| permissions.pages.clone()),
        });
        let mut scripts: Vec<std::path::PathBuf> = std::fs::read_dir(dir.join("plugin"))
            .map(|entries| entries.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default();
        scripts.retain(|p| p.extension().is_some_and(|e| e == "lua"));
        scripts.sort();
        for script in scripts {
            let source = std::fs::read_to_string(&script).map_err(mlua::Error::external)?;
            let file = script
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            lua.load(source)
                .set_name(format!("@{name}/plugin/{file}"))
                .set_environment(env.clone())
                .exec()?;
        }
        let api: mlua::Table = lua.globals().get("rt")?;
        let ready: mlua::Function = api.get("_pack_ready")?;
        ready.call::<()>(name.as_str())
    })
}

/// A loaded plugin's module (`lua/<path>.lua` or `lua/<path>/init.lua`),
/// run once in its plugin's globals and kept.
fn plugin_module(
    lua: &Lua,
    state: &Rc<RefCell<State>>,
    module: &str,
    reachable: Option<&[String]>,
) -> mlua::Result<Option<Value>> {
    let may_use = |owner: &str| reachable.is_none_or(|names| names.iter().any(|n| n == owner));
    let cache: mlua::Table = lua.named_registry_value("rt_plugin_modules")?;
    let owners: mlua::Table =
        match lua.named_registry_value::<Option<mlua::Table>>("rt_plugin_module_owners")? {
            Some(owners) => owners,
            None => {
                let owners = lua.create_table()?;
                lua.set_named_registry_value("rt_plugin_module_owners", owners.clone())?;
                owners
            }
        };
    let cached: Value = cache.get(module)?;
    if !cached.is_nil() {
        let owner: String = owners.get::<Option<String>>(module)?.unwrap_or_default();
        return Ok(may_use(&owner).then_some(cached));
    }
    let path = module.replace('.', "/");
    if path.split('/').any(|part| part.is_empty() || part == "..") {
        return Ok(None);
    }
    let plugins = state.borrow().plugins.clone();
    for plugin in plugins.into_iter().filter(|p| may_use(&p.name)) {
        for relative in [format!("lua/{path}.lua"), format!("lua/{path}/init.lua")] {
            let Ok(source) = std::fs::read_to_string(plugin.dir.join(&relative)) else {
                continue;
            };
            let value: Value = lua
                .load(source)
                .set_name(format!("@{}/{relative}", plugin.name))
                .set_environment(plugin.env.clone())
                .call(module)?;
            let value = if value.is_nil() {
                Value::Boolean(true)
            } else {
                value
            };
            cache.set(module, value.clone())?;
            owners.set(module, plugin.name.clone())?;
            return Ok(Some(value));
        }
    }
    Ok(None)
}

/// Call an `rt.spawn` callback with the program's result, once.
pub fn spawned(
    callback: u32,
    result: &SpawnResult,
    context: &Context,
) -> Result<Vec<Action>, String> {
    let prepared = RUNTIME.with(|r| -> Option<mlua::Result<mlua::MultiValue>> {
        let runtime = r.borrow();
        let rt = runtime.as_ref()?;
        Some((|| {
            let table = rt.lua.create_table()?;
            table.set("code", result.code)?;
            table.set("stdout", result.stdout.as_str())?;
            table.set("stderr", result.stderr.as_str())?;
            table.set("error", result.error.as_deref())?;
            Ok(mlua::MultiValue::from_vec(vec![mlua::Value::Table(table)]))
        })())
    });
    let args = match prepared {
        None => return Ok(Vec::new()),
        Some(Err(e)) => return Err(e.to_string()),
        Some(Ok(args)) => args,
    };
    let key = mlua::Value::Integer(callback.into());
    let actions = invoke("_spawned", key.clone(), args, context);
    RUNTIME.with(|r| {
        if let Some(rt) = r.borrow().as_ref() {
            let api: mlua::Result<mlua::Table> = rt.lua.globals().get("rt");
            if let Ok(table) = api.and_then(|api| api.get::<mlua::Table>("_spawned")) {
                let _ = table.set(key, mlua::Value::Nil);
            }
        }
    });
    actions
}

/// Call an `rt.ui` callback with the answer (`None` when cancelled), once.
pub fn answered(id: u32, answer: Option<String>, context: &Context) -> Result<Vec<Action>, String> {
    let prepared = RUNTIME.with(|r| -> Option<mlua::Result<mlua::MultiValue>> {
        let runtime = r.borrow();
        let rt = runtime.as_ref()?;
        Some((|| {
            let value = match &answer {
                Some(text) => mlua::Value::String(rt.lua.create_string(text)?),
                None => mlua::Value::Nil,
            };
            Ok(mlua::MultiValue::from_vec(vec![value]))
        })())
    });
    let args = match prepared {
        None => return Ok(Vec::new()),
        Some(Err(e)) => return Err(e.to_string()),
        Some(Ok(args)) => args,
    };
    let key = mlua::Value::Integer(id.into());
    let actions = invoke("_answers", key.clone(), args, context);
    RUNTIME.with(|r| {
        if let Some(rt) = r.borrow().as_ref() {
            let api: mlua::Result<mlua::Table> = rt.lua.globals().get("rt");
            if let Ok(table) = api.and_then(|api| api.get::<mlua::Table>("_answers")) {
                let _ = table.set(key, mlua::Value::Nil);
            }
        }
    });
    actions
}

/// What `rt.keymap.set`'s `desc` says a key's command does, for key hints.
pub fn describe(command: &str) -> Option<String> {
    RUNTIME.with(|r| {
        r.borrow()
            .as_ref()
            .and_then(|rt| rt.state.borrow().descriptions.get(command).cloned())
    })
}

/// Completions for the arguments of command `name`, from its `complete`
/// function, as `(text, description)`. Called while the browser is busy
/// completing, so the function gets no context and can't act.
pub fn complete_command(name: &str, arglead: &str) -> Vec<(String, String)> {
    let found = RUNTIME.with(|r| -> mlua::Result<Vec<(String, String)>> {
        let runtime = r.borrow();
        let Some(rt) = runtime.as_ref() else {
            return Ok(Vec::new());
        };
        let api: mlua::Table = rt.lua.globals().get("rt")?;
        let Some(complete) = api
            .get::<mlua::Table>("_completers")?
            .get::<Option<mlua::Function>>(name)?
        else {
            return Ok(Vec::new());
        };
        let items: mlua::Table = complete.call(arglead)?;
        items
            .sequence_values::<Value>()
            .map(|item| match item? {
                Value::String(s) => Ok((s.to_str()?.to_string(), String::new())),
                Value::Table(t) => Ok((
                    t.get("name")?,
                    t.get::<Option<String>>("desc")?.unwrap_or_default(),
                )),
                _ => Err(mlua::Error::runtime(
                    "completion items are strings or { name = …, desc = … }",
                )),
            })
            .collect()
    });
    found.unwrap_or_else(|e| {
        tracing::warn!("completion for :{name}: {e}");
        Vec::new()
    })
}

/// A timer from `rt.defer`/`rt.every` ran out: call its function.
pub fn timer(id: u32, context: &Context) -> Result<Vec<Action>, String> {
    invoke(
        "_entry",
        mlua::Value::Integer(1),
        mlua::MultiValue::from_vec(vec![mlua::Value::Integer(id.into())]),
        context,
    )
}

/// Run the function bound with `rt.bind(keys, function)`.
pub fn call(callback: u32, context: &Context) -> Result<Vec<Action>, String> {
    invoke(
        "_callbacks",
        mlua::Value::Integer(callback.into()),
        mlua::MultiValue::new(),
        context,
    )
}

/// Run a command defined with `rt.command`; `args` is the rest of the line.
pub fn run_command(name: &str, args: &str, context: &Context) -> Result<Vec<Action>, String> {
    RUNTIME
        .with(|r| -> mlua::Result<(mlua::Value, mlua::MultiValue)> {
            let runtime = r.borrow();
            let rt = runtime
                .as_ref()
                .ok_or_else(|| mlua::Error::runtime("config.lua isn't loaded"))?;
            Ok((
                mlua::Value::String(rt.lua.create_string(name)?),
                mlua::MultiValue::from_vec(vec![mlua::Value::String(rt.lua.create_string(args)?)]),
            ))
        })
        .map_err(|e| e.to_string())
        .and_then(|(key, args)| invoke("_commands", key, args, context))
}

/// Call every `rt.on(event, fn)` hook with a table of `fields`.
pub fn emit(
    event: &str,
    fields: &[(&str, &str)],
    context: &Context,
) -> Result<Vec<Action>, String> {
    let prepared = RUNTIME.with(
        |r| -> Option<mlua::Result<(mlua::Value, mlua::MultiValue)>> {
            let runtime = r.borrow();
            let rt = runtime.as_ref()?;
            Some((|| {
                let payload = rt.lua.create_table()?;
                for (key, value) in fields {
                    payload.set(*key, *value)?;
                }
                Ok((
                    mlua::Value::String(rt.lua.create_string(event)?),
                    mlua::MultiValue::from_vec(vec![mlua::Value::Table(payload)]),
                ))
            })())
        },
    );
    match prepared {
        None => Ok(Vec::new()),
        Some(Err(e)) => Err(e.to_string()),
        Some(Ok((key, args))) => {
            let mut args = args.into_vec();
            args.insert(0, key);
            invoke(
                "_entry",
                mlua::Value::Integer(0),
                mlua::MultiValue::from_vec(args),
                context,
            )
        }
    }
}

/// Run a Lua config file. `settings` is the state so far, which `rt.get` reads.
/// Changes made before an error are kept, like qutebrowser's `config.py`.
pub fn run(path: &Path, paths: &Paths, settings: Settings) -> (Vec<ConfigOp>, Option<String>) {
    // No config.lua, but plugins.toml: the plugins still need the runtime.
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return (Vec::new(), Some(format!("{}: {e}", path.display()))),
    };
    let state = Rc::new(RefCell::new(State {
        ops: Vec::new(),
        settings,
        loaded: false,
        context: Context::default(),
        actions: Vec::new(),
        next_callback: 1,
        commands: Vec::new(),
        descriptions: Default::default(),
        hooked: Default::default(),
        specs: Vec::new(),
        plugins: Vec::new(),
        modules: Vec::new(),
    }));
    let lua = Lua::new();
    let result = setup(&lua, paths, state.clone())
        .map_err(|e| format!("{}: {e}", path.display()))
        .and_then(|()| {
            lua.load(&source)
                .set_name(format!("@{}", chunk_name(path, &paths.config_dir)))
                .exec()
                .map_err(|e| e.to_string())
        });
    let file_errors = add_file_plugins(&lua, &state, &paths.config_dir);
    let result = match (result, file_errors.is_empty()) {
        (Ok(()), true) => Ok(()),
        (Ok(()), false) => Err(file_errors.join("\n")),
        (Err(e), _) => Err(std::iter::once(e)
            .chain(file_errors)
            .collect::<Vec<_>>()
            .join("\n")),
    };
    let ops = {
        let mut state = state.borrow_mut();
        state.loaded = true;
        state.actions.clear();
        std::mem::take(&mut state.ops)
    };
    RUNTIME.with(|r| {
        *r.borrow_mut() = Some(Runtime {
            lua,
            state,
            config_dir: paths.config_dir.clone(),
        })
    });
    (ops, result.err().map(|e| tidy_error(&e, &paths.config_dir)))
}

/// The plugins in `plugins.toml`, through `rt.pack.add` like config.lua's,
/// except ones config.lua already added by name. Returns the errors.
fn add_file_plugins(lua: &Lua, state: &Rc<RefCell<State>>, config_dir: &Path) -> Vec<String> {
    let file = match crate::plugins::PluginsFile::load(config_dir) {
        Ok(file) => file,
        Err(e) => return vec![e],
    };
    let mut errors = Vec::new();
    for spec in file.plugins {
        let name = spec.plugin_name();
        if state.borrow().specs.iter().any(|s| s.name == name) {
            continue;
        }
        let added = (|| -> mlua::Result<()> {
            let table = lua.create_table()?;
            for (key, value) in [
                ("src", &spec.src),
                ("subdir", &spec.subdir),
                ("dir", &spec.dir),
                ("name", &spec.name),
                ("version", &spec.version),
                ("riptide", &spec.riptide),
            ] {
                if !value.is_empty() {
                    table.set(key, value.as_str())?;
                }
            }
            if let Some(opts) = &spec.opts {
                table.set("opts", lua.to_value(opts)?)?;
            }
            let api: mlua::Table = lua.globals().get("rt")?;
            let pack: mlua::Table = api.get("pack")?;
            pack.get::<mlua::Function>("add")?.call::<()>(table)
        })();
        match added {
            Ok(()) => {
                if let Some(s) = state.borrow_mut().specs.iter_mut().find(|s| s.name == name) {
                    s.added = true;
                }
            }
            Err(e) => errors.push(format!("plugins.toml: {name}: {e}")),
        }
    }
    errors
}

/// Chunk names relative to the config dir. Lua truncates long names in error
/// messages, which would hide the file name behind `...`.
fn chunk_name(path: &Path, config_dir: &Path) -> String {
    let relative = path.strip_prefix(config_dir).unwrap_or(path);
    relative.to_string_lossy().replace('\\', "/")
}

/// `require("a.b")` finds `a/b.lua` or `lua/a/b.lua` under the config dir,
/// like Neovim, and names the chunk relative to it.
fn searcher(
    lua: &Lua,
    config_dir: &Path,
    state: Rc<RefCell<State>>,
) -> mlua::Result<mlua::Function> {
    let dir = config_dir.to_path_buf();
    lua.create_function(move |lua, module: String| {
        let file = format!("{}.lua", module.replace('.', "/"));
        for candidate in [dir.join(&file), dir.join("lua").join(&file)] {
            let stamp = crate::watch::stamp(&candidate);
            if let Ok(source) = std::fs::read_to_string(&candidate) {
                state.borrow_mut().modules.push((candidate.clone(), stamp));
                let name = format!("@{}", chunk_name(&candidate, &dir));
                let loader = lua.load(source).set_name(name).into_function()?;
                return Ok(mlua::Value::Function(loader));
            }
        }
        // Then the loaded plugins' modules, run in their own globals.
        if let Some(value) = plugin_module(lua, &state, &module, None)? {
            let loader = lua.create_function(move |_, ()| Ok(value.clone()))?;
            return Ok(mlua::Value::Function(loader));
        }
        let first = module.split('.').next().unwrap_or_default();
        let pending = state.borrow().specs.iter().any(|s| s.name == first);
        let tried = if pending {
            format!(
                "\n\tplugin {first:?} loads after config.lua; set it up in rt.pack.add with opts or config"
            )
        } else {
            format!("\n\tno file '{file}' or 'lua/{file}' in the config dir or a loaded plugin")
        };
        Ok(mlua::Value::String(lua.create_string(tried)?))
    })
}

/// `~/x` as a path in the home folder.
fn expand_home(path: &str, _data_dir: &Path) -> std::path::PathBuf {
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => std::path::PathBuf::from(path),
    }
}

/// One line, `file:line: message`, with paths relative to the config dir.
/// Errors raised from Rust (bad values) only carry the location in the
/// traceback, so take the first frame from the user's files.
fn tidy_error(error: &str, config_dir: &Path) -> String {
    let dir = format!("{}{}", config_dir.display(), std::path::MAIN_SEPARATOR);
    let error = error.replace(&dir, "");
    let mut lines = error.lines();
    let first = lines.next().unwrap_or_default();
    let first = first
        .trim_start_matches("runtime error: ")
        .trim_start_matches("syntax error: ");
    if first.contains(".lua:") {
        return first.to_string();
    }
    let location = lines
        .map(str::trim)
        .filter(|l| !l.starts_with("[C]") && !l.contains("rt-prelude"))
        .find_map(|l| {
            let (location, _) = l.split_once(": ")?;
            location.contains(".lua:").then(|| location.to_string())
        });
    match location {
        Some(location) => format!("{location}: {first}"),
        None => first.to_string(),
    }
}

/// `rt._pack_spec`'s arguments: name, src, dir, version, trusted, events,
/// commands, `{ keys, mode }` pairs and the folder in the repository.
type PackSpecArgs = (
    String,
    String,
    Option<String>,
    Option<String>,
    bool,
    Vec<String>,
    Vec<String>,
    Vec<Vec<String>>,
    Option<String>,
    Option<String>,
);

fn mode_arg(mode: Option<String>) -> mlua::Result<Mode> {
    match mode {
        None => Ok(Mode::Normal),
        Some(name) => name.parse().map_err(mlua::Error::runtime),
    }
}

fn setup(lua: &Lua, paths: &Paths, state: Rc<RefCell<State>>) -> mlua::Result<()> {
    let api = lua.create_table()?;
    api.set("platform", Platform::current().name())?;
    api.set("version", env!("CARGO_PKG_VERSION"))?;
    api.set("config_dir", paths.config_dir.display().to_string())?;
    api.set("data_dir", paths.data_dir.display().to_string())?;

    let s = state.clone();
    api.set(
        "set",
        lua.create_function(
            move |lua, (name, value, pattern): (String, Value, Option<String>)| {
                let def = settings::find(&name)
                    .ok_or_else(|| mlua::Error::runtime(format!("no option {name:?}")))?;
                let json: serde_json::Value = lua.from_value(value)?;
                let value = def.from_json(&json).map_err(mlua::Error::runtime)?;
                let mut state = s.borrow_mut();
                if state.loaded {
                    // From a callback: the same as typing :set.
                    let pattern = pattern.map(|p| format!("-u {p} ")).unwrap_or_default();
                    let text = match &value {
                        settings::Value::Str(text) => text.clone(),
                        other => other.to_json().to_string(),
                    };
                    state
                        .actions
                        .push(Action::Run(format!("set {pattern}{name} {text}")));
                    return Ok(());
                }
                match pattern {
                    Some(pattern) => {
                        state
                            .settings
                            .set_for(&pattern, &name, value.clone())
                            .map_err(mlua::Error::runtime)?;
                        state.ops.push(ConfigOp::SetFor {
                            pattern,
                            name,
                            value,
                        });
                    }
                    None => {
                        let _ = state.settings.set(&name, value.clone());
                        state.ops.push(ConfigOp::Set { name, value });
                    }
                }
                Ok(())
            },
        )?,
    )?;

    let s = state.clone();
    api.set(
        "get",
        lua.create_function(move |lua, name: String| {
            let state = s.borrow();
            let value = state
                .settings
                .get(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("no option {name:?}")))?;
            lua.to_value(&value.to_json())
        })?,
    )?;

    api.set(
        "theme",
        lua.create_function(|lua, (name, spec): (String, mlua::Table)| {
            if !crate::themes::valid_name(&name) {
                return Err(mlua::Error::runtime(format!(
                    "theme {name:?}: a theme name uses only a-z, 0-9, - and _"
                )));
            }
            if rt_core::theme::THEME_CHOICES.contains(&name.as_str()) {
                return Err(mlua::Error::runtime(format!("{name} is a built-in theme")));
            }
            let table = |key: &str| -> mlua::Result<std::collections::BTreeMap<String, String>> {
                match spec.get::<Value>(key)? {
                    Value::Nil => Ok(Default::default()),
                    value => lua.from_value(value),
                }
            };
            let tokens = rt_core::theme::user_theme(&table("palette")?, &table("colors")?)
                .map_err(|e| mlua::Error::runtime(format!("theme {name}: {e}")))?;
            rt_core::theme::add_user_theme(name, tokens);
            Ok(())
        })?,
    )?;

    api.set(
        "_is_setting",
        lua.create_function(|_, name: String| Ok(settings::find(&name).is_some()))?,
    )?;

    api.set("_callbacks", lua.create_table()?)?;
    api.set("_completers", lua.create_table()?)?;
    api.set("_commands", lua.create_table()?)?;
    let events = lua.create_table()?;
    for (name, _) in EVENTS {
        events.push(*name)?;
    }
    api.set("EVENTS", events)?;
    api.set("_spawned", lua.create_table()?)?;
    api.set("_answers", lua.create_table()?)?;

    let s = state.clone();
    api.set(
        "bind",
        lua.create_function(
            move |lua,
                  (keys, command, mode, pattern): (
                String,
                Value,
                Option<String>,
                Option<String>,
            )| {
                Key::parse_sequence(&keys).map_err(|e| mlua::Error::runtime(e.to_string()))?;
                if pattern.as_deref().is_some_and(|p| p.trim().is_empty()) {
                    return Err(mlua::Error::runtime(
                        "rt.keymap.set: pattern is a URL pattern, e.g. \"*.example.com\"",
                    ));
                }
                let mode = mode_arg(mode)?;
                let command = match command {
                    Value::String(text) => text.to_str()?.to_string(),
                    Value::Function(f) => {
                        let id = {
                            let mut state = s.borrow_mut();
                            state.next_callback += 1;
                            state.next_callback - 1
                        };
                        let api: mlua::Table = lua.globals().get("rt")?;
                        api.get::<mlua::Table>("_callbacks")?.set(id, f)?;
                        format!("lua-call {id}")
                    }
                    _ => {
                        return Err(mlua::Error::runtime(
                            "rt.bind takes a command string or a function",
                        ));
                    }
                };
                let mut state = s.borrow_mut();
                if let Some(pattern) = pattern {
                    if state.loaded {
                        state.actions.push(Action::BindFor {
                            pattern,
                            mode,
                            keys,
                            command: command.clone(),
                        });
                    } else {
                        state.ops.push(ConfigOp::BindFor {
                            pattern,
                            mode,
                            keys,
                            command: command.clone(),
                        });
                    }
                } else if state.loaded {
                    // From a callback: the same as typing :bind.
                    state.actions.push(Action::Bind {
                        mode,
                        keys,
                        command: command.clone(),
                    });
                } else {
                    state.ops.push(ConfigOp::Bind {
                        mode,
                        keys,
                        command: command.clone(),
                    });
                }
                Ok(command)
            },
        )?,
    )?;

    let s = state.clone();
    api.set(
        "_hooked",
        lua.create_function(move |_, event: String| {
            s.borrow_mut().hooked.insert(event);
            Ok(())
        })?,
    )?;

    let s = state.clone();
    api.set(
        "_describe",
        lua.create_function(move |_, (command, description): (String, String)| {
            s.borrow_mut().descriptions.insert(command, description);
            Ok(())
        })?,
    )?;

    let s = state.clone();
    api.set(
        "command",
        lua.create_function(
            move |lua, (name, f, options): (String, mlua::Function, Value)| {
                // A description, or { desc = "…", complete = function(arglead) … end }.
                let (description, complete) = match options {
                    Value::Nil => (None, None),
                    Value::String(text) => (Some(text.to_str()?.to_string()), None),
                    Value::Table(t) => (
                        t.get::<Option<String>>("desc")?,
                        t.get::<Option<mlua::Function>>("complete")?,
                    ),
                    _ => {
                        return Err(mlua::Error::runtime(
                            "rt.command's third argument is a description or an options table",
                        ));
                    }
                };
                let valid = !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
                if !valid {
                    return Err(mlua::Error::runtime(format!("bad command name {name:?}")));
                }
                if rt_core::command::COMMANDS.iter().any(|c| c.name == name) {
                    return Err(mlua::Error::runtime(format!(
                        ":{name} is a built-in command"
                    )));
                }
                let api: mlua::Table = lua.globals().get("rt")?;
                api.get::<mlua::Table>("_commands")?.set(name.clone(), f)?;
                api.get::<mlua::Table>("_completers")?
                    .set(name.clone(), complete)?;
                let mut state = s.borrow_mut();
                state.commands.retain(|(n, _)| *n != name);
                state.commands.push((
                    name,
                    description.unwrap_or_else(|| "Defined in config.lua".into()),
                ));
                Ok(())
            },
        )?,
    )?;

    // rt.store: JSON files under <data>/plugin-data, one per name.
    let store_dir = paths.data_dir.join("plugin-data");
    let store_path = move |name: &str| -> mlua::Result<std::path::PathBuf> {
        let valid = !name.is_empty()
            && name.len() <= 64
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(mlua::Error::runtime(format!(
                "store name {name:?}: use letters, digits, - and _"
            )));
        }
        Ok(store_dir.join(format!("{name}.json")))
    };
    let load_path = store_path.clone();
    api.set(
        "_store_load",
        lua.create_function(move |lua, name: String| {
            let path = load_path(&name)?;
            let json: serde_json::Value = match std::fs::read_to_string(&path) {
                Ok(text) => serde_json::from_str(&text)
                    .map_err(|e| mlua::Error::runtime(format!("{}: {e}", path.display())))?,
                Err(_) => serde_json::json!({}),
            };
            lua.to_value(&json)
        })?,
    )?;
    api.set(
        "_store_save",
        lua.create_function(move |lua, (name, data): (String, Value)| {
            let path = store_path(&name)?;
            let json: serde_json::Value = lua.from_value(data)?;
            let text = serde_json::to_string_pretty(&json).map_err(mlua::Error::external)?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(mlua::Error::external)?;
            }
            // Write a temporary file and rename it, so a crash never leaves half a file.
            let partial = path.with_extension("json.part");
            std::fs::write(&partial, text).map_err(mlua::Error::external)?;
            std::fs::rename(&partial, &path).map_err(mlua::Error::external)
        })?,
    )?;

    api.set(
        "_plugin_name",
        lua.create_function(|_, src: String| Ok(crate::plugins::name_from(&src)))?,
    )?;

    let s = state.clone();
    let data_dir = paths.data_dir.clone();
    api.set(
        "_pack_spec",
        lua.create_function(
            move |_,
                  (name, src, dir, version, trusted, events, commands, keys, subdir, riptide): PackSpecArgs| {
                let bad =
                    |what: String| Err(mlua::Error::runtime(format!("plugin {name:?}: {what}")));
                if !crate::plugins::valid_name(&name) {
                    return Err(mlua::Error::runtime(format!(
                        "plugin name {name:?}: use letters, digits, - and _ (set name = \"…\")"
                    )));
                }
                if let Some(event) = events.iter().find(|e| !EVENTS.iter().any(|(n, _)| n == e)) {
                    return bad(format!("no event {event:?}"));
                }
                if let Some(command) = commands.iter().find(|c| !crate::plugins::valid_name(c)) {
                    return bad(format!("{command:?} isn't a command name"));
                }
                // A folder inside the checkout: plain names only, so it can't leave it.
                let subdir = subdir.unwrap_or_default();
                let subdir = subdir.trim_matches('/').to_string();
                if !subdir.is_empty()
                    && !subdir.split('/').all(|part| {
                        crate::plugins::valid_name(part) || (part.contains('.') && part != ".." && part != "." && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
                    })
                {
                    return bad(format!("subdir {subdir:?}: a folder in the repository, like \"plugins/name\""));
                }
                // A build of riptide, by its commit, that may load it whatever
                // its manifest's riptide requirement says.
                if let Some(commit) = &riptide
                    && !(7..=40).contains(&commit.len())
                {
                    return bad(format!(
                        "riptide = {commit:?}: a riptide build's commit, 7 to 40 hex digits, as riptide --version shows it"
                    ));
                }
                if let Some(commit) = &riptide
                    && !commit.chars().all(|c| c.is_ascii_hexdigit())
                {
                    return bad(format!(
                        "riptide = {commit:?}: a riptide build's commit, 7 to 40 hex digits, as riptide --version shows it"
                    ));
                }
                let mut parsed = Vec::new();
                for pair in keys {
                    let [keys, mode]: [String; 2] = pair
                        .try_into()
                        .map_err(|_| mlua::Error::runtime("keys: { \"<keys>\", mode = \"…\" }"))?;
                    if let Err(e) = Key::parse_sequence(&keys) {
                        return bad(format!("keys {keys:?}: {e}"));
                    }
                    parsed.push((mode_arg(Some(mode))?, keys));
                }
                let mut state = s.borrow_mut();
                if state.specs.iter().any(|spec| spec.name == name) {
                    return Err(mlua::Error::runtime(format!(
                        "plugin {name:?} is added twice"
                    )));
                }
                let dir = dir.map(|d| expand_home(&d, &data_dir));
                state.specs.push(PluginSpec {
                    name,
                    src,
                    dir,
                    version: version.unwrap_or_default(),
                    trusted,
                    events,
                    commands,
                    keys: parsed,
                    subdir,
                    riptide: riptide.map(|c| c.to_ascii_lowercase()),
                    added: false,
                });
                Ok(())
            },
        )?,
    )?;

    let s = state.clone();
    api.set(
        "_float",
        lua.create_function(move |_, (id, source, spec): (u32, String, mlua::Table)| {
            let spec = FloatSpec::from_lua(&spec)?;
            s.borrow_mut()
                .actions
                .push(Action::Float { id, source, spec });
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_page_open",
        lua.create_function(
            move |_, (source, id, path, opts): (String, u32, String, mlua::Table)| {
                let title: Option<String> = opts.get("title")?;
                let place: Option<String> = opts.get("where")?;
                let place = match place.as_deref() {
                    None | Some("tab") => PagePlace::Tab,
                    Some("panel") => {
                        let side: Option<String> = opts.get("side")?;
                        let side = side.unwrap_or_else(|| "right".into());
                        if !PANEL_SIDES.contains(&side.as_str()) {
                            return Err(mlua::Error::runtime(format!(
                                "rt.ui.page: side is one of {}",
                                PANEL_SIDES.join(", ")
                            )));
                        }
                        let size: Option<u32> = opts.get("size")?;
                        PagePlace::Panel {
                            side,
                            size: size.unwrap_or(400).clamp(80, 2000),
                        }
                    }
                    Some("float") => {
                        let width: Option<u32> = opts.get("width")?;
                        let height: Option<u32> = opts.get("height")?;
                        let over: Option<mlua::Table> = opts.get("over")?;
                        let frame: Option<String> = match &over {
                            Some(t) => t.get("frame")?,
                            None => None,
                        };
                        let over = over
                            .map(|t| -> mlua::Result<PageRect> {
                                let [x, y, width, height]: [f64; 4] = [
                                    t.get("x")?,
                                    t.get("y")?,
                                    t.get("width")?,
                                    t.get("height")?,
                                ];
                                let sane = [x, y, width, height]
                                    .iter()
                                    .all(|v| v.is_finite() && v.abs() < 1e6);
                                if !sane || width < 1.0 || height < 1.0 {
                                    return Err(mlua::Error::runtime(
                                        "rt.ui.page: over is { x, y, width, height }, in CSS pixels",
                                    ));
                                }
                                Ok(PageRect {
                                    x: x.round() as i32,
                                    y: y.round() as i32,
                                    width: width.round() as i32,
                                    height: height.round() as i32,
                                })
                            })
                            .transpose()?;
                        let offset: Option<mlua::Table> = opts.get("offset")?;
                        let offset = offset
                            .map(|t| -> mlua::Result<(i32, i32)> {
                                let (x, y): (f64, f64) = (t.get("x")?, t.get("y")?);
                                if !(x.is_finite() && y.is_finite() && x.abs() < 1e5 && y.abs() < 1e5) {
                                    return Err(mlua::Error::runtime(
                                        "rt.ui.page: offset is { x, y }, in CSS pixels",
                                    ));
                                }
                                Ok((x.round() as i32, y.round() as i32))
                            })
                            .transpose()?;
                        let position: Option<String> = opts.get("position")?;
                        let center = match position.as_deref() {
                            None | Some("top-right") => false,
                            Some("center") => true,
                            Some(other) => {
                                return Err(mlua::Error::runtime(format!(
                                    "rt.ui.page: position is \"center\" or \"top-right\", not {other:?}"
                                )));
                            }
                        };
                        let keys: Option<String> = opts.get("keys")?;
                        let all_keys = match keys.as_deref() {
                            None => false,
                            Some("all") => true,
                            Some(other) => {
                                return Err(mlua::Error::runtime(format!(
                                    "rt.ui.page: keys is \"all\" or nil, not {other:?}"
                                )));
                            }
                        };
                        PagePlace::Float {
                            size: match (width, height) {
                                (None, None) => None,
                                (w, h) => Some((
                                    w.unwrap_or(400).clamp(80, 2000),
                                    h.unwrap_or(300).clamp(40, 2000),
                                )),
                            },
                            over,
                            offset,
                            frame,
                            center,
                            all_keys,
                        }
                    }
                    Some(other) => {
                        return Err(mlua::Error::runtime(format!(
                            "rt.ui.page: where is \"tab\", \"panel\" or \"float\", not {other:?}"
                        )));
                    }
                };
                s.borrow_mut().actions.push(Action::PluginPage {
                    source,
                    id,
                    path,
                    title: title.unwrap_or_default(),
                    place,
                });
                Ok(())
            },
        )?,
    )?;
    let s = state.clone();
    api.set(
        "_keys",
        lua.create_function(move |_, keys: String| {
            Key::parse_sequence(&keys).map_err(|e| mlua::Error::runtime(e.to_string()))?;
            s.borrow_mut().actions.push(Action::Keys(keys));
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_exit",
        lua.create_function(move |_, code: i32| {
            s.borrow_mut().actions.push(Action::Exit(code));
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_page_close",
        lua.create_function(move |_, (source, id): (String, u32)| {
            s.borrow_mut()
                .actions
                .push(Action::PluginPageClose { source, id });
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_page_resize",
        lua.create_function(
            move |_, (source, id, width, height): (String, u32, f64, f64)| {
                let size = |v: f64| v.clamp(40.0, 4000.0).round() as u32;
                s.borrow_mut().actions.push(Action::PluginPageResize {
                    source,
                    id,
                    width: size(width),
                    height: size(height),
                });
                Ok(())
            },
        )?,
    )?;
    let s = state.clone();
    api.set(
        "_page_send",
        lua.create_function(
            move |_, (source, id, name, json): (String, u32, String, String)| {
                s.borrow_mut().actions.push(Action::PluginPageSend {
                    source,
                    id,
                    name,
                    json,
                });
                Ok(())
            },
        )?,
    )?;

    let s = state.clone();
    api.set(
        "_panel",
        lua.create_function(move |_, (id, source, spec): (u32, String, mlua::Table)| {
            let spec = PanelSpec::from_lua(&spec)?;
            s.borrow_mut()
                .actions
                .push(Action::Panel { id, source, spec });
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_ui_css",
        lua.create_function(move |_, (source, css): (String, String)| {
            s.borrow_mut().actions.push(Action::UiCss { source, css });
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_panel_close",
        lua.create_function(move |_, id: u32| {
            s.borrow_mut().actions.push(Action::PanelClose { id });
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_panel_focus",
        lua.create_function(move |_, id: u32| {
            s.borrow_mut().actions.push(Action::PanelFocus { id });
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_float_close",
        lua.create_function(move |_, id: u32| {
            s.borrow_mut().actions.push(Action::FloatClose { id });
            Ok(())
        })?,
    )?;

    let s = state.clone();
    api.set(
        "_timer",
        lua.create_function(move |_, (id, ms): (u32, f64)| {
            let ms = ms.clamp(0.0, f64::from(u32::MAX)) as u32;
            s.borrow_mut().actions.push(Action::Timer { id, ms });
            Ok(())
        })?,
    )?;

    api.set(
        "_matches",
        lua.create_function(|_, (pattern, url): (String, String)| {
            Ok(rt_core::url::pattern_matches(&pattern, &url))
        })?,
    )?;

    for (name, field) in [("url", 0), ("title", 1), ("mode", 2)] {
        let s = state.clone();
        api.set(
            name,
            lua.create_function(move |_, ()| {
                let state = s.borrow();
                let c = &state.context;
                Ok(match field {
                    0 => c.url.clone(),
                    1 => c.title.clone(),
                    _ => c.mode.clone(),
                })
            })?,
        )?;
    }
    let s = state.clone();
    api.set(
        "count",
        lua.create_function(move |_, ()| Ok(s.borrow().context.count))?,
    )?;

    let s = state.clone();
    api.set(
        "tabs",
        lua.create_function(move |lua, ()| {
            let list = lua.create_table()?;
            for (i, tab) in s.borrow().context.tabs.iter().enumerate() {
                let t = lua.create_table()?;
                t.set("index", i + 1)?;
                t.set("title", tab.title.clone())?;
                t.set("url", tab.url.clone())?;
                t.set("current", tab.current)?;
                t.set("pinned", tab.pinned)?;
                list.push(t)?;
            }
            Ok(list)
        })?,
    )?;

    let s = state.clone();
    api.set(
        "run",
        lua.create_function(move |_, line: String| {
            s.borrow_mut().actions.push(Action::Run(line));
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "open",
        lua.create_function(move |_, (url, target): (String, Option<String>)| {
            let target = match target.as_deref() {
                None | Some("current") => OpenTarget::Current,
                Some("tab") => OpenTarget::Tab,
                Some("tab-bg") => OpenTarget::Background,
                Some("window") => OpenTarget::Window,
                Some("private") => OpenTarget::Private,
                Some(other) => {
                    return Err(mlua::Error::runtime(format!("unknown target {other:?}")));
                }
            };
            // A javascript: URL would run script in the page.
            if url
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("javascript:")
            {
                return Err(mlua::Error::runtime(
                    "rt.open doesn't open javascript: URLs",
                ));
            }
            s.borrow_mut().actions.push(Action::Open { url, target });
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "spawn",
        lua.create_function(move |lua, (argv, second, third): (Value, Value, Value)| {
            let argv: Vec<String> = match argv {
                Value::Table(list) => list
                    .sequence_values::<String>()
                    .collect::<mlua::Result<_>>()?,
                Value::String(line) => {
                    rt_core::shell_words::split(&line.to_str()?).map_err(mlua::Error::runtime)?
                }
                _ => {
                    return Err(mlua::Error::runtime(
                        "rt.spawn takes a list of arguments or a command line",
                    ));
                }
            };
            if argv.is_empty() {
                return Err(mlua::Error::runtime("rt.spawn: nothing to run"));
            }
            // rt.spawn(argv, fn) or rt.spawn(argv, opts, fn).
            let (opts, callback) = match (second, third) {
                (Value::Function(f), _) => (None, Some(f)),
                (Value::Table(opts), Value::Function(f)) => (Some(opts), Some(f)),
                (Value::Table(opts), Value::Nil) => (Some(opts), None),
                (Value::Nil, Value::Nil) => (None, None),
                _ => return Err(mlua::Error::runtime("rt.spawn(argv, [opts], [callback])")),
            };
            let mut request = SpawnRequest {
                argv,
                ..SpawnRequest::default()
            };
            if let Some(opts) = opts {
                request.stdin = opts.get("stdin")?;
                request.cwd = opts.get("cwd")?;
                if let Some(env) = opts.get::<Option<mlua::Table>>("env")? {
                    for pair in env.pairs::<String, String>() {
                        request.env.push(pair?);
                    }
                    request.env.sort();
                }
            }
            if let Some(f) = callback {
                let id = {
                    let mut state = s.borrow_mut();
                    state.next_callback += 1;
                    state.next_callback - 1
                };
                let api: mlua::Table = lua.globals().get("rt")?;
                api.get::<mlua::Table>("_spawned")?.set(id, f)?;
                request.callback = Some(id);
            }
            s.borrow_mut().actions.push(Action::Spawn(request));
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "answer_fileselect",
        lua.create_function(move |_, (id, paths): (Value, Option<Vec<String>>)| {
            let id = match id {
                Value::Integer(n) => u64::try_from(n).ok(),
                Value::Number(n) if n >= 0.0 => Some(n as u64),
                Value::String(text) => text.to_str()?.parse().ok(),
                _ => None,
            }
            .ok_or_else(|| mlua::Error::runtime("rt.answer_fileselect needs the event's id"))?;
            s.borrow_mut()
                .actions
                .push(Action::AnswerFileselect { id, paths });
            Ok(())
        })?,
    )?;
    api.set(
        "which",
        lua.create_function(|_, program: String| {
            Ok(crate::plugins::which(&program).map(|p| p.display().to_string()))
        })?,
    )?;
    let s = state.clone();
    api.set(
        "message",
        lua.create_function(move |_, (text, level): (String, Option<String>)| {
            let level = match level.as_deref() {
                None | Some("info") => rt_core::engine::Level::Info,
                Some("warning" | "warn") => rt_core::engine::Level::Warning,
                Some("error") => rt_core::engine::Level::Error,
                Some(other) => {
                    return Err(mlua::Error::runtime(format!(
                        "unknown level {other:?}; use info, warning or error"
                    )));
                }
            };
            s.borrow_mut().actions.push(Action::Message { level, text });
            Ok(())
        })?,
    )?;

    let s = state.clone();
    api.set(
        "unbind",
        lua.create_function(move |_, (keys, mode): (String, Option<String>)| {
            Key::parse_sequence(&keys).map_err(|e| mlua::Error::runtime(e.to_string()))?;
            let mode = mode_arg(mode)?;
            let mut state = s.borrow_mut();
            if state.loaded {
                state.actions.push(Action::Unbind { mode, keys });
            } else {
                state.ops.push(ConfigOp::Unbind { mode, keys });
            }
            Ok(())
        })?,
    )?;
    // rt.ui.select/input (the prelude) ask through here; who asks is shown.
    let s = state.clone();
    api.set(
        "_ask",
        lua.create_function(
            move |lua,
                  (source, kind, prompt, data, callback): (
                Option<String>,
                String,
                String,
                Value,
                mlua::Function,
            )| {
                let ask = match (kind.as_str(), data) {
                    ("select", Value::Table(items)) => {
                        let items: Vec<String> = items
                            .sequence_values::<String>()
                            .collect::<mlua::Result<_>>()?;
                        if items.len() > rt_core::prompt::SELECT_MAX {
                            return Err(mlua::Error::runtime(format!(
                                "rt.ui.select offers at most {} items",
                                rt_core::prompt::SELECT_MAX
                            )));
                        }
                        Ask::Select(items)
                    }
                    ("input", Value::Table(opts)) => Ask::Input {
                        default: opts.get::<Option<String>>("default")?.unwrap_or_default(),
                        secret: opts.get::<Option<bool>>("secret")?.unwrap_or(false),
                    },
                    ("files", Value::Table(opts)) => {
                        let mode: String = opts.get("mode")?;
                        let mode = rt_core::fileselect::FileMode::from_name(&mode)
                            .ok_or_else(|| mlua::Error::runtime("rt.ui.pick_files: bad mode"))?;
                        let extensions: Vec<String> = opts
                            .get::<mlua::Table>("extensions")?
                            .sequence_values::<String>()
                            .map(|e| e.map(|e| e.trim_start_matches('.').to_lowercase()))
                            .collect::<mlua::Result<_>>()?;
                        Ask::Files {
                            mode,
                            dir: opts.get("dir")?,
                            extensions,
                        }
                    }
                    _ => return Err(mlua::Error::runtime("rt.ui: bad arguments")),
                };
                let id = {
                    let mut state = s.borrow_mut();
                    state.next_callback += 1;
                    state.next_callback - 1
                };
                let api: mlua::Table = lua.globals().get("rt")?;
                api.get::<mlua::Table>("_answers")?.set(id, callback)?;
                let source =
                    source.map_or_else(|| "config.lua".to_string(), |p| format!("Plugin {p}"));
                s.borrow_mut().actions.push(Action::Ask {
                    id,
                    source,
                    prompt,
                    ask,
                });
                Ok(())
            },
        )?,
    )?;
    let s = state.clone();
    api.set(
        "_read",
        lua.create_function(
            move |lua, (kind, pattern, callback): (String, String, mlua::Function)| {
                let id = {
                    let mut state = s.borrow_mut();
                    state.next_callback += 1;
                    state.next_callback - 1
                };
                let api: mlua::Table = lua.globals().get("rt")?;
                api.get::<mlua::Table>("_answers")?.set(id, callback)?;
                s.borrow_mut().actions.push(Action::Read {
                    kind,
                    pattern,
                    callback: id,
                });
                Ok(())
            },
        )?,
    )?;
    let s = state.clone();
    api.set(
        "_write",
        lua.create_function(
            move |lua, (kind, marks, callback): (String, Vec<Vec<String>>, mlua::Function)| {
                let marks = marks
                    .into_iter()
                    .map(|pair| {
                        let mut pair = pair.into_iter();
                        (
                            pair.next().unwrap_or_default(),
                            pair.next().unwrap_or_default(),
                        )
                    })
                    .collect();
                let id = {
                    let mut state = s.borrow_mut();
                    state.next_callback += 1;
                    state.next_callback - 1
                };
                let api: mlua::Table = lua.globals().get("rt")?;
                api.get::<mlua::Table>("_answers")?.set(id, callback)?;
                s.borrow_mut().actions.push(Action::Write {
                    kind,
                    marks,
                    callback: id,
                });
                Ok(())
            },
        )?,
    )?;
    let s = state.clone();
    api.set(
        "_tab_action",
        lua.create_function(move |_, (what, a, b): (String, usize, usize)| {
            let action = match what.as_str() {
                "close" => Action::CloseTab(a.saturating_sub(1)),
                _ => Action::MoveTab {
                    from: a.saturating_sub(1),
                    to: b.saturating_sub(1),
                },
            };
            s.borrow_mut().actions.push(action);
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_enter_mode",
        lua.create_function(move |_, (mode, frame): (String, Option<String>)| {
            let mode = mode
                .parse::<Mode>()
                .map_err(|e| mlua::Error::runtime(format!("rt.enter_mode: {e}")))?;
            s.borrow_mut().actions.push(Action::EnterMode(mode, frame));
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_select_tab",
        lua.create_function(move |_, index: usize| {
            s.borrow_mut()
                .actions
                .push(Action::SelectTab(index.saturating_sub(1)));
            Ok(())
        })?,
    )?;
    let s = state.clone();
    api.set(
        "_secret",
        lua.create_function(
            move |lua, (plugin, option, callback): (String, String, mlua::Function)| {
                if !crate::plugins::valid_name(&option) {
                    return Err(mlua::Error::runtime(format!(
                        "rt.secret.get: {option:?} isn't an option's name"
                    )));
                }
                let id = {
                    let mut state = s.borrow_mut();
                    state.next_callback += 1;
                    state.next_callback - 1
                };
                let api: mlua::Table = lua.globals().get("rt")?;
                api.get::<mlua::Table>("_answers")?.set(id, callback)?;
                s.borrow_mut().actions.push(Action::Secret {
                    plugin,
                    option,
                    callback: id,
                });
                Ok(())
            },
        )?,
    )?;
    // rt.page (the prelude) acts through here, as config.lua (`nil`) or a
    // plugin, whose `pages` permission goes with the request.
    let s = state.clone();
    api.set(
        "_page",
        lua.create_function(
            move |lua, (plugin, kind, arg): (Option<String>, String, Value)| {
                // Errors never echo the argument: it may be a password.
                let text = |what: &str| match &arg {
                    Value::String(t) => Ok(t.to_str()?.to_string()),
                    _ => Err(mlua::Error::runtime(format!("rt.page.{kind} takes {what}"))),
                };
                let request = match kind.as_str() {
                    "type" => PageRequest::Type(text("text")?),
                    "key" => {
                        let keys = text("keys")?;
                        Key::parse_sequence(&keys)
                            .map_err(|e| mlua::Error::runtime(e.to_string()))?;
                        PageRequest::Key(keys)
                    }
                    "fill_login" => {
                        let Value::Table(login) = &arg else {
                            return Err(mlua::Error::runtime(
                                "rt.page.fill_login takes { host, username, password, submit }",
                            ));
                        };
                        let host: Option<String> = login.get("host")?;
                        let Some(host) = host.filter(|h| !h.is_empty()) else {
                            return Err(mlua::Error::runtime(
                                "rt.page.fill_login needs the host the login is for",
                            ));
                        };
                        PageRequest::FillLogin {
                            host,
                            username: login.get("username")?,
                            password: login.get("password")?,
                            submit: login.get::<Option<bool>>("submit")?.unwrap_or(false),
                        }
                    }
                    "css" => PageRequest::Css(text("a stylesheet")?),
                    "eval" | "selection" | "hint" => {
                        let Value::Table(opts) = &arg else {
                            return Err(mlua::Error::runtime("rt.page: bad arguments"));
                        };
                        let callback: mlua::Function = opts.get("fn")?;
                        let id = {
                            let mut state = s.borrow_mut();
                            state.next_callback += 1;
                            state.next_callback - 1
                        };
                        let api: mlua::Table = lua.globals().get("rt")?;
                        api.get::<mlua::Table>("_answers")?.set(id, callback)?;
                        match kind.as_str() {
                            "eval" => PageRequest::Eval {
                                code: opts.get("code")?,
                                callback: id,
                                frame: opts.get("frame")?,
                            },
                            "hint" => PageRequest::Hint {
                                selector: opts.get("selector")?,
                                callback: id,
                            },
                            _ => PageRequest::Selection { callback: id },
                        }
                    }
                    _ => return Err(mlua::Error::runtime("rt.page: unknown action")),
                };
                let mut state = s.borrow_mut();
                let pages = match &plugin {
                    None => None,
                    Some(name) => Some(
                        state
                            .plugins
                            .iter()
                            .find(|p| &p.name == name)
                            .map_or_else(Vec::new, |p| {
                                p.pages.clone().unwrap_or_else(|| vec!["*".into()])
                            }),
                    ),
                };
                state.actions.push(Action::Page {
                    plugin,
                    pages,
                    request,
                });
                Ok(())
            },
        )?,
    )?;
    let json = lua.create_table()?;
    json.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let value: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| mlua::Error::runtime(format!("rt.json.decode: {e}")))?;
            let options = mlua::serde::SerializeOptions::new()
                .serialize_none_to_null(false)
                .serialize_unit_to_null(false);
            lua.to_value_with(&value, options)
        })?,
    )?;
    json.set(
        "encode",
        lua.create_function(|lua, value: Value| {
            let value: serde_json::Value = lua.from_value(value)?;
            serde_json::to_string(&value).map_err(mlua::Error::external)
        })?,
    )?;
    api.set("json", json)?;

    // `hb` is the old name, kept so existing configs still load.
    lua.globals().set("rt", api.clone())?;
    lua.globals().set("hb", api)?;

    // Our searcher runs right after the preload table, before package.path.
    let package: mlua::Table = lua.globals().get("package")?;
    let searchers: mlua::Table = package.get("searchers")?;
    searchers.raw_insert(2, searcher(lua, &paths.config_dir, state.clone())?)?;
    lua.set_named_registry_value("rt_plugin_modules", lua.create_table()?)?;

    lua.load(PRELUDE).set_name("=rt-prelude").exec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_records_the_program_and_calls_back_once() {
        let dir = std::env::temp_dir().join(format!("rt-lua-spawn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
rt.command("words", function()
  rt.spawn({"wc", "-w"}, { stdin = "a b c", env = { LANG = "C" } }, function(r)
    rt.message(r.stdout:match("%d+") .. " words, code " .. r.code)
  end)
end)
rt.command("fire", function() rt.spawn("notify-send 'hi there'") end)
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        let ctx = Context::default();
        let actions = run_command("words", "", &ctx).unwrap();
        let [Action::Spawn(request)] = actions.as_slice() else {
            panic!("no spawn in {actions:?}");
        };
        assert_eq!(request.argv, ["wc", "-w"]);
        assert_eq!(request.stdin.as_deref(), Some("a b c"));
        assert_eq!(request.env, [("LANG".to_string(), "C".to_string())]);
        let callback = request.callback.unwrap();
        let result = SpawnResult {
            code: Some(0),
            stdout: "3\n".into(),
            ..SpawnResult::default()
        };
        assert_eq!(
            spawned(callback, &result, &ctx).unwrap(),
            [Action::Message {
                level: rt_core::engine::Level::Info,
                text: "3 words, code 0".into()
            }]
        );
        assert!(
            spawned(callback, &result, &ctx).unwrap().is_empty(),
            "called once"
        );
        assert_eq!(
            run_command("fire", "", &ctx).unwrap(),
            [Action::Spawn(SpawnRequest {
                argv: vec!["notify-send".into(), "hi there".into()],
                ..SpawnRequest::default()
            })]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ui_css_names_who_set_it() {
        let dir = std::env::temp_dir().join(format!("rt-lua-ui-css-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for name in ["painter", "smudger"] {
            std::fs::create_dir_all(dir.join(format!("plugins/{name}/plugin"))).unwrap();
            std::fs::write(
                dir.join(format!("plugins/{name}/plugin/{name}.lua")),
                "rt.ui.css('.tab { color: red; }')",
            )
            .unwrap();
        }
        let dir_text = dir.display().to_string();
        std::fs::write(
            dir.join("config.lua"),
            format!(
                r##"
rt.pack.add({{ dir = [[{dir_text}/plugins/painter]] }})
rt.pack.add({{ dir = [[{dir_text}/plugins/smudger]] }})
rt.command("paint", function() rt.ui.css("#bar {{ color: blue; }}") end)
rt.command("unpaint", function() rt.ui.css() end)
rt.command("bad-css", function() rt.ui.css({{}}) end)
"##
            ),
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        assert_eq!(
            run(&dir.join("config.lua"), &paths, Settings::default()).1,
            None
        );
        let ctx = Context::default();
        assert_eq!(
            run_command("paint", "", &ctx).unwrap(),
            [Action::UiCss {
                source: String::new(),
                css: "#bar { color: blue; }".into()
            }]
        );
        assert_eq!(
            run_command("unpaint", "", &ctx).unwrap(),
            [Action::UiCss {
                source: String::new(),
                css: String::new()
            }]
        );
        assert!(run_command("bad-css", "", &ctx).is_err());
        // A plugin needs the ui permission: the bars show riptide's questions.
        let none = crate::plugins::Permissions::default();
        let refused = load_plugin(
            "smudger",
            &dir.join("plugins/smudger"),
            &none,
            false,
            &[],
            &ctx,
        );
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.contains("needs the ui permission")),
            "{refused:?}"
        );
        let ui = crate::plugins::Permissions {
            ui: true,
            ..Default::default()
        };
        let actions = load_plugin(
            "painter",
            &dir.join("plugins/painter"),
            &ui,
            false,
            &[],
            &ctx,
        )
        .unwrap();
        assert!(
            actions.contains(&Action::UiCss {
                source: "painter".into(),
                css: ".tab { color: red; }".into()
            }),
            "{actions:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn floats_carry_checked_text_and_their_plugins_name() {
        let dir = std::env::temp_dir().join(format!("rt-lua-floats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins/painter/plugin")).unwrap();
        std::fs::write(
            dir.join("plugins/painter/plugin/painter.lua"),
            "rt.ui.float({ lines = { 'from a plugin' } })",
        )
        .unwrap();
        let dir_text = dir.display().to_string();
        std::fs::write(
            dir.join("config.lua"),
            format!(
                r#"
rt.pack.add({{ dir = [[{dir_text}/plugins/painter]] }})
rt.command("draw", function()
  rt.ui.float({{ title = "T", lines = {{ "a\nb", {{ {{ "c", "error" }}, "d" }} }}, position = "top", keys = {{ q = function() end }} }})
end)
rt.command("bad-position", function() rt.ui.float({{ position = "left" }}) end)
rt.command("bad-highlight", function() rt.ui.float({{ lines = {{ {{ {{ "x", "<b>" }} }} }} }}) end)
rt.command("bad-key", function() rt.ui.float({{ keys = {{ ["ab"] = function() end }} }}) end)
"#
            ),
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        assert_eq!(
            run(&dir.join("config.lua"), &paths, Settings::default()).1,
            None
        );
        let ctx = Context::default();
        let actions = run_command("draw", "", &ctx).unwrap();
        let [Action::Float { source, spec, .. }] = actions.as_slice() else {
            panic!("{actions:?}");
        };
        assert_eq!(source, "");
        assert_eq!(spec.title, "T");
        assert_eq!(spec.position, "top");
        assert_eq!(spec.keys, ["q"]);
        assert_eq!(
            spec.lines,
            [
                vec![("a".to_string(), None)],
                vec![("b".to_string(), None)],
                vec![
                    ("c".to_string(), Some("error".to_string())),
                    ("d".to_string(), None)
                ],
            ]
        );
        for bad in ["bad-position", "bad-highlight", "bad-key"] {
            assert!(run_command(bad, "", &ctx).is_err(), "{bad}");
        }
        // A plugin's float says whose it is, whatever it passes.
        let none = crate::plugins::Permissions::default();
        let actions = load_plugin(
            "painter",
            &dir.join("plugins/painter"),
            &none,
            false,
            &[],
            &ctx,
        )
        .unwrap();
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::Float { source, .. } if source == "painter")),
            "{actions:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn panels_take_a_side_and_size_and_carry_their_plugins_name() {
        let dir = std::env::temp_dir().join(format!("rt-lua-panels-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins/tree/plugin")).unwrap();
        std::fs::write(
            dir.join("plugins/tree/plugin/tree.lua"),
            "rt.ui.panel({ side = 'right', lines = { 'a' } })",
        )
        .unwrap();
        let dir_text = dir.display().to_string();
        std::fs::write(
            dir.join("config.lua"),
            format!(
                r#"
rt.pack.add({{ dir = [[{dir_text}/plugins/tree]] }})
rt.command("open-panel", function()
  local p = rt.ui.panel({{ side = "bottom", size = 150, lines = {{ "x" }}, keys = {{ ["<Return>"] = function() end }} }})
  p:focus()
end)
rt.command("bad-side", function() rt.ui.panel({{ side = "top" }}) end)
"#
            ),
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        assert_eq!(
            run(&dir.join("config.lua"), &paths, Settings::default()).1,
            None
        );
        let ctx = Context::default();
        let actions = run_command("open-panel", "", &ctx).unwrap();
        let [
            Action::Panel { id, source, spec },
            Action::PanelFocus { id: focused },
        ] = actions.as_slice()
        else {
            panic!("{actions:?}");
        };
        assert_eq!((source.as_str(), id), ("", focused));
        assert_eq!((spec.side.as_str(), spec.size), ("bottom", 150));
        assert_eq!(spec.keys, ["<Return>"]);
        assert!(run_command("bad-side", "", &ctx).is_err());
        let none = crate::plugins::Permissions::default();
        let actions =
            load_plugin("tree", &dir.join("plugins/tree"), &none, false, &[], &ctx).unwrap();
        assert!(
            actions.iter().any(
                |a| matches!(a, Action::Panel { source, spec, .. } if source == "tree" && spec.side == "right" && spec.size == 300)
            ),
            "{actions:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn statusbar_widgets_draw_text_and_drop_when_they_fail() {
        let dir = std::env::temp_dir().join(format!("rt-lua-widgets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
rt.statusbar.widget("where", function() return "at " .. rt.url() end)
rt.statusbar.widget("count", function() return 3 end)
rt.statusbar.widget("bad", function() return {} end)
rt.statusbar.widget("slow", function() while true do end end)
assert(not pcall(rt.statusbar.widget, "a b", function() end))
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        assert_eq!(
            run(&dir.join("config.lua"), &paths, Settings::default()).1,
            None
        );
        let ctx = Context {
            url: "https://example.com/".into(),
            ..Context::default()
        };
        let names: Vec<String> = ["where", "count", "bad", "slow", "none"]
            .map(String::from)
            .into();
        let (texts, errors) = widget_texts(&names, &ctx);
        assert_eq!(
            texts.get("where").map(String::as_str),
            Some("at https://example.com/")
        );
        assert_eq!(texts.get("count").map(String::as_str), Some("3"));
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[1].contains("stopped after"), "{errors:?}");
        // Failed widgets are gone.
        let (texts, errors) = widget_texts(&names, &ctx);
        assert_eq!(texts.len(), 2);
        assert!(errors.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn plugins_toml_adds_plugins_with_options_unless_config_lua_has_them() {
        let dir = std::env::temp_dir().join(format!("rt-lua-plugins-toml-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::resolve(Some(&dir)).unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let config = paths.config_dir.join("config.lua");
        std::fs::write(
            paths.config_dir.join("plugins.toml"),
            "[[plugin]]\nsrc = \"https://example.com/p.git\"\nsubdir = \"pass\"\nopts = { gopass = true }\n\n[[plugin]]\ndir = \"/p/mine\"\n",
        )
        .unwrap();
        // No config.lua at all: plugins.toml still loads.
        let paths = Paths::resolve(Some(&dir)).unwrap();
        assert_eq!(run(&config, &paths, Settings::default()).1, None);
        let specs = plugin_specs();
        assert_eq!(
            specs
                .iter()
                .map(|s| (s.name.as_str(), s.added))
                .collect::<Vec<_>>(),
            [("pass", true), ("mine", true)]
        );
        // config.lua's own spec for a name wins.
        std::fs::write(
            &config,
            "rt.pack.add({ dir = '/p/elsewhere', name = 'mine' })",
        )
        .unwrap();
        assert_eq!(run(&config, &paths, Settings::default()).1, None);
        let mine = plugin_specs()
            .into_iter()
            .find(|s| s.name == "mine")
            .unwrap();
        assert!(!mine.added);
        assert_eq!(mine.dir.as_deref(), Some(Path::new("/p/elsewhere")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lazy_plugins_name_their_events_commands_and_keys() {
        let dir = std::env::temp_dir().join(format!("rt-lua-lazy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = |text: &str| {
            std::fs::write(dir.join("config.lua"), text).unwrap();
            let paths = Paths::resolve(Some(&dir)).unwrap();
            run(&dir.join("config.lua"), &paths, Settings::default()).1
        };
        let error = config(
            r#"rt.pack.add({
  { dir = "/p/eager" },
  { dir = "/p/lazy", event = "tab_opened", cmd = { "lazy-go" }, keys = { "<Space>l", { "<C-l>", mode = "insert" } } },
})"#,
        );
        assert_eq!(error, None);
        let specs = plugin_specs();
        assert!(!specs[0].is_lazy());
        assert!(specs[1].is_lazy());
        assert_eq!(specs[1].events, ["tab_opened"]);
        assert_eq!(specs[1].commands, ["lazy-go"]);
        assert_eq!(
            specs[1].keys,
            [
                (Mode::Normal, "<Space>l".to_string()),
                (Mode::Insert, "<C-l>".to_string())
            ]
        );
        let error = config(
            r#"rt.pack.add({ "https://example.com/plugins.git", subdir = "tools/tab-tools" })"#,
        );
        assert_eq!(error, None);
        let specs = plugin_specs();
        assert_eq!(
            (specs[0].name.as_str(), specs[0].subdir.as_str()),
            ("tab-tools", "tools/tab-tools")
        );
        for bad in [
            r#"rt.pack.add({ "https://example.com/p.git", subdir = "../up" })"#,
            r#"rt.pack.add({ "https://example.com/p.git", subdir = "a/../../b" })"#,
            r#"rt.pack.add({ dir = "/p/x", subdir = "y" })"#,
            r#"rt.pack.add({ dir = "/p/x", event = "nope" })"#,
            r#"rt.pack.add({ dir = "/p/x", cmd = "a b" })"#,
            r#"rt.pack.add({ dir = "/p/x", keys = { { "<Nope>" } } })"#,
        ] {
            assert!(config(bad).is_some(), "{bad}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn plugins_require_only_their_own_and_their_dependencies_modules() {
        let dir = std::env::temp_dir().join(format!("rt-lua-deps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, code) in [
            ("core", "return { hello = function() return 'core' end }"),
            ("backend", "return require('core').hello()"),
            ("stranger", "return require('core').hello()"),
        ] {
            let module = dir.join(format!("plugins/{name}/lua/{name}/init.lua"));
            std::fs::create_dir_all(module.parent().unwrap()).unwrap();
            std::fs::write(module, code).unwrap();
        }
        std::fs::write(dir.join("config.lua"), "").unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        assert_eq!(
            run(&dir.join("config.lua"), &paths, Settings::default()).1,
            None
        );
        let ctx = Context::default();
        let none = crate::plugins::Permissions::default();
        let plugin = |name: &str| dir.join("plugins").join(name);
        load_plugin("core", &plugin("core"), &none, false, &[], &ctx).unwrap();
        load_plugin(
            "backend",
            &plugin("backend"),
            &none,
            false,
            &["core".into()],
            &ctx,
        )
        .unwrap();
        load_plugin("stranger", &plugin("stranger"), &none, false, &[], &ctx).unwrap();
        let require_from = |name: &str| -> Result<String, String> {
            run_guarded(&ctx, |lua, state| {
                let env = state
                    .borrow()
                    .plugins
                    .iter()
                    .find(|p| p.name == name)
                    .unwrap()
                    .env
                    .clone();
                let require: mlua::Function = env.get("require")?;
                let value: String = require.call(name)?;
                lua.globals().set("answer", value)
            })?;
            RUNTIME.with(|r| {
                let r = r.borrow();
                let rt = r.as_ref().unwrap();
                rt.lua
                    .globals()
                    .get::<String>("answer")
                    .map_err(|e| e.to_string())
            })
        };
        assert_eq!(require_from("backend").unwrap(), "core");
        // Its module was loaded once (by backend), and stays the dependents' alone.
        let err = require_from("stranger").unwrap_err();
        assert!(err.contains("dependencies"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn health_reports_unset_options_and_the_plugins_own_checks() {
        let dir = std::env::temp_dir().join(format!("rt-lua-health-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let write = |path: &str, text: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "plugins/vault/lua/vault/init.lua",
            r#"
local M = {}
function M.setup() end
function M.health(report)
  report.ok("vault ready")
  if not rt.which("riptide-no-such-tool") then report.error("riptide-no-such-tool not found") end
  report.warn(rt.which("sh") and "sh found" or "no sh")
end
return M
"#,
        );
        write(
            "plugins/broken/lua/broken/init.lua",
            "return { health = function() error('oops') end }",
        );
        let dir_text = dir.display().to_string();
        write(
            "config.lua",
            &format!(
                r#"
rt.pack.add({{
  {{ dir = [[{dir_text}/plugins/vault]], opts = {{ database = "x" }} }},
  {{ dir = [[{dir_text}/plugins/broken]] }},
}})
"#
            ),
        );
        let paths = Paths::resolve(Some(&dir)).unwrap();
        assert_eq!(
            run(&dir.join("config.lua"), &paths, Settings::default()).1,
            None
        );
        let ctx = Context::default();
        let spawn = crate::plugins::Permissions {
            spawn: true,
            ..Default::default()
        };
        let plugin = |name: &str| dir.join("plugins").join(name);
        load_plugin("vault", &plugin("vault"), &spawn, false, &[], &ctx).unwrap();
        let pair = |level: &str, text: &str| (level.to_string(), text.to_string());
        let required = ["database".to_string(), "profile".to_string()];
        assert_eq!(
            plugin_health("vault", &required, true, &ctx),
            [
                pair("error", "option profile is required and not set"),
                pair("ok", "vault ready"),
                pair("error", "riptide-no-such-tool not found"),
                pair("warn", "sh found"),
            ]
        );
        // Not loaded yet: only the options are checked.
        assert_eq!(
            plugin_health("broken", &required, false, &ctx),
            [
                pair("error", "option database is required and not set"),
                pair("error", "option profile is required and not set"),
            ]
        );
        let none = crate::plugins::Permissions::default();
        load_plugin("broken", &plugin("broken"), &none, false, &[], &ctx).unwrap();
        let found = plugin_health("broken", &[], true, &ctx);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].1.contains("health check failed") && found[0].1.contains("oops"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn plugins_run_sandboxed_with_their_permissions() {
        let dir = std::env::temp_dir().join(format!("rt-lua-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let write = |path: &str, text: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("lua/secret.lua", "return { token = 'x' }");
        write(
            "plugins/demo/lua/demo/init.lua",
            r#"
local M = {}
function M.setup(opts)
  rt.command("demo-hello", function() rt.notify((opts.greeting or "?") .. " from demo") end)
  rt.command("demo-probe", function()
    local found = {}
    for _, k in ipairs({ "spawn", "which", "run", "set", "get" }) do if rt[k] then table.insert(found, k) end end
    if io then table.insert(found, "io") end
    if os.execute then table.insert(found, "os.execute") end
    if c then table.insert(found, "c") end
    if load("return rt and rt.run")() then table.insert(found, "load-escape") end
    if getmetatable("") then table.insert(found, "string-metatable") end
    if pcall(require, "secret") then table.insert(found, "user-module") end
    if pcall(rt.keymap.set, "normal", "zz", "spawn evil") then table.insert(found, "bind-command") end
    if pcall(rt.bind, "zz", "spawn evil") then table.insert(found, "bind-command") end
    if pcall(rt.open, "javascript:alert(1)") then table.insert(found, "javascript") end
    if rt.page then table.insert(found, "page") end
    if rt._page or rt._ask or rt._answers then table.insert(found, "private") end
    rt.open("x;;spawn evil", "tab")
    rt.keymap.set = nil
    rt.store().set("k", "v")
    rt.notify("allowed: " .. table.concat(found, ","))
  end)
end
return M
"#,
        );
        write("plugins/demo/plugin/demo.lua", "rt.notify('demo loaded')");
        write("plugins/boom/plugin/boom.lua", "error('bad plugin')");
        write(
            "plugins/free/plugin/free.lua",
            r#"
rt.notify(io and rt.run and 'trusted' or 'sandboxed')
free_global = "shared"
rt.secret.get("token", function() end)
"#,
        );
        let dir_text = dir.display().to_string();
        write(
            "config.lua",
            &format!(
                r#"
rt.pack.add({{
  {{ dir = [[{dir_text}/plugins/demo]], opts = {{ greeting = "hi" }} }},
  {{ dir = [[{dir_text}/plugins/boom]] }},
  {{ dir = [[{dir_text}/plugins/free]], trusted = true }},
}})
assert(not pcall(require, "demo"))
rt.command("still", function() rt.keymap.set("normal", "zq", "reload") end)
rt.command("seen", function() rt.notify(tostring(free_global)) end)
"#
            ),
        );
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        let specs = plugin_specs();
        assert_eq!(
            specs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["demo", "boom", "free"]
        );
        let ctx = Context::default();
        let none = crate::plugins::Permissions::default();
        let texts = |actions: Vec<Action>| -> Vec<String> {
            actions
                .into_iter()
                .filter_map(|a| match a {
                    Action::Message { text, .. } => Some(text),
                    _ => None,
                })
                .collect()
        };
        let demo = specs[0].dir.clone().unwrap();
        assert_eq!(
            texts(load_plugin("demo", &demo, &none, false, &[], &ctx).unwrap()),
            ["demo loaded"]
        );
        assert_eq!(
            texts(run_command("demo-hello", "", &ctx).unwrap()),
            ["hi from demo"]
        );
        let probe = run_command("demo-probe", "", &ctx).unwrap();
        assert_eq!(texts(probe.clone()), ["allowed: "]);
        // The URL stays a URL.
        assert!(probe.contains(&Action::Open {
            url: "x;;spawn evil".into(),
            target: OpenTarget::Tab
        }));
        assert!(paths.data_dir.join("plugin-data/demo--data.json").exists());
        // The plugin's own rt was changed, not everyone's.
        assert_eq!(
            run_command("still", "", &ctx).unwrap(),
            [Action::Bind {
                mode: Mode::Normal,
                keys: "zq".into(),
                command: "reload".into()
            }]
        );
        // The user's require finds a loaded plugin's module, the same one.
        let error = load_plugin(
            "boom",
            specs[1].dir.as_ref().unwrap(),
            &none,
            false,
            &[],
            &ctx,
        )
        .unwrap_err();
        assert!(error.starts_with("boom/plugin/boom.lua:1:"), "{error}");
        // A trusted plugin shares the globals, but its secrets are its own.
        let free = specs[2].dir.clone().unwrap();
        let loaded = load_plugin("free", &free, &none, true, &[], &ctx).unwrap();
        assert!(loaded.iter().any(|a| matches!(
            a,
            Action::Secret { plugin, option, .. } if plugin == "free" && option == "token"
        )));
        assert_eq!(texts(loaded), ["trusted"]);
        assert_eq!(texts(run_command("seen", "", &ctx).unwrap()), ["shared"]);
        // Permissions open what they name.
        let files = crate::plugins::Permissions {
            files: true,
            spawn: true,
            ..Default::default()
        };
        write(
            "plugins/granted/plugin/g.lua",
            "rt.notify(tostring(io ~= nil) .. ' ' .. tostring(rt.spawn ~= nil) .. ' ' .. tostring(rt.run ~= nil))",
        );
        assert_eq!(
            texts(
                load_plugin(
                    "granted",
                    &dir.join("plugins/granted"),
                    &files,
                    false,
                    &[],
                    &ctx
                )
                .unwrap()
            ),
            ["true true false"]
        );
        // rt.page acts as the plugin, with its pages; rt.ui names who asks.
        let pages = crate::plugins::Permissions {
            pages: vec!["*.example.com".into()],
            ..Default::default()
        };
        write(
            "plugins/filler/plugin/f.lua",
            r#"
rt.command("filler-fill", function()
  rt.page.fill_login({ host = "example.com", username = "ann", password = "hunter2" })
  if pcall(rt.page.fill_login, { password = "hunter2" }) then rt.notify("no host") end
  local ok, err = pcall(rt.page.type, { "hunter2" })
  rt.notify(tostring(ok) .. " " .. tostring(err):gsub("^.-: ", ""))
end)
rt.command("filler-ask", function()
  rt.ui.input({ prompt = "Master password", secret = true }, function(answer) rt.notify("got " .. tostring(answer)) end)
  rt.ui.select({ { n = "a" }, { n = "b" } }, { format = function(x) return x.n end }, function(item, i)
    rt.notify("picked " .. tostring(item and item.n) .. " " .. tostring(i))
  end)
end)
"#,
        );
        load_plugin(
            "filler",
            &dir.join("plugins/filler"),
            &pages,
            false,
            &[],
            &ctx,
        )
        .unwrap();
        let fill = run_command("filler-fill", "", &ctx).unwrap();
        let refused = texts(fill.clone()).join("");
        assert!(
            refused.starts_with("false rt.page.type takes text"),
            "{refused}"
        );
        assert!(
            !refused.contains("hunter2"),
            "errors don't echo what was passed"
        );
        let [
            Action::Page {
                plugin,
                pages,
                request,
            },
            ..,
        ] = fill.as_slice()
        else {
            panic!("{fill:?}");
        };
        assert_eq!(plugin.as_deref(), Some("filler"));
        assert_eq!(pages.as_deref(), Some(&["*.example.com".to_string()][..]));
        assert!(matches!(request, PageRequest::FillLogin { host, .. } if host == "example.com"));
        assert!(
            !format!("{fill:?}").contains("hunter2"),
            "secrets stay out of debug output"
        );
        let asks = run_command("filler-ask", "", &ctx).unwrap();
        let ids: Vec<u32> = asks
            .iter()
            .filter_map(|a| match a {
                Action::Ask { id, source, .. } => {
                    assert_eq!(source, "Plugin filler");
                    Some(*id)
                }
                _ => None,
            })
            .collect();
        assert!(matches!(
            &asks[0],
            Action::Ask {
                ask: Ask::Input { secret: true, .. },
                ..
            }
        ));
        assert!(
            matches!(&asks[1], Action::Ask { ask: Ask::Select(items), .. } if items == &["a", "b"])
        );
        assert_eq!(
            texts(answered(ids[0], Some("pw".into()), &ctx).unwrap()),
            ["got pw"]
        );
        assert_eq!(
            texts(answered(ids[1], Some("1".into()), &ctx).unwrap()),
            ["picked b 2"]
        );
        assert!(
            texts(answered(ids[1], Some("0".into()), &ctx).unwrap()).is_empty(),
            "answered once"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn json_round_trips_and_config_pages_act_anywhere() {
        let dir = std::env::temp_dir().join(format!("rt-lua-json-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
local v = rt.json.decode('{"a": [1, "x", null, true], "b": {"c": null}}')
assert(v.a[1] == 1 and v.a[2] == "x" and v.a[3] == nil and v.a[4] == true and v.b.c == nil)
assert(rt.json.encode({ k = "v" }) == '{"k":"v"}')
assert(not pcall(rt.json.decode, "{oops"))
rt.command("cfg-type", function() rt.page.type("hello") end)
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        assert_eq!(
            run_command("cfg-type", "", &Context::default()).unwrap(),
            [Action::Page {
                plugin: None,
                pages: None,
                request: PageRequest::Type("hello".into())
            }]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stores_keep_data_between_runs() {
        let dir = std::env::temp_dir().join(format!("rt-lua-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
local list = rt.store("reading-list")
rt.command("list-add", function(url)
  local urls = list.get("urls") or {}
  table.insert(urls, url)
  list.set("urls", urls)
  list.set("count", #urls)
end)
rt.command("list-show", function()
  rt.notify(table.concat(list.get("urls") or {}, " ") .. " (" .. tostring(list.get("count")) .. ")")
end)
rt.command("list-forget", function() list.clear() end)
assert(not pcall(rt.store, "../escape"))
"#,
        )
        .unwrap();
        let ctx = Context::default();
        let shown = |dir: &Path| {
            let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
            assert_eq!(error, None);
            match run_command("list-show", "", &ctx).unwrap().as_slice() {
                [Action::Message { text, .. }] => text.clone(),
                other => panic!("{other:?}"),
            }
        };
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        run_command("list-add", "https://a.example", &ctx).unwrap();
        run_command("list-add", "https://b.example", &ctx).unwrap();
        // A new VM, as after a restart, reads what was saved.
        assert_eq!(shown(&dir), "https://a.example https://b.example (2)");
        run_command("list-forget", "", &ctx).unwrap();
        assert_eq!(shown(&dir), " (nil)");
        assert!(
            paths
                .data_dir
                .join("plugin-data/reading-list.json")
                .exists()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keymaps_with_descriptions_and_commands_with_completion() {
        let dir = std::env::temp_dir().join(format!("rt-lua-keymap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
rt.keymap.set("normal", "<Space>h", function() rt.notify("hi") end, { desc = "Say hi" })
rt.keymap.set({ "normal", "insert" }, "<Ctrl-y>", "reload", { desc = "Reload the page" })
rt.keymap.set("normal", "gx", "tab-close")
rt.keymap.del("normal", "gx")
rt.command("greet", function(args) rt.notify("hello " .. args) end, {
  desc = "Greet someone",
  complete = function(arglead)
    local out = {}
    for _, n in ipairs({ "alice", "bob", { name = "carol", desc = "a friend" } }) do
      local name = type(n) == "table" and n.name or n
      if name:find("^" .. arglead) then table.insert(out, n) end
    end
    return out
  end,
})
rt.command("late-bind", function() rt.keymap.set("normal", "zz", "reload") end)
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (ops, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        let binds: Vec<String> = ops
            .iter()
            .filter_map(|op| match op {
                ConfigOp::Bind {
                    mode,
                    keys,
                    command,
                } => Some(format!("{mode} {keys} {command}")),
                ConfigOp::Unbind { mode, keys } => Some(format!("{mode} -{keys}")),
                _ => None,
            })
            .collect();
        assert_eq!(
            binds,
            [
                "normal <Space>h lua-call 1",
                "normal <Ctrl-y> reload",
                "insert <Ctrl-y> reload",
                "normal gx tab-close",
                "normal -gx",
            ]
        );
        assert_eq!(describe("lua-call 1").as_deref(), Some("Say hi"));
        assert_eq!(describe("reload").as_deref(), Some("Reload the page"));
        assert_eq!(describe("tab-close"), None);
        assert_eq!(
            complete_command("greet", ""),
            [
                ("alice".to_string(), String::new()),
                ("bob".to_string(), String::new()),
                ("carol".to_string(), "a friend".to_string()),
            ]
        );
        assert_eq!(
            complete_command("greet", "b"),
            [("bob".to_string(), String::new())]
        );
        assert!(complete_command("nope", "").is_empty());
        assert!(user_commands().contains(&("greet".to_string(), "Greet someone".to_string())));
        // A binding made from a callback becomes a :bind.
        assert_eq!(
            run_command("late-bind", "", &Context::default()).unwrap(),
            [Action::Bind {
                mode: Mode::Normal,
                keys: "zz".into(),
                command: "reload".into()
            }]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn timers_notify_and_runaway_callbacks() {
        use rt_core::engine::Level;
        let dir = std::env::temp_dir().join(format!("rt-lua-timers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
local ticks = 0
rt.command("later", function() rt.defer(500, function() rt.notify("later", "warning") end) end)
rt.command("tick", function()
  local t
  t = rt.every(100, function()
    ticks = ticks + 1
    rt.notify("tick " .. ticks)
    if ticks == 2 then t:stop() end
  end)
end)
rt.command("spin", function() while true do end end)
rt.command("hello", function() rt.notify("hello") end)
assert(not pcall(rt.notify, "x", "loud"))
assert(not pcall(rt.every, 1, function() end))
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        let ctx = Context::default();
        // rt.defer asks for a timer; firing it runs the function once.
        assert_eq!(
            run_command("later", "", &ctx).unwrap(),
            [Action::Timer { id: 1, ms: 500 }]
        );
        assert_eq!(
            timer(1, &ctx).unwrap(),
            [Action::Message {
                level: Level::Warning,
                text: "later".into()
            }]
        );
        assert!(timer(1, &ctx).unwrap().is_empty());
        // rt.every asks again each time, until stopped.
        assert_eq!(
            run_command("tick", "", &ctx).unwrap(),
            [Action::Timer { id: 2, ms: 100 }]
        );
        assert_eq!(
            timer(2, &ctx).unwrap(),
            [
                Action::Timer { id: 2, ms: 100 },
                Action::Message {
                    level: Level::Info,
                    text: "tick 1".into()
                }
            ]
        );
        assert_eq!(
            timer(2, &ctx).unwrap(),
            [
                Action::Timer { id: 2, ms: 100 },
                Action::Message {
                    level: Level::Info,
                    text: "tick 2".into()
                }
            ]
        );
        assert!(timer(2, &ctx).unwrap().is_empty());
        // A loop is stopped, and the next callback still runs.
        let start = std::time::Instant::now();
        let error = run_command("spin", "", &ctx).unwrap_err();
        assert!(error.contains("stopped after"), "{error}");
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(
            run_command("hello", "", &ctx).unwrap(),
            [Action::Message {
                level: Level::Info,
                text: "hello".into()
            }]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn command_before_hooks_cancel_commands_and_need_the_commands_permission() {
        let dir = std::env::temp_dir().join(format!("rt-lua-before-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
rt.on("command_before", function(e)
  if e.name == "open" and e.args:find("blocked") then
    rt.message("not " .. e.args .. " from " .. e.url)
    return true
  end
end)
-- A sandboxed plugin may only use it with the commands permission.
local without = rt._sandbox("p", {}, require)
assert(not pcall(without.rt.on, "command_before", function() end))
assert(not pcall(without.rt.on, "command", function() end))
assert(pcall(without.rt.on, "load_finished", function() end))
local with = rt._sandbox("q", { commands = true }, require)
assert(pcall(with.rt.on, "command_before", function() end))
assert(pcall(with.rt.on, "command", function() end))
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        assert!(has_hooks("command_before"));
        assert!(!has_hooks("tab_closed"));
        let ctx = Context {
            url: "https://example.com/".into(),
            ..Context::default()
        };
        let (cancelled, actions) = command_before("open", "blocked.example", &ctx).unwrap();
        assert!(cancelled);
        assert!(matches!(
            actions.as_slice(),
            [Action::Message { text, .. }] if text == "not blocked.example from https://example.com/"
        ));
        assert_eq!(
            command_before("open", "fine.example", &ctx).unwrap(),
            (false, Vec::new())
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fileselect_hooks_take_upload_fields_and_need_the_files_permission() {
        let dir = std::env::temp_dir().join(format!("rt-lua-fileselect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
rt.on("fileselect", function(e)
  if e.mode ~= "files" then return end
  rt.answer_fileselect(e.id, { e.dir .. "/a.png" })
  return true
end)
rt.command("pick", function()
  rt.ui.pick_files({ dir = "~/x", multiple = true, extensions = { ".PNG" } }, function(paths)
    rt.message(paths and table.concat(paths, ",") or "cancelled")
  end)
end)
local without = rt._sandbox("p", {}, require)
assert(not pcall(without.rt.on, "fileselect", function() end))
assert(without.rt.answer_fileselect == nil)
local with = rt._sandbox("q", { files = true }, require)
assert(pcall(with.rt.on, "fileselect", function() end))
assert(with.rt.answer_fileselect ~= nil)
assert(with.rt.ui.pick_files ~= nil and without.rt.ui.pick_files ~= nil)
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        let ctx = Context::default();
        let fields = |mode| [("mode", mode), ("dir", "/up"), ("id", "12")];
        let (taken, actions) = fileselect(&fields("files"), &ctx).unwrap();
        assert!(taken);
        assert_eq!(
            actions,
            [Action::AnswerFileselect {
                id: 12,
                paths: Some(vec!["/up/a.png".into()])
            }]
        );
        assert_eq!(
            fileselect(&fields("file"), &ctx).unwrap(),
            (false, Vec::new())
        );

        let asks = run_command("pick", "", &ctx).unwrap();
        let [Action::Ask { id, ask, .. }] = asks.as_slice() else {
            panic!("{asks:?}");
        };
        assert_eq!(
            ask,
            &Ask::Files {
                mode: rt_core::fileselect::FileMode::Multiple,
                dir: Some("~/x".into()),
                extensions: vec!["png".into()],
            }
        );
        let answer = answered(*id, Some(r#"["/a","/b"]"#.into()), &ctx).unwrap();
        assert!(matches!(answer.as_slice(), [Action::Message { text, .. }] if text == "/a,/b"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn key_hooks_keep_unbound_keys_from_the_page_and_need_the_keys_permission() {
        let dir = std::env::temp_dir().join(format!("rt-lua-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
rt.on("key", function(e)
  rt.message(e.keys .. " in " .. e.mode .. " on " .. e.url)
  return e.keys == "<Ctrl-s>"
end)
local without = rt._sandbox("p", {}, require)
assert(not pcall(without.rt.on, "key", function() end))
local with = rt._sandbox("q", { keys = true }, require)
assert(pcall(with.rt.on, "key", function() end))
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        assert!(has_hooks("key"));
        let ctx = Context {
            url: "https://example.com/".into(),
            ..Context::default()
        };
        let (kept, actions) = key_unbound("<Ctrl-s>", &ctx).unwrap();
        assert!(kept);
        assert!(matches!(
            actions.as_slice(),
            [Action::Message { text, .. }] if text == "<Ctrl-s> in normal on https://example.com/"
        ));
        assert!(!key_unbound("x", &ctx).unwrap().0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hooks_take_patterns_groups_and_once() {
        let dir = std::env::temp_dir().join(format!("rt-lua-hooks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
local g = rt.group("mine", { clear = true })
rt.on("load_finished", { pattern = "*.example.com", group = g }, function(e) rt.message("example " .. e.url) end)
rt.on("load_finished", { once = true }, function() rt.message("first load") end)
local id = rt.on("tab_closed", function() rt.message("closed") end)
rt.off(id)
rt.on("setting_changed", function(e) rt.message(e.name .. "=" .. e.value) end)
rt.command("drop-mine", function() rt.group("mine", { clear = true }) end)
assert(not pcall(rt.on, "nope", function() end))
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        let ctx = Context::default();
        let texts = |actions: Vec<Action>| -> Vec<String> {
            actions
                .into_iter()
                .filter_map(|a| match a {
                    Action::Message { text, .. } => Some(text),
                    _ => None,
                })
                .collect()
        };
        let news = [("url", "https://news.example.com/")];
        assert_eq!(
            texts(emit("load_finished", &news, &ctx).unwrap()),
            ["example https://news.example.com/", "first load"]
        );
        // `once` ran once; the pattern keeps other sites out.
        assert_eq!(
            texts(emit("load_finished", &news, &ctx).unwrap()),
            ["example https://news.example.com/"]
        );
        assert!(
            texts(emit("load_finished", &[("url", "https://other.org/")], &ctx).unwrap())
                .is_empty()
        );
        assert!(texts(emit("tab_closed", &[("url", "x")], &ctx).unwrap()).is_empty());
        assert_eq!(
            texts(
                emit(
                    "setting_changed",
                    &[("name", "zoom.default"), ("value", "125")],
                    &ctx
                )
                .unwrap()
            ),
            ["zoom.default=125"]
        );
        // Clearing the group removes its hooks.
        run_command("drop-mine", "", &ctx).unwrap();
        assert!(texts(emit("load_finished", &news, &ctx).unwrap()).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn callbacks_commands_and_hooks() {
        let dir = std::env::temp_dir().join(format!("rt-lua-runtime-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            r#"
rt.bind("<Ctrl-g>", function() rt.message("on " .. rt.url() .. " x" .. tostring(rt.count())) end)
rt.command("wiki", function(args) rt.open("https://en.wikipedia.org/wiki/" .. args, "tab") end, "Look it up")
rt.on("load_finished", function(e) if e.url:find("example") then rt.run("zoom-in") end end)
rt.command("boom", function() error("broken") end)
rt.command("dark", function() rt.set("colors.webpage.preferred_color_scheme", "dark") end)
rt.command("count-tabs", function()
  local pinned = 0
  for _, t in ipairs(rt.tabs()) do if t.pinned then pinned = pinned + 1 end end
  rt.message(#rt.tabs() .. " tabs, " .. pinned .. " pinned, current " .. rt.tabs()[2].title)
end)
"#,
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (ops, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert_eq!(error, None);
        assert_eq!(
            ops,
            [ConfigOp::Bind {
                mode: Mode::Normal,
                keys: "<Ctrl-g>".into(),
                command: "lua-call 1".into()
            }]
        );
        let ctx = Context {
            url: "https://example.com/".into(),
            count: Some(3),
            ..Context::default()
        };
        assert_eq!(
            call(1, &ctx).unwrap(),
            [Action::Message {
                level: rt_core::engine::Level::Info,
                text: "on https://example.com/ x3".into()
            }]
        );
        assert_eq!(
            run_command("wiki", "Rust", &ctx).unwrap(),
            [Action::Open {
                url: "https://en.wikipedia.org/wiki/Rust".into(),
                target: OpenTarget::Tab
            }]
        );
        assert_eq!(
            emit("load_finished", &[("url", "https://example.com/")], &ctx).unwrap(),
            [Action::Run("zoom-in".into())]
        );
        assert!(
            emit("load_finished", &[("url", "https://other.org/")], &ctx)
                .unwrap()
                .is_empty()
        );
        assert!(emit("tab_opened", &[], &ctx).unwrap().is_empty());
        assert!(
            run_command("boom", "", &ctx)
                .unwrap_err()
                .contains("config.lua:5: broken")
        );
        assert_eq!(
            run_command("dark", "", &ctx).unwrap(),
            [Action::Run(
                "set colors.webpage.preferred_color_scheme dark".into()
            )]
        );
        let tab = |title: &str, current, pinned| TabInfo {
            title: title.into(),
            url: String::new(),
            current,
            pinned,
        };
        let with_tabs = Context {
            tabs: vec![tab("a", false, true), tab("b", true, false)],
            ..Context::default()
        };
        assert_eq!(
            run_command("count-tabs", "", &with_tabs).unwrap(),
            [Action::Message {
                level: rt_core::engine::Level::Info,
                text: "2 tabs, 1 pinned, current b".into()
            }]
        );
        assert_eq!(
            user_commands()
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            ["wiki", "boom", "dark", "count-tabs"]
        );
        std::fs::write(dir.join("config.lua"), "rt.command('open', function() end)").unwrap();
        let (_, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert!(error.is_some_and(|e| e.contains("built-in")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rt_set_takes_a_url_pattern() {
        let dir = std::env::temp_dir().join(format!("rt-lua-pattern-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.lua"),
            "rt.set('content.geolocation', 'true', '*.example.com')\nrt.set('hints.chars', 'ab', 'x.org')\n",
        )
        .unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (ops, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert!(ops.contains(&ConfigOp::SetFor {
            pattern: "*.example.com".into(),
            name: "content.geolocation".into(),
            value: rt_core::settings::Value::Str("true".into()),
        }));
        assert!(error.is_some_and(|e| e.contains("can't be set per site")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn hb_is_kept_as_the_old_name() {
        let dir = std::env::temp_dir().join(format!("rt-lua-alias-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.lua"), "hb.set('hints.chars', 'qwer')\n").unwrap();
        let paths = Paths::resolve(Some(&dir)).unwrap();
        let (ops, error) = run(&dir.join("config.lua"), &paths, Settings::default());
        assert!(error.is_none(), "{error:?}");
        assert!(ops.contains(&ConfigOp::Set {
            name: "hints.chars".into(),
            value: rt_core::settings::Value::Str("qwer".into()),
        }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use rt_core::settings::Value as SettingValue;

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rt-lua-{name}-{}", std::process::id()));
            std::fs::create_dir_all(dir.join("lua")).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rt_theme_defines_a_theme_that_ui_theme_accepts() {
        let ops = run_lua(
            "rt-lua-theme",
            r##"
rt.theme("lua-ink", {
  palette = {
    base = "#0a0c0f", surface = "#181616", fg = "#c5c9c5", accent = "#8ba4b0",
    yellow = "#c4b28a", red = "#c4746e", green = "#8a9a7b", blue = "#658594",
  },
  colors = { ["statusbar.insert.bg"] = "#123456" },
})
c.ui.theme = "lua-ink"
"##,
            &[],
        )
        .unwrap();
        assert!(ops.contains(&ConfigOp::Set {
            name: "ui.theme".into(),
            value: settings::Value::Str("lua-ink".into()),
        }));
        let tokens = rt_core::theme::theme("lua-ink").unwrap();
        assert_eq!(tokens["statusbar-insert-bg"], "#123456");
        let error = run_lua(
            "rt-lua-theme-bad",
            r##"rt.theme("half", { palette = { base = "#000000" } })"##,
            &[],
        )
        .unwrap_err();
        assert!(error.contains("palette.surface is missing"), "{error}");
        let error = run_lua(
            "rt-lua-theme-nord",
            r#"rt.theme("nord", { palette = {} })"#,
            &[],
        )
        .unwrap_err();
        assert!(error.contains("built-in"), "{error}");
    }

    fn run_lua(name: &str, code: &str, extra: &[(&str, &str)]) -> Result<Vec<ConfigOp>, String> {
        let (ops, error) = run_lua_partial(name, code, extra);
        match error {
            Some(e) => Err(e),
            None => Ok(ops),
        }
    }

    fn run_lua_partial(
        name: &str,
        code: &str,
        extra: &[(&str, &str)],
    ) -> (Vec<ConfigOp>, Option<String>) {
        let dir = TempDir::new(name);
        for (file, text) in extra {
            std::fs::write(dir.0.join(file), text).unwrap();
        }
        let path = dir.0.join("config.lua");
        std::fs::write(&path, code).unwrap();
        let paths = Paths {
            config_dir: dir.0.clone(),
            data_dir: dir.0.join("data"),
        };
        run(&path, &paths, Settings::default())
    }

    #[test]
    fn proxy_set_get_bind() {
        let ops = run_lua(
            "basic",
            r#"
            c.hints.chars = "qwer"
            assert(c.hints.chars == "qwer")
            assert(c.messages.timeout == 3000)
            c.url.start_pages = { "about:blank" }
            rt.bind("<Ctrl-x>", "quit")
            rt.unbind("d", "normal")
            rt.bind("<Ctrl-e>", "mode-leave", "insert")
            assert(rt.platform == "linux" or rt.platform == "macos" or rt.platform == "windows")
            "#,
            &[],
        )
        .unwrap();
        assert_eq!(
            ops[0],
            ConfigOp::Set {
                name: "hints.chars".into(),
                value: SettingValue::Str("qwer".into())
            }
        );
        assert_eq!(
            ops[1],
            ConfigOp::Set {
                name: "url.start_pages".into(),
                value: SettingValue::List(vec!["about:blank".into()])
            }
        );
        assert_eq!(ops.len(), 5);
        assert!(ops.contains(&ConfigOp::Bind {
            mode: Mode::Insert,
            keys: "<Ctrl-e>".into(),
            command: "mode-leave".into()
        }));
    }

    #[test]
    fn errors_name_the_file_and_line() {
        let err = run_lua(
            "err",
            "c.hints.uppercase = true\nc.hints.chars = 'x'\n",
            &[],
        )
        .unwrap_err();
        assert_eq!(
            err,
            "config.lua:2: hints.chars: needs at least two distinct characters"
        );
        let err = run_lua("raise", "\nerror('boom')", &[]).unwrap_err();
        assert_eq!(err, "config.lua:2: boom");
        let err = run_lua("syntax", "c.hints.chars = ", &[]).unwrap_err();
        assert!(err.starts_with("config.lua:1:"), "{err}");
        let err = run_lua(
            "nested",
            "require('bad')",
            &[("lua/bad.lua", "c.hints.chars = 42")],
        )
        .unwrap_err();
        assert_eq!(err, "lua/bad.lua:1: hints.chars: expected a string, got 42");
        let err = run_lua("unknown", "c.nope.thing = 1", &[]).unwrap_err();
        assert!(err.contains("no option \"nope.thing\""), "{err}");
        let err = run_lua("mode", "rt.bind('x', 'quit', 'sideways')", &[]).unwrap_err();
        assert!(err.contains("unknown mode"), "{err}");
    }

    #[test]
    fn changes_before_an_error_are_kept() {
        let (ops, error) = run_lua_partial(
            "partial",
            "c.hints.uppercase = true\nerror('boom')\nc.hints.chars = 'qw'",
            &[],
        );
        assert_eq!(ops.len(), 1);
        assert!(error.unwrap().contains("boom"));
    }

    #[test]
    fn require_loads_from_config_dir() {
        let ops = run_lua(
            "require",
            "require('work')",
            &[("lua/work.lua", "c.tabs.last_close = 'blank'")],
        )
        .unwrap();
        assert_eq!(
            ops,
            vec![ConfigOp::Set {
                name: "tabs.last_close".into(),
                value: SettingValue::Str("blank".into())
            }]
        );
    }
}
