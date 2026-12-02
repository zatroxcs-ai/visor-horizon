fn visor_world_view_drawn(view: &mut WorldViewDrawn<'_>) {
    if !::mod_visor::owns_view(view.id) {
        return;
    }
    let device = view.device;
    let queue = view.queue;

    // The probe view: hand the game's Direct3D 12 device and queue to OpenXR.
    if view.id == ::mod_visor::PROBE_VIEW_ID {
        // Safety: the handles are only read, while the guard keeps them alive; OpenXR takes its
        // own references.
        let handles = unsafe {
            device.as_hal::<wgpu::hal::api::Dx12>().map(|hal| {
                let raw_device =
                    ::core::ptr::read(hal.raw_device() as *const _ as *const usize);
                let raw_queue = ::core::ptr::read(hal.raw_queue() as *const _ as *const usize);
                (raw_device, raw_queue)
            })
        };
        match handles {
            Some((raw_device, raw_queue)) => ::mod_visor::init_d3d12(raw_device, raw_queue),
            None => ::mod_visor::not_dx12(),
        }
        return;
    }

    let camera = [view.camera.x, view.camera.y, view.camera.z];
    let Some(target) = ::mod_visor::eye_target(view.id, camera) else {
        return;
    };
    let eye = target.eye;
    let color_view = view.color_view;
    let depth_view = view.depth;
    let color_format = view.color_format;
    let format = match target.format {
        0 => wgpu::TextureFormat::Rgba8UnormSrgb,
        1 => wgpu::TextureFormat::Bgra8UnormSrgb,
        2 => wgpu::TextureFormat::Rgba8Unorm,
        _ => wgpu::TextureFormat::Bgra8Unorm,
    };

    // The swapchain image, wrapped once per image as a wgpu texture.
    let image_key = ::std::format!(
        "visor/sc/{}/{}/{}",
        target.generation,
        eye,
        target.image_index
    );
    let image = match ::mod_visor::gpu_get(&image_key)
        .and_then(|kept| kept.downcast_ref::<wgpu::Texture>().cloned())
    {
        Some(texture) => texture,
        None => {
            let size = wgpu::Extent3d {
                width: target.width,
                height: target.height,
                depth_or_array_layers: 1,
            };
            let raw = target.image as *mut ::core::ffi::c_void;
            // Safety: `raw` is a live ID3D12Resource of the runtime's swapchain, made on the
            // game's device. The texture keeps a reference of its own (IUnknown::AddRef, the
            // second vtable entry), released when wgpu drops it.
            let texture = unsafe {
                let vtable = *(raw as *const *const usize);
                let add_ref: unsafe extern "system" fn(*mut ::core::ffi::c_void) -> u32 =
                    ::core::mem::transmute(*vtable.add(1));
                add_ref(raw);
                let hal_texture = wgpu::hal::dx12::Device::texture_from_raw(
                    ::core::mem::transmute_copy(&raw),
                    format,
                    wgpu::TextureDimension::D2,
                    size,
                    1,
                    1,
                );
                device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                    hal_texture,
                    &wgpu::TextureDescriptor {
                        label: Some("Visor eye image"),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                        view_formats: &[],
                    },
                    // An acquired OpenXR D3D12 colour image is in RENDER_TARGET state.
                    wgpu::TextureUses::COLOR_TARGET,
                )
            };
            ::mod_visor::gpu_put(&image_key, ::std::sync::Arc::new(texture.clone()));
            texture
        }
    };

    // The controller pointers, drawn into the eye's world picture against its depth.
    let box_bytes = ::mod_visor::float_bytes(&target.boxes);
    let box_capacity: u64 = 16 * 1024;
    if !box_bytes.is_empty() && (box_bytes.len() as u64) <= box_capacity {
        let pipeline_key = ::std::format!("visor/box/{:?}", color_format);
        let pipeline = match ::mod_visor::gpu_get(&pipeline_key)
            .and_then(|kept| kept.downcast_ref::<wgpu::RenderPipeline>().cloned())
        {
            Some(pipeline) => pipeline,
            None => {
                let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Visor controllers"),
                    source: wgpu::ShaderSource::Wgsl(::mod_visor::BOX_WGSL.into()),
                });
                let attributes = [
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x3,
                        offset: 0,
                        shader_location: 0,
                    },
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x4,
                        offset: 12,
                        shader_location: 1,
                    },
                ];
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("Visor controllers"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs"),
                        buffers: &[Some(wgpu::VertexBufferLayout {
                            array_stride: 28,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &attributes,
                        })],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: color_format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: Default::default(),
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                });
                ::mod_visor::gpu_put(&pipeline_key, ::std::sync::Arc::new(pipeline.clone()));
                pipeline
            }
        };
        let vertices_key = ::std::format!("visor/box_vertices/{}", eye);
        let vertices = match ::mod_visor::gpu_get(&vertices_key)
            .and_then(|kept| kept.downcast_ref::<wgpu::Buffer>().cloned())
        {
            Some(buffer) => buffer,
            None => {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Visor controllers"),
                    size: box_capacity,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                ::mod_visor::gpu_put(&vertices_key, ::std::sync::Arc::new(buffer.clone()));
                buffer
            }
        };
        let camera_key = ::std::format!("visor/box_camera/{}", eye);
        let camera_buffer = match ::mod_visor::gpu_get(&camera_key)
            .and_then(|kept| kept.downcast_ref::<wgpu::Buffer>().cloned())
        {
            Some(buffer) => buffer,
            None => {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Visor controllers camera"),
                    size: 64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                ::mod_visor::gpu_put(&camera_key, ::std::sync::Arc::new(buffer.clone()));
                buffer
            }
        };
        queue.write_buffer(&vertices, 0, &box_bytes);
        queue.write_buffer(
            &camera_buffer,
            0,
            &::mod_visor::float_bytes(&view.view_proj.to_cols_array()),
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Visor controllers"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });
        let mut pass = view.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Visor controllers"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..box_bytes.len() as u64));
        pass.draw(0..(box_bytes.len() / 28) as u32, 0..1);
        drop(pass);
    }

    // The panels (the HUD, or a menu's screen), over everything in the eye's picture.
    for panel in ::mod_visor::panels(camera) {
        let size = wgpu::Extent3d {
            width: panel.width,
            height: panel.height,
            depth_or_array_layers: 1,
        };
        let texture_key = ::std::format!("visor/panel/{}", panel.key);
        let version_key = ::std::format!("visor/panel/{}/version", panel.key);
        let kept = ::mod_visor::gpu_get(&texture_key)
            .and_then(|kept| kept.downcast_ref::<wgpu::Texture>().cloned())
            .filter(|t| t.width() == panel.width && t.height() == panel.height);
        let texture = match kept {
            Some(texture) => texture,
            None => {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Visor panel"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    // The world picture is in gamma space: the panel's colours go in as they are.
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                ::mod_visor::gpu_put(&texture_key, ::std::sync::Arc::new(texture.clone()));
                ::mod_visor::gpu_put(&version_key, ::std::sync::Arc::new(0u64));
                texture
            }
        };
        let uploaded = ::mod_visor::gpu_get(&version_key)
            .and_then(|kept| kept.downcast_ref::<u64>().copied())
            .unwrap_or(0);
        if uploaded != panel.version
            && panel.pixels.len() == (panel.width * panel.height * 4) as usize
        {
            queue.write_texture(
                texture.as_image_copy(),
                &panel.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(panel.width * 4),
                    rows_per_image: None,
                },
                size,
            );
            ::mod_visor::gpu_put(&version_key, ::std::sync::Arc::new(panel.version));
        }
        let pipeline_key = ::std::format!("visor/panel_pipeline/{:?}", color_format);
        let pipeline = match ::mod_visor::gpu_get(&pipeline_key)
            .and_then(|kept| kept.downcast_ref::<wgpu::RenderPipeline>().cloned())
        {
            Some(pipeline) => pipeline,
            None => {
                let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Visor panel"),
                    source: wgpu::ShaderSource::Wgsl(::mod_visor::HUD_WGSL.into()),
                });
                let attributes = [
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x3,
                        offset: 0,
                        shader_location: 0,
                    },
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Float32x2,
                        offset: 12,
                        shader_location: 1,
                    },
                ];
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("Visor panel"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs"),
                        buffers: &[Some(wgpu::VertexBufferLayout {
                            array_stride: 20,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &attributes,
                        })],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: color_format,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                });
                ::mod_visor::gpu_put(&pipeline_key, ::std::sync::Arc::new(pipeline.clone()));
                pipeline
            }
        };
        // Pixel art (the HUD) stays sharp; a menu's screen is smoothed.
        let sampler_key = ::std::format!("visor/panel_sampler/{}", panel.key);
        let panel_sampler = match ::mod_visor::gpu_get(&sampler_key)
            .and_then(|kept| kept.downcast_ref::<wgpu::Sampler>().cloned())
        {
            Some(sampler) => sampler,
            None => {
                let filter = if panel.key == "hud" {
                    wgpu::FilterMode::Nearest
                } else {
                    wgpu::FilterMode::Linear
                };
                let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("Visor panel"),
                    address_mode_u: wgpu::AddressMode::ClampToEdge,
                    address_mode_v: wgpu::AddressMode::ClampToEdge,
                    mag_filter: filter,
                    min_filter: filter,
                    ..Default::default()
                });
                ::mod_visor::gpu_put(&sampler_key, ::std::sync::Arc::new(sampler.clone()));
                sampler
            }
        };
        let get_buffer = |key: ::std::string::String, size: u64, usage: wgpu::BufferUsages| {
            match ::mod_visor::gpu_get(&key)
                .and_then(|kept| kept.downcast_ref::<wgpu::Buffer>().cloned())
            {
                Some(buffer) => buffer,
                None => {
                    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Visor panel"),
                        size,
                        usage,
                        mapped_at_creation: false,
                    });
                    ::mod_visor::gpu_put(&key, ::std::sync::Arc::new(buffer.clone()));
                    buffer
                }
            }
        };
        let vertex_bytes = ::mod_visor::float_bytes(&panel.vertices);
        if vertex_bytes.len() as u64 > 256 {
            continue;
        }
        let vertices = get_buffer(
            ::std::format!("visor/panel_vertices/{}/{}", panel.key, eye),
            256,
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        );
        let panel_camera = get_buffer(
            ::std::format!("visor/panel_camera/{}/{}", panel.key, eye),
            64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        queue.write_buffer(&vertices, 0, &vertex_bytes);
        queue.write_buffer(
            &panel_camera,
            0,
            &::mod_visor::float_bytes(&view.view_proj.to_cols_array()),
        );
        let texture_view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Visor panel"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: panel_camera.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&texture_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&panel_sampler),
                },
            ],
        });
        let mut pass = view.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Visor panel"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..vertex_bytes.len() as u64));
        pass.draw(0..(vertex_bytes.len() / 20) as u32, 0..1);
        drop(pass);
    }

    // The eye's picture into its swapchain image, cropped to the eye's field of view.
    let blit_key = ::std::format!("visor/blit/{:?}", format);
    let blit = match ::mod_visor::gpu_get(&blit_key)
        .and_then(|kept| kept.downcast_ref::<wgpu::RenderPipeline>().cloned())
    {
        Some(pipeline) => pipeline,
        None => {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Visor blit"),
                source: wgpu::ShaderSource::Wgsl(::mod_visor::BLIT_WGSL.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Visor blit"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
            ::mod_visor::gpu_put(&blit_key, ::std::sync::Arc::new(pipeline.clone()));
            pipeline
        }
    };
    let sampler = match ::mod_visor::gpu_get("visor/sampler")
        .and_then(|kept| kept.downcast_ref::<wgpu::Sampler>().cloned())
    {
        Some(sampler) => sampler,
        None => {
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("Visor blit"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                ..Default::default()
            });
            ::mod_visor::gpu_put("visor/sampler", ::std::sync::Arc::new(sampler.clone()));
            sampler
        }
    };
    let params_key = ::std::format!("visor/blit_params/{}", eye);
    let params = match ::mod_visor::gpu_get(&params_key)
        .and_then(|kept| kept.downcast_ref::<wgpu::Buffer>().cloned())
    {
        Some(buffer) => buffer,
        None => {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Visor blit"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ::mod_visor::gpu_put(&params_key, ::std::sync::Arc::new(buffer.clone()));
            buffer
        }
    };
    queue.write_buffer(&params, 0, &::mod_visor::float_bytes(&target.blit));
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Visor blit"),
        layout: &blit.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(color_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: params.as_entire_binding(),
            },
        ],
    });
    let image_view = image.create_view(&Default::default());
    let mut pass = view.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Visor eye"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &image_view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(&blit);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    ::mod_visor::eye_encoded(eye);
}
