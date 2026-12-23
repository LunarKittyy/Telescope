-- Black and white: an example plugin. docs/development/writing-plugins.md walks through it.

local plugin = {}

function plugin.controls()
  return {
    title = tr("Black and white"),
    icon = "colour",
    controls = {
      { key = "on", switch = tr("Black and white picture"), header = true },
      { key = "strength", slider = tr("Strength"), icon = "strength", default = 100, unit = " %", needs = "on" },
    },
  }
end

function plugin.frame_step(values)
  if not values.on then
    return nil
  end
  return { shader = "shaders/grey.wgsl", uniforms = { strength = values.strength / 100 } }
end

return plugin
