# nativecast

An open-source macOS launcher. Press a global shortcut, type, and installed extensions return results to one list.

An extension is a Lua file dropped into a folder. The launcher loads it while running and reloads it on save, so you can ask an AI agent to write one and use it right away.

Nothing is usable yet. The launcher is one Rust process: the UI is built with [GPUI](https://gpui.rs), and extensions run in embedded Lua 5.4.

## Running

Needs macOS on Apple silicon, Rust, and the Xcode command line tools.

```sh
scripts/test-e2e.sh       # real app + real extension files
scripts/package.sh        # dist/nativecast.app and dist/nativecast.dmg
open dist/nativecast.app  # NC appears in the menu bar
```

Press Control+Option+Space or use the menu bar item, type part of an application name, and press Enter to open it. The app in front stays in front while the launcher is open, and gets the keyboard back when it closes. Applications come from `/Applications`, `/System/Applications`, and `~/Applications`. Better name matches come first, and applications you open often move up; the counts are kept in `~/.nativecast/usage.json`. The window opens on an empty search that lists the applications you opened most.

## Extensions

An extension is `~/.nativecast/extensions/<name>.lua`, or a folder with `init.lua`. It returns a table:

```lua
return {
  keyword = "stock",                         -- optional: `stock 삼성` runs only this extension
  query = function(q) end,                   -- optional: return a new query for every extension
  search = function(q, ctx)                  -- returns results; ctx.cancelled() turns true on the next keystroke
    return { { title = "...", subtitle = "...", url = "...", copy = "...", icon = "icon.svg" } }
  end,
}
```

Enter opens `url`, or copies `copy`, or the title. `icon` is an image file relative to the extension. Extensions can call `nativecast.http.get(url)` (returns body and status), `nativecast.json.decode`, `nativecast.url.encode`, and `nativecast.sleep(ms)` (false when cancelled). Loading, a search, and a query hook each get 5 seconds. See `examples/extensions/stock`: copy the folder to `~/.nativecast/extensions/` and type `stock 삼성`.

`scripts/verify-hotkey-focus.sh` covers the checks the test suite cannot reach: the real shortcut and Korean IME typing. Run it on an unlocked screen.
