# plugin-host

Plugins people add, behind core's `Plugin` trait. A plugin is a folder with a `plugin.json`, a `main.lua`, and usually a shader or two and a `card.slint` when its card is more than a list of controls. [docs/development/writing-plugins.md](../../../docs/development/writing-plugins.md) is the guide for plugin authors and [docs/development/plugin-wasm.md](../../../docs/development/plugin-wasm.md) shows how a WASM runtime fits the same boundary later.

| File | What's in it |
|---|---|
| `guest.rs` | The runtime-neutral boundary: `Guest`, `HostCalls`, `HOST_API`, `HOOKS` and `GuestPlugin`, which turns any guest into a core `Plugin` |
| `lua.rs` | The Lua 5.4 runtime, one sandboxed state per plugin |
| `package.rs`, `manifest.rs` | Finding plugins, `plugin.json`, fingerprints, installing from a `.zip`, removing |
| `switches.rs` | The `plugins` section of the settings file (`off`, `noticed`, `added`, `on`, the update switches) |
| `updates.rs`, `updater.rs` | Checking a plugin's GitHub releases and auto-update |
| `i18n.rs`, `texts.rs` | A plugin's own `locale/<lang>.po`, and `plugin-texts` for keeping them up to date |
| `load.rs` | Package to running plugin, and the `factory` the binary hands the shell as `Services::plugins` |
| `testing.rs` | `PluginTest`, `check()` behind `check-plugin`, and `validate_shader` |

The examples in `example-plugins/` are tested end to end in `tests/lua.rs`. `tests/plugin_api.txt` freezes what plugins are allowed to use (run with `UPDATE_PLUGIN_API=1` after adding something you meant to add).

## Writing a shader effect (for Phase 2 effect work)

Every effect that changes pixels (Fun pack, chroma key, Desk mode's warp, the scopes' tints) becomes a `FrameStep::Shader`. The contract is in [`core/src/shader.rs`](../core/src/shader.rs) and it's the same whether the effect is a built-in Rust plugin or a Lua plugin someone adds. Media's executor runs it on the GPU with no plugin code involved per frame.

The shortest path to a working effect:

1. **Write the shader.** One function, `fn effect(uv: vec2<f32>) -> vec4<f32>`, returning the colour at `uv` (0..1, top left is `(0, 0)`). `sample(uv)` reads the picture so far, `frame.size`, `frame.time` and `frame.number` are there for effects that depend on size or move, and settings go in `struct Params { ... }` read as `params.x`. Colours are the camera's own gamma-encoded 0..1 values and the alpha you return is dropped. Look at `example-plugins/black_and_white/shaders/grey.wgsl`.
2. **Hand it over from the plugin.** In a built-in plugin, include the file and return it from `frame_step()`:
   ```rust
   fn frame_step(&mut self) -> Option<FrameStep> {
       self.on.then(|| FrameStep::Shader(ShaderStep {
           wgsl: include_str!("mirror.wgsl").into(),
           uniforms: json!({"amount": self.amount}),
           textures: Vec::new(),
       }))
   }
   ```
   Call `host.refresh_frame_step()` whenever a setting changes and the shell requests the step again. `PluginInfo::frame_stage` sets where the step runs (`effects` by default, `background` for chroma key, `geometry` for warps, `overlay` for things drawn on top). A Lua plugin returns `{ shader = "mirror.wgsl", uniforms = { amount = 0.5 } }` from `plugin.frame_step()` instead.
3. **Check that it compiles** in a unit test, without a GPU: `telescope_plugin_host::testing::validate_shader(&step, "mirror.wgsl")` assembles it the way media will and validates it with naga, with errors pointing at the shader's own lines. For a Lua plugin `cargo run -p telescope-plugin-host --bin check-plugin -- path/to/plugin` does that and more.
4. **Try it on real frames.** `Media::pipeline()` gives a `FramePipeline`. `set_steps(vec![StagedStep { owner, stage, step }])` and then `process(frame, &ctx)` runs your step on a real I420 frame on the GPU, which is how the example turning a coloured frame grey was checked. Only the binary is allowed to depend on media, which puts a test like that where both are available (the `app` crate, or media's own tests with the WGSL inlined).

Common mistakes:

- Params fields can be `f32`, `i32`, `u32`, `vec2/3/4<f32>` and `mat4x4<f32>`. A missing uniform is 0, a bool arrives as 0 or 1, a vector as a JSON array and a matrix as 16 numbers column by column. `pack_uniforms` rejects any other type.
- Don't declare `@group`/`@binding` yourself. Extra pictures (a LUT, a logo, a mask) go in `ShaderStep::textures` as `(name, Frame)` and arrive as `var <name>: texture_2d<f32>` in list order. Read them with `sample_texture(<name>, uv)`.
- `person_mask(uv)` gives how sure the vision service is that a person is at `uv` (0..1) and `has_person_mask()` reports whether there's a mask at all (`person_mask` is 0 everywhere while there isn't). Calling either is all it takes. A mask is only worked out for a shader that does and it's uploaded only when it changes. The mask belongs to the picture as it reaches your step. A mask shader that isn't first on the card sends the picture down once for the model. `core::shader` has the contract.
- `previous(uv)` gives what your shader drew for the stream's last frame and `has_previous()` reports whether there is one (there isn't for the first frame, after the picture's size changed or when the last frame is more than 250 ms older). Averaging each pixel with `previous` is how a step denoises over time. Calling either is all it takes. A copy is only stored for a shader that does. Write a little noise into what you return, or an 8-bit copy rounds a slow change away. `core::shader` has the contract.
- A shader that needs pictures worked out first (a shrunk copy, a sum over a window) defines `fn pass_0(at: vec2<i32>) -> vec4<f32>` (`-> f32` for one exact number or `-> telescope_soft` for a vec4 in half floats), then `pass_1` and so on, up to 8. Each runs before `effect()` into a picture of its own, at the size the uniform `pass_sizes` gives it or the frame's size, `at` being the pixel it makes. An entry in `pass_sizes` is `[w, h]`, a single number for a picture that many times smaller than the frame or `0` to skip a pass that isn't needed right now, which then reads as black. Later passes and `effect()` read pass k with `passed_k(at)` (edges repeat) and its size with `passed_size_k()`. `passed_smooth_k(uv)` reads it blended between its pixels with `uv` as 0..1, except for an f32 pass. A vec4 pass is stored in 8 bits a channel. Use `telescope_soft` for a blur or anything else where 8 bits would show steps. An f32 one is stored exactly (its bits packed into 8-bit RGBA so every card can draw it). Desk mode's cleanup is built this way. `core::shader` has the contract.
- Colour changes that only map colours to colours (grades, LUTs) belong in the colour pipeline through `host.set_colour_stage()`, not in a shader. They get baked into one LUT per stream with every other plugin's.
- Lua plugins can't hand over textures yet (frames aren't plain data that belong in a script). An effect that needs a LUT or a mask image is a built-in for now.
- A step that fails to compile is logged once and frames pass through untouched. Check the log or run `validate_shader` first if an effect seems to do nothing.
