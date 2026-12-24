//! Preprocessor cases plus the FO4 program through naga GLSL 450.

mod common;

use std::collections::{BTreeMap, HashMap};

use encase::UniformBuffer;
use renderer::shader::{
    ComposedSource, Fo4Params, compose_source, default_shader_dir, glsl_module, inject_defines, load_include_map,
    resolve_includes,
};
use wgpu::naga::ShaderStage;

fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn defines(pairs: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.map(str::to_string))).collect()
}

#[test]
fn resolves_nested_includes() {
    let includes = map(&[
        ("includes/a.glsl", "#include \"includes/b.glsl\"\n// a code"),
        ("includes/b.glsl", "// b code\n"),
    ]);
    let out = resolve_includes("#include \"includes/a.glsl\"\nvoid main() {}", &includes).unwrap();
    assert!(out.contains("// b code") && out.contains("// a code"));
}

#[test]
fn circular_include_errors() {
    let includes = map(&[
        ("includes/a.glsl", "#include \"includes/b.glsl\""),
        ("includes/b.glsl", "#include \"includes/a.glsl\""),
    ]);
    let err = resolve_includes("#include \"includes/a.glsl\"", &includes).unwrap_err().to_string();
    assert!(err.to_lowercase().contains("circular"), "{err}");
}

#[test]
fn missing_include_errors() {
    let err = resolve_includes("#include \"missing.glsl\"", &HashMap::new()).unwrap_err().to_string();
    assert!(err.contains("not found"), "{err}");
}

#[test]
fn diamond_include_is_not_circular() {
    let includes = map(&[("a.glsl", "// a\n"), ("b.glsl", "#include \"a.glsl\"\n")]);
    resolve_includes("#include \"a.glsl\"\n#include \"b.glsl\"\n", &includes).unwrap();
}

#[test]
fn define_injected_after_version_sorted() {
    let out = inject_defines(
        "#version 330\nvoid main() {}",
        &defines(&[("METALLIC_ROUGHNESS", None), ("HAS_PALETTE", None)]),
    );
    let lines: Vec<&str> = out.split('\n').collect();
    assert_eq!(&lines[..3], ["#version 330", "#define HAS_PALETTE", "#define METALLIC_ROUGHNESS"]);
}

#[test]
fn define_with_value() {
    let out = inject_defines("#version 330\nvoid main() {}", &defines(&[("MAX_LIGHTS", Some("4"))]));
    assert!(out.contains("#define MAX_LIGHTS 4"));
}

#[test]
fn no_version_line_prepends() {
    let out = inject_defines("void main() {}", &defines(&[("FOO", None)]));
    assert_eq!(out, "#define FOO\nvoid main() {}");
}

#[test]
fn include_map_keys_and_fo4_compose() {
    let dir = default_shader_dir();
    let includes = load_include_map(&dir).unwrap();
    for key in ["includes/common.glsl", "includes/fo4_params.glsl", "materials/specgloss.glsl"] {
        assert!(includes.contains_key(key), "{key}");
    }
    let src = compose_source(&dir, "default", "fo4", &defines(&[("HAS_PALETTE", None)])).unwrap();
    assert!(src.fragment.starts_with("#version 450\n#define HAS_PALETTE\n"));
    assert!(!src.vertex.contains("#include") && !src.fragment.contains("#include"));
    assert!(!src.vertex.contains("#define HAS_PALETTE"));
}

const TARGET: u32 = 64;

fn make_pipeline(gpu: &renderer::Gpu, src: &ComposedSource) -> wgpu::RenderPipeline {
    let vs = glsl_module(&gpu.device, "fo4 vs", &src.vertex, ShaderStage::Vertex);
    let fs = glsl_module(&gpu.device, "fo4 fs", &src.fragment, ShaderStage::Fragment);
    let attrs: Vec<[wgpu::VertexAttribute; 1]> = [
        wgpu::VertexFormat::Float32x3,
        wgpu::VertexFormat::Float32x3,
        wgpu::VertexFormat::Float32x2,
        wgpu::VertexFormat::Float32x2,
        wgpu::VertexFormat::Float32x3,
        wgpu::VertexFormat::Float32x3,
        wgpu::VertexFormat::Float32x4,
    ]
    .iter()
    .enumerate()
    .map(|(i, f)| [wgpu::VertexAttribute { format: *f, offset: 0, shader_location: i as u32 }])
    .collect();
    let buffers: Vec<Option<wgpu::VertexBufferLayout>> = attrs
        .iter()
        .map(|a| {
            Some(wgpu::VertexBufferLayout {
                array_stride: a[0].format.size(),
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: a,
            })
        })
        .collect();
    let target = Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    });
    gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("fo4"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &vs,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            buffers: &buffers,
        },
        fragment: Some(wgpu::FragmentState {
            module: &fs,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            targets: &[target.clone(), target],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn f32_bytes(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Draws one full-target triangle in unlit mode; the output colour must be the diffuse texel, which proves
/// the encase block layout (toggle fields), the texture/sampler bindings and the MRT outputs end to end.
fn draw_unlit(gpu: &renderer::Gpu, pipeline: &wgpu::RenderPipeline, has_palette: bool, srgb_decoded_mask: i32) -> [u8; 4] {
    use wgpu::util::DeviceExt;
    let device = &gpu.device;

    let params = Fo4Params {
        u_mvp: glam::Mat4::IDENTITY.into(),
        u_model: glam::Mat4::IDENTITY.into(),
        u_view: glam::Mat4::IDENTITY.into(),
        uv_scale_offset: glam::Vec4::new(1.0, 1.0, 0.0, 0.0).into(),
        toggle_diffuse: 1.0,
        toggle_lighting: 0.0,
        srgb_decoded_mask,
        ..Default::default()
    };
    let mut bytes = UniformBuffer::new(Vec::<u8>::new());
    bytes.write(&params).unwrap();
    let params_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("params"),
        contents: bytes.as_ref(),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: params_buf.as_entire_binding() }],
    });

    let texel = device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            label: Some("texel"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &[128, 64, 191, 255],
    );
    let view = texel.create_view(&Default::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    // naga drops unused bindings from the auto layout: greyscaleMap (slot 5) exists only under HAS_PALETTE, and
    // FO4's lit shader has no environment mask (slot 4).
    let entries: Vec<wgpu::BindGroupEntry> = (0..8)
        .filter(|k| (has_palette || *k != 5) && *k != 4)
        .flat_map(|k| {
            [
                wgpu::BindGroupEntry { binding: 2 * k, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2 * k + 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ]
        })
        .collect();
    let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(1),
        entries: &entries,
    });

    let vertex_buffer = |data: &[f32]| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &f32_bytes(data),
            usage: wgpu::BufferUsages::VERTEX,
        })
    };
    let streams = [
        vertex_buffer(&[-1.0, -1.0, 0.5, 3.0, -1.0, 0.5, -1.0, 3.0, 0.5]),
        vertex_buffer(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]),
        vertex_buffer(&[0.0; 6]),
        vertex_buffer(&[0.0; 6]),
        vertex_buffer(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        vertex_buffer(&[0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0]),
        vertex_buffer(&[1.0; 12]),
    ];

    let make_target = || {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("target"),
            size: wgpu::Extent3d { width: TARGET, height: TARGET, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    };
    let (color, normal) = (make_target(), make_target());
    let (color_view, normal_view) = (color.create_view(&Default::default()), normal.create_view(&Default::default()));
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(TARGET * TARGET * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let attachment = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[attachment(&color_view), attachment(&normal_view)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group0, &[]);
        pass.set_bind_group(1, &group1, &[]);
        for (slot, buffer) in streams.iter().enumerate() {
            pass.set_vertex_buffer(slot as u32, buffer.slice(..));
        }
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        color.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(TARGET * 4),
                rows_per_image: Some(TARGET),
            },
        },
        wgpu::Extent3d { width: TARGET, height: TARGET, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([encoder.finish()]);
    readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = readback.slice(..).get_mapped_range().unwrap();
    let at = ((TARGET / 2 * TARGET + TARGET / 2) * 4) as usize;
    [data[at], data[at + 1], data[at + 2], data[at + 3]]
}

#[test]
fn fo4_program_builds_and_draws_through_naga_glsl() {
    let Some(gpu) = common::headless_gpu() else { return };
    for define_set in [defines(&[]), defines(&[("HAS_PALETTE", None)])] {
        let src = compose_source(&default_shader_dir(), "default", "fo4", &define_set).unwrap();
        let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = make_pipeline(&gpu, &src);
        if let Some(err) = pollster::block_on(scope.pop()) {
            panic!("FO4 pipeline failed validation (defines {define_set:?}): {err}");
        }
        let pixel = draw_unlit(&gpu, &pipeline, define_set.contains_key("HAS_PALETTE"), 0);
        for (got, want) in pixel.iter().zip([128u8, 64, 191, 255]) {
            assert!(got.abs_diff(want) <= 1, "unlit pixel {pixel:?}");
        }
        // A diffuse the loader already linearised (sRGB-flagged DDS) is not decoded again: unlit re-encodes the
        // texel as linear, so 128/64/191 come back as their sRGB encodings.
        let pixel = draw_unlit(&gpu, &pipeline, define_set.contains_key("HAS_PALETTE"), renderer::shading::srgb_decoded::DIFFUSE);
        for (got, want) in pixel.iter().zip([188u8, 137, 224, 255]) {
            assert!(got.abs_diff(want) <= 2, "unlit pre-decoded pixel {pixel:?}");
        }
    }
}
