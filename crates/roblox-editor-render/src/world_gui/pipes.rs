use super::*;

/// What the pass draws with. Each of its pipelines is made on its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Pipe {
    /// BillboardGuis and SurfaceGuis into the shown view.
    Gui,
    Surface,
    /// The same into the scene.
    SceneGui,
    SceneSurface,
    Strip,
    Particles,
    Sparkles,
    CurveAdd,
    CurveCrazy,
    CurveModulate,
    Layered,
}

const ALL: [Pipe; 11] = [
    Pipe::Gui, Pipe::Surface, Pipe::SceneGui, Pipe::SceneSurface, Pipe::Strip, Pipe::Particles,
    Pipe::Sparkles, Pipe::CurveAdd, Pipe::CurveCrazy, Pipe::CurveModulate, Pipe::Layered,
];

/// What of a place is drawn with pipelines of its own.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Kinds {
    /// Of its world interfaces and effects, by [`Pipe`].
    pipes: u16,
    pub highlight: bool,
    /// The bubble around a character, also the one that a spawn gives it.
    pub forcefield: bool,
    /// Parts whose back faces show.
    pub two_sided: bool,
}

impl Kinds {
    fn with(self, pipes: &[Pipe]) -> Kinds {
        Kinds { pipes: pipes.iter().fold(self.pipes, |all, pipe| all | 1 << *pipe as u16), ..self }
    }

    fn has(self, pipe: Pipe) -> bool {
        self.pipes & 1 << pipe as u16 != 0
    }

    /// Include effects created during Play that were absent from the
    /// original document or could not be inferred from script names.
    pub(crate) fn including_pass(mut self, previous: &super::WorldGuiPass) -> Kinds {
        for pipe in ALL {
            if previous.pipes.made[pipe as usize].get().is_some() {
                self = self.with(&[pipe]);
            }
        }
        self
    }

    /// Those of the instances now in `doc`, wherever they are: a script may only have to parent one.
    pub fn of(doc: &roblox_editor_core::doc::Document) -> Kinds {
        use rbx_dom_weak::types::Variant;
        let is = |instance: &rbx_dom_weak::Instance, property: &str| instance.properties.get(&rbx_dom_weak::ustr(property)).cloned();
        doc.dom.descendants().fold(Kinds::default(), |kinds, instance| match instance.class.as_str() {
            "ParticleEmitter" if crate::effects::Layers::read(doc, instance.referent()).is_some() => kinds.with(&[Pipe::Layered]),
            "SpawnLocation" if !matches!(is(instance, "Duration"), Some(Variant::Int32(..=0))) => kinds.effect("ForceField"),
            "RopeConstraint" | "RodConstraint" | "SpringConstraint" | "TorsionSpringConstraint" => kinds.with(&[Pipe::Strip]),
            // (solid models: nothing says which side of their faces is the outer one)
            "PartOperation" | "UnionOperation" | "IntersectOperation" | "NegateOperation" => Kinds { two_sided: true, ..kinds },
            "MeshPart" if matches!(is(instance, "DoubleSided"), Some(Variant::Bool(true))) => Kinds { two_sided: true, ..kinds },
            class => kinds.effect(class),
        })
    }

    /// With those of the effects that the place's own scripts name, which may make one at any moment.
    pub fn and_named(self, doc: &roblox_editor_core::doc::Document) -> Kinds {
        let services = doc.dom.root().children().iter().filter_map(|service| doc.dom.get_by_ref(*service));
        services
            .filter(|service| !matches!(service.class.as_str(), "CoreGui" | "CorePackages"))
            .flat_map(|service| doc.dom.descendants_of(service.referent()))
            .filter(|instance| matches!(instance.class.as_str(), "Script" | "LocalScript" | "ModuleScript"))
            .fold(self, |kinds, script| match script.properties.get(&rbx_dom_weak::ustr("Source")) {
                Some(rbx_dom_weak::types::Variant::String(source)) => kinds.named_in(source),
                _ => kinds,
            })
    }

    /// With what an effect of `class` is drawn with; any other class adds nothing.
    fn effect(self, class: &str) -> Kinds {
        match class {
            "BillboardGui" => self.with(&[Pipe::SceneGui]),
            "SurfaceGui" => self.with(&[Pipe::SceneSurface]),
            "ParticleEmitter" => self.with(&[Pipe::Particles]),
            "Fire" => self.with(&[Pipe::CurveCrazy, Pipe::CurveAdd]),
            "Smoke" => self.with(&[Pipe::CurveModulate]),
            "Sparkles" => self.with(&[Pipe::Sparkles]),
            "ForceField" => Kinds { forcefield: true, ..self.with(&[Pipe::CurveAdd, Pipe::CurveCrazy]) },
            "Explosion" => self.with(&[Pipe::CurveAdd, Pipe::CurveCrazy, Pipe::CurveModulate]),
            "Beam" | "Trail" => self.with(&[Pipe::Strip]),
            "Highlight" => Kinds { highlight: true, ..self },
            _ => self,
        }
    }

    /// With the effects whose class is a word of `source`. Fire counts only as
    /// a string: every BindableEvent has a method of that name.
    fn named_in(self, source: &str) -> Kinds {
        let mut before = None;
        source.split_inclusive(|c: char| !c.is_ascii_alphanumeric() && c != '_').fold(self, |kinds, part| {
            let word = part.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            let quoted = matches!(before, Some('"' | '\''));
            before = part.chars().next_back();
            if word == "Fire" && !quoted { kinds } else { kinds.effect(word) }
        })
    }
}

pub(super) struct Pipes {
    pub device: wgpu::Device,
    pub module: wgpu::ShaderModule,
    pub layout: wgpu::PipelineLayout,
    pub layered_layout: wgpu::PipelineLayout,
    /// The shown view's format.
    pub target: wgpu::TextureFormat,
    pub samples: u32,
    pub made: [std::sync::OnceLock<wgpu::RenderPipeline>; ALL.len()],
}

impl Pipes {
    /// Makes those of `kinds` that are not there yet.
    pub fn request(&self, kinds: Kinds) {
        for pipe in ALL.into_iter().filter(|pipe| kinds.has(*pipe)) {
            self.get(pipe);
        }
    }

    /// All of them, so that the driver's threads compile them before a game needs one.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn request_all(&self) {
        self.request(Kinds::default().with(&ALL));
    }

    pub fn get(&self, pipe: Pipe) -> &wgpu::RenderPipeline {
        self.made[pipe as usize].get_or_init(|| crate::with_shader_stack(|| crate::ahead::soft(|| self.make(pipe))))
    }

    fn make(&self, pipe: Pipe) -> wgpu::RenderPipeline {
        use wgpu::VertexStepMode::{Instance, Vertex};
        let gui = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32, 2 => Float32x2, 3 => Unorm8x4, 4 => Float32x3, 5 => Float32, 6 => Float32x3, 7 => Float32x2];
        let strip = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Float32x3, 3 => Unorm8x4, 4 => Float32x2, 5 => Float32x4, 6 => Float32x3, 7 => Uint32x2, 8 => Float32x4, 9 => Float32];
        let particle = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Float32x3, 3 => Float32, 4 => Float32x3, 5 => Float32, 6 => Float32x2, 7 => Float32x2, 8 => Float32x2, 9 => Unorm8x4, 11 => Float32x4, 12 => Float32x3, 13 => Uint32x2];
        let surface = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Unorm8x4, 3 => Uint32];
        let layered = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x2, 5 => Unorm8x4, 6 => Float32x4, 7 => Float32x3, 8 => Uint32x2];
        let layer = wgpu::vertex_attr_array![9 => Float32x4, 10 => Float32x4, 11 => Float32x4, 12 => Float32x4];
        let gui = [Some(buffer::<GuiVertex>(Vertex, &gui))];
        let strip = [Some(buffer::<FxVertex>(Vertex, &strip))];
        let particle = [Some(buffer::<FxParticle>(Instance, &particle))];
        let surface = [Some(buffer::<SurfaceVertex>(Vertex, &surface))];
        let layered = [Some(buffer::<FxParticle>(Instance, &layered)), Some(buffer::<FxLayer>(Instance, &layer))];
        match pipe {
            Pipe::Gui => self.into_view("world gui", "vs", &gui),
            Pipe::Surface => self.into_view("world gui surfaces", "vs_surface", &surface),
            Pipe::SceneGui => self.into_scene("world gui effects", "vs", "fs_fx_gui", &self.layout, &gui),
            Pipe::SceneSurface => self.into_scene("world gui surfaces effects", "vs_surface", "fs_fx_gui", &self.layout, &surface),
            Pipe::Strip => self.into_scene("effects strips", "vs_strip", "fs_fx_strip", &self.layout, &strip),
            Pipe::Particles => self.into_scene("effects particles", "vs_particle", "fs_fx_particle", &self.layout, &particle),
            Pipe::Sparkles => self.into_scene("effects sparkles", "vs_sparkles", "fs_fx_sparkles", &self.layout, &particle),
            Pipe::CurveAdd => self.into_scene("effects curve add", "vs_sparkles", "fs_fx_curve_add", &self.layout, &particle),
            Pipe::CurveCrazy => self.into_scene("effects curve crazy", "vs_sparkles", "fs_fx_curve_crazy", &self.layout, &particle),
            Pipe::CurveModulate => self.into_scene("effects curve modulate", "vs_particle", "fs_fx_curve_modulate", &self.layout, &particle),
            Pipe::Layered => self.into_scene("effects layered particles", "vs_layered", "fs_fx_layered", &self.layered_layout, &layered),
        }
    }

    fn into_view(&self, label: &str, vs: &str, buffers: &[Option<wgpu::VertexBufferLayout<'_>>]) -> wgpu::RenderPipeline {
        // egui's premultiplied blending.
        let alpha = [wgpu::BlendFactor::OneMinusDstAlpha, wgpu::BlendFactor::One];
        self.build(label, vs, "fs", &self.layout, buffers, self.target, alpha, None)
    }

    /// Effects share the scene's read-only depth attachment, sample count
    /// and color target. World GUIs still draw into the resolved scene.
    fn into_scene(&self, label: &str, vs: &str, fs: &str, layout: &wgpu::PipelineLayout, buffers: &[Option<wgpu::VertexBufferLayout<'_>>]) -> wgpu::RenderPipeline {
        let alpha = [wgpu::BlendFactor::Zero, wgpu::BlendFactor::One];
        let depth = (fs != "fs_fx_gui").then_some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        });
        self.build(label, vs, fs, layout, buffers, FX_BUF_FORMAT, alpha, depth)
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        &self,
        label: &str,
        vs: &str,
        fs: &str,
        layout: &wgpu::PipelineLayout,
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        format: wgpu::TextureFormat,
        [alpha_src, alpha_dst]: [wgpu::BlendFactor; 2],
        depth_stencil: Option<wgpu::DepthStencilState>,
    ) -> wgpu::RenderPipeline {
        let count = if depth_stencil.is_some() { self.samples } else { 1 };
        self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some(vs),
                compilation_options: Default::default(),
                buffers,
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: alpha_src,
                            dst_factor: alpha_dst,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil,
            multisample: wgpu::MultisampleState { count, ..Default::default() },
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        })
    }
}

fn buffer<T>(step_mode: wgpu::VertexStepMode, attributes: &[wgpu::VertexAttribute]) -> wgpu::VertexBufferLayout<'_> {
    wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<T>() as u64, step_mode, attributes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;

    /// A place whose spawns protect the character needs the bubble at once,
    /// one without needs no pipeline for it.
    #[test]
    fn a_protecting_spawn_asks_for_the_forcefield() {
        let kinds = |spawn: InstanceBuilder| {
            let mut doc = roblox_editor_core::doc::Document::new_place();
            let root = doc.dom.root_ref();
            let own: Vec<_> = doc.dom.descendants().filter(|i| i.class == "SpawnLocation").map(|i| i.referent()).collect();
            own.into_iter().for_each(|spawn| doc.dom.destroy(spawn));
            doc.dom.insert(root, spawn);
            Kinds::of(&doc)
        };
        assert!(!Kinds::default().forcefield);
        assert!(kinds(InstanceBuilder::new("SpawnLocation")).forcefield);
        assert!(!kinds(InstanceBuilder::new("SpawnLocation").with_property("Duration", 0i32)).forcefield);
        let field = kinds(InstanceBuilder::new("ForceField"));
        assert!(field.forcefield && field.has(Pipe::CurveAdd) && !field.highlight);
    }

    /// A script can make an effect at any moment of the game, so its shaders
    /// are made beside the first pictures; a place without one pays nothing.
    #[test]
    fn an_effect_that_a_script_names_is_asked_for() {
        let bare = roblox_editor_core::doc::Document::new_place();
        let plain = Kinds::of(&bare);
        let kinds = |source: &str| {
            let mut doc = roblox_editor_core::doc::Document::new_place();
            let service = doc.dom.root().children()[0];
            doc.dom.insert(service, InstanceBuilder::new("ModuleScript").with_property("Source", source));
            assert_eq!(Kinds::of(&doc), Kinds::of(&bare), "the start does not wait for it");
            Kinds::of(&doc).and_named(&doc)
        };
        assert!(!plain.highlight && !plain.has(Pipe::Strip) && !plain.has(Pipe::Particles));
        assert!(kinds("local h = Instance.new(\"Highlight\")").highlight);
        assert!(kinds("return { Highlight = { FillTransparency = 1 } }").highlight);
        assert!(kinds("Instance.new('ForceField', character)").forcefield);
        assert!(kinds("make'ParticleEmitter'").has(Pipe::Particles));
        assert!(kinds("make'SurfaceGui'").has(Pipe::SceneSurface));
        assert!(kinds("Instance.new('BillboardGui')").has(Pipe::SceneGui));
        assert_eq!(kinds("local mySurfaceGui = 'BillboardGuiName'"), plain);
        assert!(kinds("Instance.new(\"Trail\")").has(Pipe::Strip) && kinds("Instance.new(\"Fire\")").has(Pipe::CurveCrazy));
        assert_eq!(kinds("event:Fire(1) HighlightColor = 2 -- Beams, myTrail"), plain);
    }
}
