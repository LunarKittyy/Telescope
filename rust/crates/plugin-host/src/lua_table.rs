//! table.insert, remove, move, concat, unpack and sort for plugins, written so the time limit can stop them.
//!
//! Lua's own versions loop in C, where the deadline hook never runs, and a length from a metatable or a range given to move can make that loop
//! very long. Here anything over MANY steps runs as Lua code, which the hook covers. Short work on plain tables goes to Lua's own functions.
//! Results and error texts are the ones Lua 5.4 gives (tests/lua.rs compares both).

use crate::lua_pattern::guarded;
use mlua::{Function, Lua, Table};

/// Answers (true, results...) or raises. Each function runs inside the C function `guarded` makes, so level 3 of error() is the code that called it.
const SOURCE: &str = r##"
local MANY, MOST_RESULTS = 1000, 1000000
local insert, remove, move, concat, unpack, sort = table.insert, table.remove, table.move, table.concat, table.unpack, table.sort
local pcall, error, type, select, getmetatable = pcall, error, type, select, getmetatable
local tointeger, ult, maxinteger = math.tointeger, math.ult, math.maxinteger
local format, gsub = string.format, string.gsub

local function plain(t) return getmetatable(t) == nil end

-- What pcall gave for one of Lua's own functions: its results, or its error with the line and name it would have had
local function native(name, ok, ...)
  if ok then return true, ... end
  local why = ...
  if type(why) ~= "string" or why == "not enough memory" then error(why, 0) end
  error((gsub(why, "'%?'", "'" .. name .. "'", 1)), 3)
end

local function not_a_table(name, arg, ...)
  local what = select("#", ...) < arg and "no value" or type((select(arg, ...)))
  error(format("bad argument #%d to '%s' (table expected, got %s)", arg, name, what), 3)
end

local function length(t)
  return tointeger(#t) or error("object length is not an integer", 4)
end

local functions = {}

function functions.insert(...)
  local t, at, value = ...
  local given = select("#", ...)
  if type(t) ~= "table" then return not_a_table("insert", 1, ...) end
  if given == 2 and plain(t) then
    insert(t, at)
    return true
  end
  local e = length(t) + 1
  if given == 2 then
    t[e] = at
    return true
  end
  if given ~= 3 then error("wrong number of arguments to 'insert'", 3) end
  at = tointeger(at)
  if not at then return native("insert", pcall(insert, {}, (select(2, ...)), value)) end
  if not ult(at - 1, e) then error("bad argument #2 to 'insert' (position out of bounds)", 3) end
  if e - at <= MANY and plain(t) then
    insert(t, at, value)
    return true
  end
  while e > at do
    t[e] = t[e - 1]
    e = e - 1
  end
  t[at] = value
  return true
end

function functions.remove(...)
  local t, given = ...
  if type(t) ~= "table" then return not_a_table("remove", 1, ...) end
  local size = length(t)
  local at = size
  if given ~= nil then
    at = tointeger(given)
    if not at then return native("remove", pcall(remove, {}, given)) end
  end
  if at ~= size and ult(size, at - 1) then error("bad argument #2 to 'remove' (position out of bounds)", 3) end
  if size - at <= MANY and plain(t) then return true, remove(t, at) end
  local value = t[at]
  while at < size do
    t[at] = t[at + 1]
    at = at + 1
  end
  t[at] = nil
  return true, value
end

function functions.move(...)
  local from, first, last, to, other = ...
  local f, e, t = tointeger(first), tointeger(last), tointeger(to)
  if not (f and e and t) then return native("move", pcall(move, ...)) end
  if type(from) ~= "table" then return not_a_table("move", 1, ...) end
  if other ~= nil and type(other) ~= "table" then return not_a_table("move", 5, ...) end
  local target = other == nil and from or other
  if e < f then return true, target end
  if f <= 0 and e >= maxinteger + f then error("bad argument #3 to 'move' (too many elements to move)", 3) end
  local n = e - f + 1
  if t > maxinteger - n + 1 then error("bad argument #4 to 'move' (destination wrap around)", 3) end
  if n <= MANY and plain(from) and plain(target) then return true, move(from, f, e, t, target) end
  if t > e or t <= f or (other ~= nil and from ~= target) then
    for i = 0, n - 1 do target[t + i] = from[f + i] end
  else
    for i = n - 1, 0, -1 do target[t + i] = from[f + i] end
  end
  return true, target
end

function functions.concat(...)
  local t, sep, first, last = ...
  if type(t) ~= "table" then return not_a_table("concat", 1, ...) end
  local i = first == nil and 1 or tointeger(first)
  local j = last
  if last ~= nil then j = tointeger(last) end
  local kind = type(sep)
  if not i or (last ~= nil and not j) or not (sep == nil or kind == "string" or kind == "number") then
    return native("concat", pcall(concat, {}, sep, first, last))
  end
  if last == nil then j = length(t) end
  -- Bounded even when j - i wraps around, since a plain table has a nil at the end of what it holds
  if j - i <= MANY and plain(t) then return native("concat", pcall(concat, t, sep, i, j)) end
  -- Joined a piece at a time, so the values already joined can be freed
  local whole, pieces, piece, size = {}, 0, {}, 0
  while i <= j do
    local value = t[i]
    kind = type(value)
    if kind ~= "string" and kind ~= "number" then error(format("invalid value (%s) at index %d in table for 'concat'", kind, i), 3) end
    size = size + 1
    piece[size] = value
    if size == MANY then
      pieces = pieces + 1
      whole[pieces] = concat(piece, sep)
      piece, size = {}, 0
    end
    if i == j then break end
    i = i + 1
  end
  if size > 0 then whole[pieces + 1] = concat(piece, sep) end
  return true, concat(whole, sep)
end

function functions.unpack(...)
  local t, first, last = ...
  if type(t) ~= "table" then return not_a_table("unpack", 1, ...) end
  local i = first == nil and 1 or tointeger(first)
  local j = last
  if last ~= nil then j = tointeger(last) end
  if not i or (last ~= nil and not j) then return native("unpack", pcall(unpack, {}, first, last)) end
  if last == nil then j = length(t) end
  if i > j then return true end
  local more = j - i
  if more < 0 or more >= MOST_RESULTS then error("too many results to unpack", 3) end
  if plain(t) then return true, unpack(t, i, j) end
  local copy = {}
  for k = 0, more do copy[k + 1] = t[i + k] end
  return true, unpack(copy, 1, more + 1)
end

function functions.sort(...)
  local t, by = ...
  if type(t) ~= "table" then return not_a_table("sort", 1, ...) end
  local n = length(t)
  if n < 2 then return true end
  if by ~= nil and type(by) ~= "function" then return native("sort", pcall(sort, { 1, 2 }, by)) end
  local less = by
  if n > MANY or not plain(t) then
    -- A comparison made by Lua code is where the time limit gets its turn
    less = by and function(a, b) return (by(a, b)) end or function(a, b) return a < b end
  end
  local ok, why = pcall(sort, t, less)
  if ok then return true end
  if why == "invalid order function for sorting" or why == "bad argument #1 to '?' (array too big)" then return native("sort", false, why) end
  -- Lua's own comparison names no line
  if by == nil and type(why) == "string" then why = gsub(why, "^telescope:%d+: ", "") end
  error(why, 0)
end

return functions
"##;

/// Puts these in place of Lua's own in the state's table library.
pub fn install(lua: &Lua) -> mlua::Result<()> {
    let table: Table = lua.globals().get("table")?;
    let functions: Table = lua.load(SOURCE).set_name("=telescope").call(())?;
    for pair in functions.pairs::<String, Function>() {
        let (name, function) = pair?;
        table.set(name, guarded(lua, function)?)?;
    }
    Ok(())
}
