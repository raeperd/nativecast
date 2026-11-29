-- Copy this folder to ~/.nativecast/extensions/. Try `stock 삼성`, or `삼전` through the query hook.
return {
  keyword = "stock",

  query = function(query)
    if query == "삼전" then
      return "삼성전자"
    end
  end,

  search = function(query)
    local body = nativecast.http.get("https://ac.stock.naver.com/ac?target=stock&q=" .. nativecast.url.encode(query))
    local results = {}
    for _, item in ipairs(nativecast.json.decode(body).items) do
      results[#results + 1] = {
        title = item.name,
        subtitle = item.code .. " · " .. item.typeName,
        url = "https://m.stock.naver.com" .. item.url,
        icon = "icon.svg",
      }
    end
    return results
  end,
}
