//! Desktop GL context probe for the R1 gate and the M5 video seam.
//!
//! GDK4 exposes no `get_proc_address`, so the GL entry points are loaded through
//! `eglGetProcAddress` (or `glXGetProcAddress` on an X11 session) with `dlopen`/`dlsym` as a
//! fallback. This is the shim PLAN.md section 3.4 requires for the libmpv render API.
//!
//! The probe only clears its framebuffer. Image display uses the GSK snapshot path in
//! `canvas.rs`; a GLArea framebuffer is sized with the integer surface scale factor and is
//! resampled at fractional scale, so it cannot carry the 1:1 image path.

use std::ffi::CString;
use std::os::raw::c_char;
use std::ptr;

use glow::HasContext;
use libloading::Library;

/// Loads GL function pointers for a context that is not available through GDK.
struct ProcLoader {
    egl: Library,
    gl: Option<Library>,
    egl_get_proc: Option<EglGetProcAddress>,
    glx_get_proc: Option<GlxGetProcAddress>,
}

type EglGetProcAddress = unsafe extern "C" fn(*const c_char) -> *const std::ffi::c_void;
type GlxGetProcAddress = unsafe extern "C" fn(*const u8) -> *const std::ffi::c_void;

impl ProcLoader {
    fn new() -> Result<Self, String> {
        let egl = unsafe { Library::new("libEGL.so.1") }
            .or_else(|_| unsafe { Library::new("libEGL.so") })
            .map_err(|error| format!("cannot load libEGL: {error}"))?;
        let egl_get_proc = unsafe {
            egl.get::<EglGetProcAddress>(b"eglGetProcAddress\0")
                .ok()
                .map(|symbol| *symbol)
        };
        let gl = unsafe { Library::new("libGL.so.1") }
            .or_else(|_| unsafe { Library::new("libGL.so") })
            .ok();
        let glx_get_proc = gl.as_ref().and_then(|library| unsafe {
            library
                .get::<GlxGetProcAddress>(b"glXGetProcAddressARB\0")
                .ok()
                .map(|symbol| *symbol)
        });
        if egl_get_proc.is_none() && glx_get_proc.is_none() {
            return Err("neither eglGetProcAddress nor glXGetProcAddress is available".to_owned());
        }
        Ok(Self {
            egl,
            gl,
            egl_get_proc,
            glx_get_proc,
        })
    }

    fn describe(&self) -> String {
        format!(
            "eglGetProcAddress={}, glXGetProcAddress={}",
            self.egl_get_proc.is_some(),
            self.glx_get_proc.is_some()
        )
    }

    fn proc_address(&self, name: &str) -> *const std::ffi::c_void {
        let Ok(cname) = CString::new(name) else {
            return ptr::null();
        };
        if let Some(get_proc) = self.egl_get_proc {
            let address = unsafe { get_proc(cname.as_ptr()) };
            if !address.is_null() {
                return address;
            }
        }
        if let Some(get_proc) = self.glx_get_proc {
            let address = unsafe { get_proc(cname.as_ptr().cast()) };
            if !address.is_null() {
                return address;
            }
        }
        for library in [self.gl.as_ref(), Some(&self.egl)].into_iter().flatten() {
            if let Ok(symbol) =
                unsafe { library.get::<*const std::ffi::c_void>(cname.to_bytes_with_nul()) }
            {
                let address = *symbol;
                if !address.is_null() {
                    return address;
                }
            }
        }
        ptr::null()
    }
}

static LOADER: std::sync::OnceLock<Result<ProcLoader, String>> = std::sync::OnceLock::new();

fn shared_loader() -> Result<&'static ProcLoader, String> {
    LOADER.get_or_init(ProcLoader::new).as_ref().map_err(Clone::clone)
}

/// Process-wide GL entry point lookup for libmpv's render API.
pub fn proc_address(name: &str) -> *mut std::ffi::c_void {
    shared_loader()
        .ok()
        .map_or(ptr::null_mut(), |loader| loader.proc_address(name).cast_mut())
}

pub struct Renderer {
    gl: glow::Context,
}

impl Renderer {
    /// Creates the GL context wrapper. Must be called with the GLArea's context current.
    pub fn new() -> Result<Self, String> {
        let loader = shared_loader()?;
        let gl = unsafe { glow::Context::from_loader_function(|name| loader.proc_address(name)) };
        Ok(Self { gl })
    }

    /// Reports the facts the R1 gate checks: a current context, a nonzero framebuffer and the
    /// proc-address source.
    pub fn diagnostics(&self) -> String {
        let loader_desc = shared_loader().map_or_else(|_| "none".to_owned(), ProcLoader::describe);
        unsafe {
            let version = self.gl.get_parameter_string(glow::VERSION);
            let renderer = self.gl.get_parameter_string(glow::RENDERER);
            let vendor = self.gl.get_parameter_string(glow::VENDOR);
            let framebuffer = self.gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
            let mut viewport = [0i32; 4];
            self.gl
                .get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            format!(
                "proc-address loader: {loader_desc}; GL_VERSION=\"{version}\"; GL_VENDOR=\"{vendor}\"; \
                 GL_RENDERER=\"{renderer}\"; bound framebuffer={framebuffer}; viewport={viewport:?}"
            )
        }
    }

    /// The framebuffer GTK bound for this GLArea's render signal (not 0).
    pub fn bound_framebuffer(&self) -> i32 {
        unsafe { self.gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING) }
    }

    /// The physical framebuffer size GTK gave this GLArea, from the current GL viewport.
    pub fn framebuffer_size(&self) -> (i32, i32) {
        let mut viewport = [0i32; 4];
        unsafe {
            self.gl
                .get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
        }
        (viewport[2], viewport[3])
    }
}
