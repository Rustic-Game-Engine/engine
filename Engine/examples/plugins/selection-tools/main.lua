return {
  activate = function(ctx)
    return "Ready in " .. ctx.project
  end,
  commands = {
    ["Lift selection"] = function(ctx)
      local id = ctx.selected
      if not id then return "Select an entity first" end
      local item = ctx.get(id)
      ctx.update(id, {x = item.x, y = item.y + 1, z = item.z})
      return "Lifted " .. (item.name or id)
    end
  }
}
