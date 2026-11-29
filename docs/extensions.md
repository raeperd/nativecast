# Writing extensions

An extension is a Lua 5.4 file in `~/.nativecast/extensions/`: either `<name>.lua`, or a folder `<name>/` with `init.lua`. The launcher loads it at start and reloads it when a file in it changes, so you can save and type right away. The status bar shows `Loaded <name>` or the first line of the error.

The file returns a table:

```lua
return {
  -- Optional. `stock 삼성` runs only this extension, with query `삼성`.
  -- Other searches run every extension, keyword or not.
  keyword = "stock",

  -- Called on every keystroke with the query. Returns a list of results.
  search = function(query, ctx)
    return {
      {
        title = "삼성전자",           -- required
        subtitle = "005930 · 코스피", -- optional
        url = "https://...",          -- Enter opens this URL
        copy = "005930",              -- or Enter copies this text (the title when neither is set)
        icon = "icon.svg",            -- optional image file (PNG, JPEG, SVG), relative to this file's folder
      },
    }
  end,

  -- Optional. Rewrites the query for every extension; return nil to keep it.
  query = function(query)
    if query == "삼전" then return "삼성전자" end
  end,
}
```

An empty query reaches no extension; the empty window lists often-opened applications instead.

## The `nativecast` global

| Call | Result |
| --- | --- |
| `nativecast.http.get(url)` | `body, status`. HTTP and HTTPS. Raises an error when the request fails. |
| `nativecast.json.decode(text)` | A Lua value. JSON `null` becomes a light userdata null, not `nil`, so arrays keep their length. |
| `nativecast.url.encode(text)` | `text` percent-encoded for a URL query, such as `%EC%82%BC` for `삼`. |
| `nativecast.sleep(ms)` | `true` after `ms`, or `false` as soon as the search is cancelled. |

The Lua standard library is all there, including `io` and `os`. In a folder extension, `require("lib.util")` loads `<folder>/lib/util.lua`.

## Cancellation and limits

Only the latest search counts. When the user types again:

- `ctx.cancelled()` turns `true`, and `nativecast.sleep` returns `false`.
- Lua code that keeps running, such as a loop, is stopped.
- A `nativecast.http.get` already in flight finishes, then raises an error.
- Results from the old search are dropped, and errors from it are not shown.

Loading the file, a search, and a `query` hook may each run for 5 seconds. After that the call stops with `timed out after 5s` in the status bar.

Each extension runs on its own thread with its own Lua state. A slow or broken extension does not hold up the others or the window, and results show up as each extension answers.
