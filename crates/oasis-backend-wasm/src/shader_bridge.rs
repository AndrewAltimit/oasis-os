//! Shader wallpapers for the WASM backend.
//!
//! The wallpaper is shaded on the GPU where the browser offers a hardware
//! WebGL2 context: the GLSL twin of each kernel runs on a small canvas of
//! its own, which is then drawn onto the page canvas like any image.
//! Everywhere else (no WebGL2, a software GL, a lost context) the CPU
//! kernels of `oasis-shader` shade a third of the resolution, as on every
//! other backend.

use wasm_bindgen::prelude::*;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ImageData};

use oasis_shader::software::{ShaderCells, SoftwareShaderRenderer};
use oasis_shader::{BuiltinShader, ShaderParams};

use crate::renderer::{WasmBackend, make_canvas};

/// Shade at most this often (seconds), the cadence of the desktop shell: the
/// wallpapers drift too slowly for more frames to show. A little under 1/30
/// so that every second 60 Hz frame qualifies in spite of rounding.
const SHADE_INTERVAL: f32 = 1.0 / 30.0 - 0.004;

#[wasm_bindgen(inline_js = r#"
const VERTEX = `#version 300 es
precision highp float;
const vec2 pos[3] = vec2[3](vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
void main() { gl_Position = vec4(pos[gl_VertexID], 0.0, 1.0); }`;

export class OasisShaderGl {
  // Throws when there is no WebGL2, or only a slow one.
  constructor(width, height) {
    this.canvas = document.createElement("canvas");
    this.canvas.width = width;
    this.canvas.height = height;
    const gl = this.canvas.getContext("webgl2", {
      alpha: false, antialias: false, depth: false, stencil: false,
      preserveDrawingBuffer: true, powerPreference: "low-power",
      failIfMajorPerformanceCaveat: true,
    });
    if (!gl) throw new Error("no hardware WebGL2");
    this.gl = gl;
    gl.bindVertexArray(gl.createVertexArray());
  }
  compile(type, source) {
    const gl = this.gl, s = gl.createShader(type);
    gl.shaderSource(s, source);
    gl.compileShader(s);
    return s;
  }
  // Use `fragment` from now on; `names[i]` is a float uniform when
  // `values[i]` is a number, else a vec4. Throws if it does not compile.
  use(fragment, names, values) {
    const gl = this.gl, p = gl.createProgram();
    const parts = [
      this.compile(gl.VERTEX_SHADER, VERTEX), this.compile(gl.FRAGMENT_SHADER, fragment),
    ];
    parts.forEach((s) => gl.attachShader(p, s));
    gl.linkProgram(p);
    const ok = gl.getProgramParameter(p, gl.LINK_STATUS);
    const log = ok ? "" : gl.getShaderInfoLog(parts[1]) || gl.getProgramInfoLog(p);
    parts.forEach((s) => gl.deleteShader(s));
    if (!ok) { gl.deleteProgram(p); throw new Error("shader: " + log); }
    if (this.program) gl.deleteProgram(this.program);
    this.program = p;
    gl.useProgram(p);
    names.forEach((n, i) => {
      const at = gl.getUniformLocation(p, n), v = values[i];
      if (typeof v === "number") gl.uniform1f(at, v); else gl.uniform4fv(at, v);
    });
    gl.uniform2f(gl.getUniformLocation(p, "u_resolution"), this.canvas.width, this.canvas.height);
    this.time = gl.getUniformLocation(p, "u_time");
  }
  // False once the context is lost.
  draw(time) {
    const gl = this.gl;
    if (gl.isContextLost()) return false;
    gl.uniform1f(this.time, time);
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    return true;
  }
}
"#)]
extern "C" {
    type OasisShaderGl;
    #[wasm_bindgen(constructor, catch)]
    fn new(width: u32, height: u32) -> Result<OasisShaderGl, JsValue>;
    #[wasm_bindgen(method, getter)]
    fn canvas(this: &OasisShaderGl) -> HtmlCanvasElement;
    #[wasm_bindgen(method, catch, js_name = "use")]
    fn use_program(
        this: &OasisShaderGl,
        fragment: &str,
        names: js_sys::Array,
        values: js_sys::Array,
    ) -> Result<(), JsValue>;
    #[wasm_bindgen(method)]
    fn draw(this: &OasisShaderGl, time: f32) -> bool;
}

/// Where the picture comes from.
enum Shading {
    Gpu(OasisShaderGl),
    Cpu {
        renderer: SoftwareShaderRenderer,
        /// The last picture, one pixel per cell; drawing it enlarges it.
        cells: Option<Cells>,
    },
}

struct Cells {
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    /// Virtual pixels per cell.
    side: u32,
}

/// Shader rendering state for the WASM backend.
pub struct WasmShaderBridge {
    /// `None` until the first frame of a skin with a shader wallpaper: most
    /// have none, and a page may hold only so many GL contexts.
    shading: Option<Shading>,
    width: u32,
    height: u32,
    /// What the GPU program was built for.
    current: Option<(String, ShaderParams)>,
    last_shade: f32,
}

impl WasmShaderBridge {
    /// A bridge for a screen of `width` x `height` virtual pixels.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            shading: None,
            width,
            height,
            current: None,
            last_shade: f32::NEG_INFINITY,
        }
    }

    fn cpu(&self) -> Shading {
        Shading::Cpu {
            renderer: SoftwareShaderRenderer::new(self.width, self.height),
            cells: None,
        }
    }

    /// Whether a frame drawn at `time` (seconds) would differ from the last.
    pub fn would_shade(&self, time: f32) -> bool {
        time < self.last_shade || time - self.last_shade >= SHADE_INTERVAL
    }

    /// Fill the screen with the shader, shading a new picture if it is time.
    pub fn render_frame(
        &mut self,
        shader_name: &str,
        time: f32,
        params: &ShaderParams,
        backend: &mut WasmBackend,
    ) {
        let changed = self
            .current
            .as_ref()
            .is_none_or(|(n, p)| n != shader_name || p != params);
        if changed {
            self.current = Some((shader_name.to_string(), params.clone()));
            self.last_shade = f32::NEG_INFINITY;
        }
        let shading = match self.shading.take() {
            Some(s) => s,
            None => match OasisShaderGl::new(self.width, self.height) {
                Ok(gl) => Shading::Gpu(gl),
                Err(_) => self.cpu(),
            },
        };
        let shading = match shading {
            Shading::Gpu(gl) if changed => match use_shader(&gl, shader_name, params) {
                Ok(()) => Shading::Gpu(gl),
                Err(e) => {
                    log::warn!("GPU wallpaper unavailable, shading on the CPU: {e:?}");
                    self.cpu()
                },
            },
            s => s,
        };
        let due = self.would_shade(time);
        if due {
            self.last_shade = time;
        }
        let mut shading = match shading {
            Shading::Gpu(gl) if due && !gl.draw(oasis_shader::wrap_time(time)) => {
                // The browser took the context away.
                self.cpu()
            },
            s => s,
        };
        let screen = (f64::from(self.width), f64::from(self.height));
        match &mut shading {
            Shading::Gpu(gl) => backend.draw_screen_image(&gl.canvas(), screen),
            Shading::Cpu { renderer, cells } => {
                if due || cells.is_none() {
                    put_cells(cells, renderer.render_cells(shader_name, time, params));
                }
                if let Some(c) = cells {
                    let size = |n: u32| f64::from(n * c.side);
                    let size = (size(c.canvas.width()), size(c.canvas.height()));
                    backend.draw_screen_image(&c.canvas, size);
                }
            },
        }
        self.shading = Some(shading);
    }
}

/// Copy a shaded frame to `cells`, creating the canvas on first use.
fn put_cells(cells: &mut Option<Cells>, shaded: ShaderCells<'_>) {
    let (w, h) = (shaded.width, shaded.height);
    if cells.is_none()
        && let Ok((canvas, ctx)) = make_canvas(w, h)
    {
        *cells = Some(Cells {
            canvas,
            ctx,
            side: shaded.cell,
        });
    }
    let rgba = wasm_bindgen::Clamped(shaded.rgba);
    if let (Some(c), Ok(data)) = (
        cells,
        ImageData::new_with_u8_clamped_array_and_sh(rgba, w, h),
    ) {
        let _ = c.ctx.put_image_data(&data, 0.0, 0.0);
    }
}

/// Switch the GPU to built-in shader `name` (unknown names are the default
/// one, as on the CPU).
fn use_shader(gl: &OasisShaderGl, name: &str, params: &ShaderParams) -> Result<(), JsValue> {
    let shader = BuiltinShader::from_name(name).unwrap_or(BuiltinShader::Balatro);
    let (names, values) = (js_sys::Array::new(), js_sys::Array::new());
    for slot in 0..shader.default_colors().len() {
        names.push(&JsValue::from(format!("u_color{}", slot + 1)));
        let rgba = shader.color(params, slot);
        values.push(&js_sys::Float32Array::from(&rgba[..]));
    }
    for (key, _) in shader.float_params() {
        names.push(&JsValue::from(format!("u_{key}")));
        values.push(&JsValue::from(shader.float(params, key)));
    }
    gl.use_program(shader.glsl(), names, values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_60_hz_page_shades_every_second_frame() {
        let mut b = WasmShaderBridge::new(480, 272);
        assert!(b.would_shade(0.0), "the first frame");
        let mut time = 0.0f32;
        let mut shaded = 0;
        for _ in 0..600 {
            if b.would_shade(time) {
                b.last_shade = time;
                shaded += 1;
            }
            time += 1.0 / 60.0;
        }
        assert!((295..=305).contains(&shaded), "{shaded} shades in 10 s");
        // A clock that jumps back does not freeze the wallpaper.
        assert!(b.would_shade(1.0));
    }
}
