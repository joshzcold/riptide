# Plugins

Plugins add commands, key bindings, hooks and more, written in Lua like `config.lua`. They work like Neovim's: a plugin is a folder with `lua/<name>/init.lua`, and you set it up from `config.lua`.

## Adding a plugin

The quickest way is the Plugins tab (`:plugins`): **Browse** lists the plugins in [riptide-plugins](https://github.com/joshzcold/riptide-plugins) (or the repository `plugins.catalog` names) with what each asks for, and **Add** installs one. You can also paste a git URL and the folder in it, or run `:pack-add <url> [folder]`. Plugins added this way are kept in `plugins.toml` in the config folder, which riptide writes for you:

```toml
# plugins.toml
[[plugin]]
src = "https://github.com/joshzcold/riptide-plugins"
subdir = "keepassxc"
opts = { database = "~/Passwords.kdbx" }  # options, which you can add by hand
```

**Remove** on the tab takes such a plugin out of `plugins.toml` again. For more control, add plugins in `config.lua` instead; if both name the same plugin, `config.lua`'s wins:

```lua
-- config.lua
rt.pack.add({
  "https://github.com/someone/riptide-tab-tools",
  { "https://github.com/someone/reading-list", version = "v1.2", opts = { folder = "~/Reading" } },
  { dir = "~/code/my-plugin", config = function() require("my-plugin").setup() end },
})
```

A spec is a git URL, or a table:

| Key | |
|---|---|
| `"url"` or `src` | Where to clone it from. riptide installs it into `<data>/pack/<name>` the first time, in the background. |
| `version` | A tag, branch or commit to install; by default the newest commit. |
| `subdir` | The plugin's folder in a repository of several, e.g. `subdir = "passwords"`; its name is the folder's by default. |
| `dir` | A folder on your computer instead (`~/` works), for writing your own. |
| `name` | Its name, which `require` uses; by default the URL's or folder's last part, without a `riptide-` prefix or a `.nvim`-style suffix. |
| `opts` | Passed to `require(name).setup(opts)` once it loads. |
| `config` | A function run once it loads, instead of `opts`. |
| `trusted = true` | Skip the sandbox and give it everything, as Neovim does: it shares `config.lua`'s globals. Its `rt.secret`, pages, floats and questions are still its own. Only for code you vouch for. |
| `event`, `cmd`, `keys` | Load it only when needed; see below. |

Plugins load after `config.lua` has run, so set them up with `opts` or `config` rather than calling `require` straight away.

## Loading when needed

A plugin with `event`, `cmd` or `keys` loads only once you need it, which keeps startup quick:

```lua
rt.pack.add({
  { "https://github.com/someone/reading-list", cmd = { "read-later", "reading-list" }, opts = {} },
  { dir = "~/code/tab-tools", keys = { "<Space>t", { "<C-t>", mode = "insert" } }, opts = {} },
  { dir = "~/code/history-sync", event = "window_closed", opts = {} },
})
```

| Key | Loads it |
|---|---|
| `cmd` | when you run one of these commands; it then runs with your arguments |
| `keys` | when you press one of these keys (normal mode unless a `mode` is given); the keys are pressed again for the plugin's own binding |
| `event` | before the first of these events' hooks run, so the plugin's hooks see it too |

Its permissions are still asked for at startup, so a key or command never stops to ask. The Plugins tab lists what each one waits for, and **Load now** or `:pack-load <name>` loads it straight away.

## Versions and the lockfile

`rt-pack-lock.json` in the config folder pins each plugin from git to the commit installed, along with the permissions you approved, so a plugin never changes on its own and the same config gives the same plugins on every computer. Keep it with your dotfiles: on another computer, riptide installs exactly the pinned commits, and if the lockfile moves a plugin to another commit, riptide checks that one out at the next start, or straight away with `:pack-restore`. Plugins from one repository share a checkout, so they're always on the same commit and update together. Git runs without asking for passwords, so a private repository fails with a message instead of waiting.

| Command | Plugins tab | Does |
|---|---|---|
| `:pack-check [name]` | **Check all**, **Check for updates** | fetches and lists each plugin's new commits in the [updates menu](#the-updates-menu); nothing changes yet |
| | **Update**, **Update all** | moves to the commits a check listed, the ones you read |
| `:pack-update [name]` | | fetches and moves straight to the newest commits, and lists them in the updates menu |
| `:pack-sync` | **Sync** | cleans, updates everything and installs what's missing |
| `:pack-restore` | **Restore** | puts every plugin back on its commit in `rt-pack-lock.json` |
| `:pack-clean` | **Clean** | deletes checkouts and lockfile entries of plugins no longer in `config.lua` |

Every update is recorded in `rt-pack-lock.json` and reloads your config once; if a new version asks for more permissions, you're asked about those first.

### The updates menu

`:pack-check` and `:pack-update` open a menu over the page, and `:pack` opens it without fetching, with what the last check (yours or the daily one) found. It shows each repository's progress, then its new commits, newest first. Commits marked as breaking changes in the [Conventional Commits](https://www.conventionalcommits.org/) style (`feat!: …`, or `BREAKING CHANGE` in the message) are highlighted. To review before updating, run `:pack-check`, read the commits, then press `u` on a plugin or `U` for all of them. The menu stays open while your config reloads.

| Key | Does |
|---|---|
| `j`, `k` (or the arrow keys) | moves between plugins |
| `Enter` | hides or shows a plugin's commits |
| `u` | updates the plugin under the cursor to the commits listed |
| `U` | updates every plugin with new commits |
| `C` | checks every plugin again |
| `o` | opens the changes in a new tab (on GitHub, GitLab and Codeberg; otherwise the repository's page) |
| `q`, `Escape` | closes the menu |

Every `plugins.check_interval` days (1 by default; 0 turns it off), riptide checks in the background a few seconds after it starts and says which plugins have updates, such as "Plugin updates for pass, passwords; review them with :pack". It mentions each update once, so a plugin you leave as it is doesn't come up again until it has newer commits, and the check changes nothing.

## The plugins page

`:plugins` opens the Plugins tab of `:settings`: each plugin with where it comes from, the commit it's on, whether it loaded (and the error if it didn't), the permissions you approved and the keys it bound (with each one's `desc`, and its mode if not normal), with the buttons above.

To review here instead of in the [updates menu](#the-updates-menu), press **Check all**, read each plugin's new commits on the page, then press **Update** on one or **Update all**. **Check health** (or `:pack-health [name]`) lists on each plugin's card what could keep it from working: git missing for a plugin from git, a required option or secret not set, permissions you haven't approved, a load error, and the plugin's own checks. The status bar names the plugins with problems. **Revoke** forgets the permissions you approved, so the plugin asks again. **Remove** deletes a plugin's lockfile entry and its checkout, unless another plugin uses it; take it out of `config.lua` too, or it's installed again at the next start.

## Permissions

Plugins run in a sandbox. Without asking, a plugin can react to events, bind keys to its functions, add commands, use timers, show messages, ask you questions (`rt.ui`, which names the plugin asking), open URLs and keep its own data (`rt.store`, which other plugins can't read). Anything more is a permission it lists in its `riptide-plugin.toml`, and the first time it loads, riptide shows them and asks you:

| Permission | Lets it |
|---|---|
| `spawn` | run programs on your computer (`rt.spawn`), and look for them (`rt.which`) |
| `files` | read and write your files (Lua's `io` and `os`), and answer upload fields (the `fileselect` event, `rt.answer_fileselect`) |
| `commands` | run any riptide command (`rt.run`), bind keys to command lines, and see or cancel the commands you run (the `command` and `command_before` events); this includes running programs |
| `settings` | read and change your settings (`rt.get`, `rt.set`, `c`) |
| `clipboard` | read and write the clipboard |
| `keys` | hear the keys you press that aren't bound to anything (the `key` event), and keep them from the page |
| `history` | read your history, bookmarks and quickmarks (`rt.history`, `rt.bookmarks`, `rt.quickmarks`) |
| `marks` | change your bookmarks and quickmarks (`rt.set_bookmarks`, `rt.set_quickmarks`); the files as they were are kept with `.prev` added to their names |
| `ui` | style riptide's own bars, questions, floats and panels (`rt.ui.css`); the status bar shows riptide's questions, such as a site asking for your camera, so its CSS could disguise one |
| `network = ["host", …]` | connect to these hosts; `localhost` or `127.0.0.1` lets its pages reach programs on your computer, on any port and over plain `http://` and `ws://` |
| `pages = ["*.example.com", …]` | type and fill logins into pages on these sites (`rt.page`); `["*"]` is every site |
| `frames = ["host", …]` | show these sites inside its own pages |

Your answer is kept in `rt-pack-lock.json` in the config folder, so it's asked once; a new version that asks for more asks again, for the new permissions only. Saying no leaves the plugin unloaded. To be asked again, press **Revoke** on `:plugins`, or delete its entry in `rt-pack-lock.json`.

In the sandbox, `load` only runs text in the plugin's own globals, `require` only finds the plugin's own modules and those of the plugins it lists in `dependencies` (not your config's, nor other plugins'), and a plugin's changes to its `rt` table don't affect anyone else. Every callback, a plugin's included, is stopped after 2 seconds.

## Writing a plugin

```
reading-list/
├── riptide-plugin.toml     what it is and what it needs
├── lua/reading-list/
│   └── init.lua            require("reading-list")
└── plugin/
    └── reading-list.lua    runs when it loads (optional)
```

```toml
# riptide-plugin.toml
name = "reading-list"
description = "Save pages to read later"
[permissions]
spawn = true
```

```lua
-- lua/reading-list/init.lua
local M = {}
function M.setup(opts)
  local list = rt.store()
  rt.keymap.set("normal", "<Space>r", function()
    local urls = list.get("urls") or {}
    table.insert(urls, rt.url())
    list.set("urls", urls)
    rt.notify("Saved for later")
  end, { desc = "Read later" })
end
return M
```

### Options

A plugin lists its options in `riptide-plugin.toml`, and the Plugins tab shows a form for them; for a plugin added there, **Save options** keeps them in `plugins.toml` and reloads it, so `setup(opts)` gets them. For one from `config.lua`, the tab shows them and they go in `rt.pack.add`'s `opts`.

```toml
[[option]]
name = "database"
type = "path"          # string (the default), path, number, bool, choice or secret
description = "Your .kdbx file"
required = true

[[option]]
name = "remember"
type = "number"
default = 0            # shown in the form; the plugin applies it when unset

[[option]]
name = "password"
type = "secret"
description = "The database password, so it doesn't ask"
```

A riptide older than the plugin ignores keys it doesn't know, such as `[[option]]` before 0.4, with a warning in its log; it still refuses a permission it doesn't know.

A `secret` option is never written to a file: the form saves it in your OS keyring (the macOS Keychain, Windows' Credential Manager, or the Secret Service, such as GNOME Keyring or KWallet, on Linux), and the plugin reads it when it needs it, with `rt.secret.get("password", function(value, err) … end)`. A plugin can read only its own secret options, and only the ones its manifest declares. The Plugins tab shows whether a secret is set, never its value; **Clear** takes it out of the keyring.

On Linux without a keyring service, a saved secret goes to the kernel keyring instead, which keeps it until the computer restarts (or until it can't keep it there, then until riptide quits); the message says which. After a restart the plugin asks again, as it does for a secret that was never set. To keep secrets across restarts, run a Secret Service:

- **KeePassXC** can be one: in its settings, under Secret Service Integration, turn it on.
- **GNOME Keyring** works outside GNOME too, for example in a window manager's startup script: `eval $(gnome-keyring-daemon --start --components=secrets)`.
- **KWallet** on KDE.

### Health

A plugin's module can have a `health(report)` function, which `:pack-health` runs once the plugin has loaded, to say whether what it needs is there. `report.ok(text)`, `report.warn(text)` and `report.error(text)` each add a line to the plugin's card:

```lua
-- lua/reading-list/init.lua
function M.health(report)
  if rt.which("pandoc") then
    report.ok("pandoc found")
  else
    report.error("pandoc isn't installed; reading-list needs it to save pages as text")
  end
end
```

Riptide checks the options the manifest marks `required` itself, so `health` only needs to cover the rest. It runs like any callback, so keep it quick: it has 2 seconds, and anything else it does, such as `rt.notify`, is ignored.

### Riptide versions

A plugin that uses something newer than the riptide you have names the versions it works with, as a [semver requirement](https://docs.rs/semver/latest/semver/struct.VersionReq.html):

```toml
riptide = ">=0.4"
```

An older riptide doesn't load it. `:plugins` shows why ("needs riptide >=0.4, and this is 0.3.0; update riptide"), and Browse shows it but won't add it. Use `>=`, since a bare `"0.4"` means 0.4.x only. riptide 0.3 and older don't know this key and refuse the whole manifest, so the plugin doesn't load there either.

A build from `main` keeps the last release's version until the next release, though it may already have what a plugin needs. To load the plugin on it anyway, name the build by its commit, as `riptide --version` shows it, in the plugin's spec, or the same key in `plugins.toml`:

```lua
rt.pack.add({ "https://github.com/joshzcold/riptide-plugins", subdir = "telescope", riptide = "517d039" })
```

It counts on that build only: `:plugins` notes that the plugin loaded anyway, and once you run another build, the plugin's own requirement applies again, with a message saying the commit names another build.

### Dependencies

A plugin that builds on another lists it in `riptide-plugin.toml`:

```toml
dependencies = ["passwords"]
```

It loads once its dependencies have, and may `require` their modules; their functions run with their own permissions, not the dependent's. You don't have to add a dependency yourself: riptide installs it from the same repository (the folder beside it, for one from `subdir`) or from the folder beside a `dir` plugin, and asks for its permissions as usual. Add it to `rt.pack.add` only to pass it options. A plugin whose dependency is refused or fails doesn't load, and `:plugins` says why.

### Pages

A plugin can ship HTML in a `pages/` folder and open it in a tab with `rt.ui.page({ path, on_message })`. Its pages are served as `riptide://<name>.plugin/…`, each plugin its own origin, and they talk to the plugin, and only to it, with messages:

```lua
-- plugin/reading-list.lua
rt.command("reading-list", function()
  rt.ui.page({
    path = "index.html",
    on_message = function(name, data, page)
      if name == "ready" then page:send("urls", rt.store().get("urls") or {}) end
    end,
  })
end)
```

```js
// pages/app.js, loaded with <script src="app.js"> from pages/index.html
addEventListener("rtmessage", (e) => {
  if (e.detail.name === "urls") render(e.detail.data);
});
rt.send("ready", JSON.stringify({}));
```

`where = "panel"` docks the page beside the page area instead, with `side` (`left`, `right` or `bottom`) and `size` in pixels: a sidebar that shows a web app in an iframe, say. Clicking a field in it types there, as in a tab, and `:panel-focus` moves the keyboard to it and back. `page:close()` closes it.

`where = "float"` shows the page in a box over the page, as an extension's popup: a password picker or a quick note, say. The bar above it names the plugin (and the page's `title`), so it can't pass for riptide's own. It takes the keyboard while open, is sized to its content unless you give `width` and `height` in pixels, and can be dragged by its bar. One float page shows at a time; Escape, its ✕, switching tabs or `page:close()` closes it.

```lua
rt.ui.page({ path = "pick.html", where = "float", title = "Pick a login", width = 420, height = 320 })
```

`over` places a float over part of the current page instead, such as a text field, in the CSS pixels `getBoundingClientRect` gives, with its bar just above. It follows the page as it scrolls, and waits out of sight while that part is scrolled away. Dragging its bar moves it; `on_move(x, y)` tells the plugin where to, as an `offset` from `over`'s place in CSS pixels, which the plugin can pass back next time. `page:resize(width, height)` resizes a float, e.g. from a grip the page draws. For a field inside an iframe, `rt.page.eval(code, fn, { frame = "focused" })` runs in the frame with the focus and hands `fn` that frame's id as its third argument; pass it back as `frame` to later calls, and in `over`, to place the float over the field in the page. `keys = "all"` hands it every key, riptide's bindings and Escape included, as an editor needs; Shift-Escape closes it, and the bar says so. The keyboard stays with the tab, so the page gets each key as a `keydown` event, not typed text, until you click into it: handle `keydown` rather than relying on an `<input>`.

```lua
rt.ui.page({ where = "float", over = { x = 8, y = 93, width = 583, height = 240 }, keys = "all" })
```

Pages run only their own files: inline scripts, other sites' scripts and `eval` are blocked. Audio and video play from the plugin's own files or from `blob:` URLs the page makes, e.g. from bytes the plugin sends it. They may show other sites in iframes only over https and only for the hosts the `frames` permission lists, and connect to only the hosts `network` lists. A plugin's pages are served once it has loaded.

### Testing

`riptide --plugin-test DIR` runs the plugin in `DIR` in a throwaway profile, with the permissions its manifest asks for already approved, and runs its `test/*_spec.lua` files. It prints [TAP](https://testanything.org/) and exits with 1 if a test failed, so it works in CI under `xvfb-run`:

```lua
-- test/reading_list_spec.lua
describe("reading-list", function()
  it("saves the page", function()
    keys("<Space>r")
    wait_until(function() return last_message() end)
    assert.matches("^Saved", last_message())
  end)
end)
```

| In a spec | |
|---|---|
| `describe(name, fn)`, `it(name, fn)`, `before_each(fn)` | group and name tests |
| `assert(v)`, `assert.equals(expected, actual)`, `assert.same` (deep), `assert.truthy`, `assert.falsy`, `assert.matches(pattern, s)`, `assert.has_error(fn, pattern)` | checks |
| `keys("<Space>r")`, `run("open x")` | press riptide keys or run a command |
| `wait(ms)`, `wait_until(fn, timeout)`, `wait_for(event, { pattern, timeout })` | let the browser work; `wait_for` returns the event |
| `messages()`, `last_message()`, `clear_messages()` | what `rt.notify` showed, the plugin's included |
| `page("login.html")` | the address of a file in the plugin's `test/` folder, served as an ordinary web page (`http://plugin-test.localhost/…`) |
| `plugin_test.dir` | the plugin's folder, e.g. for `opts.command = plugin_test.dir .. "/test/bin/fake-tool"` |

Secret options are kept in memory for the run, never in your keyring. Each test gets 10 seconds. `test/config.lua`, if there is one, replaces the default `rt.pack.add({ dir = DIR, opts = {} })`, to pass other options. [riptide-plugin-template](https://github.com/joshzcold/riptide-plugin-template) is a plugin to start from, with a spec and a GitHub workflow that runs it, and [riptide-plugins](https://github.com/joshzcold/riptide-plugins) collects plugins, each installed with `subdir`.

`:help <name>` shows a plugin's description, permissions and its `doc/<name>.md` (or `README.md`), as text.

The [Lua page](lua.md) describes the API, and `:help rt.ui.float` (any `rt.` function) shows one function; errors name the plugin's file and line, e.g. `reading-list/lua/reading-list/init.lua:7: …`.
