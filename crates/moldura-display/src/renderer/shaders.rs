use anyhow::{anyhow, Result};
use glow::HasContext;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderDialect {
    Gles2,
    Gles3,
    Desktop330,
}

impl ShaderDialect {
    /// Selects the appropriate GLSL dialect from the active OpenGL / OpenGL ES version.
    pub fn from_gl_version(is_embedded: bool, major: u32, _minor: u32) -> Self {
        if is_embedded {
            if major >= 3 {
                Self::Gles3
            } else {
                Self::Gles2
            }
        } else {
            Self::Desktop330
        }
    }

    pub fn from_context(gl: &glow::Context) -> Self {
        let ver = gl.version();
        Self::from_gl_version(ver.is_embedded, ver.major, ver.minor)
    }

    pub fn requires_vao(self) -> bool {
        matches!(self, Self::Gles3 | Self::Desktop330)
    }
}

pub fn textured_shader_sources(dialect: ShaderDialect) -> (&'static str, &'static str) {
    match dialect {
        ShaderDialect::Gles2 => (
            r#"#version 100
attribute vec2 a_pos;
attribute vec2 a_uv;
varying vec2 v_uv;
uniform vec2 u_viewport;

void main() {
    vec2 ndc = (a_pos / u_viewport) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    v_uv = a_uv;
}
"#,
            r#"#version 100
precision mediump float;
varying vec2 v_uv;
uniform sampler2D u_tex;
uniform vec4 u_color;

void main() {
    gl_FragColor = texture2D(u_tex, v_uv) * u_color;
}
"#,
        ),
        ShaderDialect::Gles3 => (
            r#"#version 300 es
in vec2 a_pos;
in vec2 a_uv;
out vec2 v_uv;
uniform vec2 u_viewport;

void main() {
    vec2 ndc = (a_pos / u_viewport) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    v_uv = a_uv;
}
"#,
            r#"#version 300 es
precision mediump float;
in vec2 v_uv;
out vec4 frag_color;
uniform sampler2D u_tex;
uniform vec4 u_color;

void main() {
    frag_color = texture(u_tex, v_uv) * u_color;
}
"#,
        ),
        ShaderDialect::Desktop330 => (
            r#"#version 330 core
in vec2 a_pos;
in vec2 a_uv;
out vec2 v_uv;
uniform vec2 u_viewport;

void main() {
    vec2 ndc = (a_pos / u_viewport) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    v_uv = a_uv;
}
"#,
            r#"#version 330 core
in vec2 v_uv;
out vec4 frag_color;
uniform sampler2D u_tex;
uniform vec4 u_color;

void main() {
    frag_color = texture(u_tex, v_uv) * u_color;
}
"#,
        ),
    }
}

pub fn solid_shader_sources(dialect: ShaderDialect) -> (&'static str, &'static str) {
    match dialect {
        ShaderDialect::Gles2 => (
            r#"#version 100
attribute vec2 a_pos;
uniform vec2 u_viewport;

void main() {
    vec2 ndc = (a_pos / u_viewport) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
"#,
            r#"#version 100
precision mediump float;
uniform vec4 u_color;

void main() {
    gl_FragColor = u_color;
}
"#,
        ),
        ShaderDialect::Gles3 => (
            r#"#version 300 es
in vec2 a_pos;
uniform vec2 u_viewport;

void main() {
    vec2 ndc = (a_pos / u_viewport) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
"#,
            r#"#version 300 es
precision mediump float;
out vec4 frag_color;
uniform vec4 u_color;

void main() {
    frag_color = u_color;
}
"#,
        ),
        ShaderDialect::Desktop330 => (
            r#"#version 330 core
in vec2 a_pos;
uniform vec2 u_viewport;

void main() {
    vec2 ndc = (a_pos / u_viewport) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
"#,
            r#"#version 330 core
out vec4 frag_color;
uniform vec4 u_color;

void main() {
    frag_color = u_color;
}
"#,
        ),
    }
}

pub struct TexturedProgram {
    pub program: glow::Program,
    pub u_viewport: glow::UniformLocation,
    pub u_tex: glow::UniformLocation,
    pub u_color: glow::UniformLocation,
}

pub struct SolidProgram {
    pub program: glow::Program,
    pub u_viewport: glow::UniformLocation,
    pub u_color: glow::UniformLocation,
}

impl TexturedProgram {
    /// # Safety
    /// Requires a current GL/GLES context matching `dialect`.
    pub unsafe fn new(gl: &glow::Context, dialect: ShaderDialect) -> Result<Self> {
        let (vert_src, frag_src) = textured_shader_sources(dialect);
        let program = compile_program(gl, vert_src, frag_src, &[(0, "a_pos"), (1, "a_uv")])?;
        let u_viewport = gl
            .get_uniform_location(program, "u_viewport")
            .ok_or_else(|| anyhow!("missing uniform u_viewport"))?;
        let u_tex = gl
            .get_uniform_location(program, "u_tex")
            .ok_or_else(|| anyhow!("missing uniform u_tex"))?;
        let u_color = gl
            .get_uniform_location(program, "u_color")
            .ok_or_else(|| anyhow!("missing uniform u_color"))?;
        Ok(Self {
            program,
            u_viewport,
            u_tex,
            u_color,
        })
    }

    /// # Safety
    /// Requires the same current GL context used to create the program.
    pub unsafe fn destroy(&self, gl: &glow::Context) {
        gl.delete_program(self.program);
    }
}

impl SolidProgram {
    /// # Safety
    /// Requires a current GL/GLES context matching `dialect`.
    pub unsafe fn new(gl: &glow::Context, dialect: ShaderDialect) -> Result<Self> {
        let (vert_src, frag_src) = solid_shader_sources(dialect);
        let program = compile_program(gl, vert_src, frag_src, &[(0, "a_pos")])?;
        let u_viewport = gl
            .get_uniform_location(program, "u_viewport")
            .ok_or_else(|| anyhow!("missing uniform u_viewport"))?;
        let u_color = gl
            .get_uniform_location(program, "u_color")
            .ok_or_else(|| anyhow!("missing uniform u_color"))?;
        Ok(Self {
            program,
            u_viewport,
            u_color,
        })
    }

    /// # Safety
    /// Requires the same current GL context used to create the program.
    pub unsafe fn destroy(&self, gl: &glow::Context) {
        gl.delete_program(self.program);
    }
}

unsafe fn compile_program(
    gl: &glow::Context,
    vert_src: &str,
    frag_src: &str,
    attribs: &[(u32, &str)],
) -> Result<glow::Program> {
    let vert = compile_shader(gl, glow::VERTEX_SHADER, vert_src)?;
    let frag = match compile_shader(gl, glow::FRAGMENT_SHADER, frag_src) {
        Ok(s) => s,
        Err(e) => {
            gl.delete_shader(vert);
            return Err(e);
        }
    };

    let program = gl.create_program().map_err(|e| anyhow!(e))?;
    gl.attach_shader(program, vert);
    gl.attach_shader(program, frag);
    for &(loc, name) in attribs {
        gl.bind_attrib_location(program, loc, name);
    }
    gl.link_program(program);

    gl.detach_shader(program, vert);
    gl.detach_shader(program, frag);
    gl.delete_shader(vert);
    gl.delete_shader(frag);

    if !gl.get_program_link_status(program) {
        let log = gl.get_program_info_log(program);
        gl.delete_program(program);
        return Err(anyhow!("shader link failed: {log}"));
    }

    Ok(program)
}

unsafe fn compile_shader(
    gl: &glow::Context,
    shader_type: u32,
    source: &str,
) -> Result<glow::Shader> {
    let shader = gl.create_shader(shader_type).map_err(|e| anyhow!(e))?;
    gl.shader_source(shader, source);
    gl.compile_shader(shader);
    if !gl.get_shader_compile_status(shader) {
        let log = gl.get_shader_info_log(shader);
        gl.delete_shader(shader);
        return Err(anyhow!("shader compile failed: {log}"));
    }
    Ok(shader)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialect_selection_covers_gles_and_desktop() {
        assert_eq!(
            ShaderDialect::from_gl_version(true, 2, 0),
            ShaderDialect::Gles2
        );
        assert_eq!(
            ShaderDialect::from_gl_version(true, 3, 0),
            ShaderDialect::Gles3
        );
        assert_eq!(
            ShaderDialect::from_gl_version(false, 3, 3),
            ShaderDialect::Desktop330
        );
        assert_eq!(
            ShaderDialect::from_gl_version(false, 4, 6),
            ShaderDialect::Desktop330
        );
        assert!(!ShaderDialect::Gles2.requires_vao());
        assert!(ShaderDialect::Gles3.requires_vao());
        assert!(ShaderDialect::Desktop330.requires_vao());
    }

    #[test]
    fn shader_sources_have_expected_version_headers_and_precision() {
        for dialect in [
            ShaderDialect::Gles2,
            ShaderDialect::Gles3,
            ShaderDialect::Desktop330,
        ] {
            let (tv, tf) = textured_shader_sources(dialect);
            let (sv, sf) = solid_shader_sources(dialect);
            match dialect {
                ShaderDialect::Gles2 => {
                    assert!(tv.starts_with("#version 100"));
                    assert!(tf.starts_with("#version 100"));
                    assert!(tf.contains("precision mediump float;"));
                    assert!(tf.contains("texture2D("));
                    assert!(sv.starts_with("#version 100"));
                    assert!(sf.starts_with("#version 100"));
                }
                ShaderDialect::Gles3 => {
                    assert!(tv.starts_with("#version 300 es"));
                    assert!(tf.starts_with("#version 300 es"));
                    assert!(tf.contains("precision mediump float;"));
                    assert!(tf.contains("texture("));
                    assert!(sv.starts_with("#version 300 es"));
                    assert!(sf.starts_with("#version 300 es"));
                }
                ShaderDialect::Desktop330 => {
                    assert!(tv.starts_with("#version 330 core"));
                    assert!(tf.starts_with("#version 330 core"));
                    assert!(!tf.contains("precision mediump float;"));
                    assert!(tf.contains("texture("));
                    assert!(sv.starts_with("#version 330 core"));
                    assert!(sf.starts_with("#version 330 core"));
                }
            }
        }
    }
}
