//! Режим Preview «Фото»: реалістичний вигляд надрукованого виробу (етап 1 —
//! інтерактивний растровий PBR). Архітектура й таблиця матеріалів — docs/PHOTO-MODE.md.
//!
//! Ресурси (запечене IBL, тіньові карти, пайплайни) створюються лише при вході в режим
//! ([`Renderer::set_photo`](crate::Renderer::set_photo)) і звільняються при виході, тож
//! звичайний Preview нічого не платить. Кадр малюється в ті самі цілі рендерера
//! (sRGB, MSAA ×4, обернена глибина), тонмапінг — у фрагментному шейдері.

#[path = "photo/accum.rs"]
pub(crate) mod accum;
#[path = "photo/bead.rs"]
pub mod bead;
#[path = "photo/material.rs"]
pub mod material;

use std::{
    ops::Range,
    sync::Mutex,
    time::{Duration, Instant},
};

use bytemuck::{Pod, Zeroable};
use glam::{
    Mat4, Vec3,
    camera::rh::{proj, view},
};
use wgpu::util::DeviceExt as _;

use super::{COLOR_FORMAT, DEPTH_FORMAT, FlatVertex, MeshVertex, SAMPLES, bed};
use crate::{Camera, Mesh};
pub use material::{MaterialTable, Pattern, PhotoMaterial, Preset};

/// Слотів філаменту в уніформі матеріалів (`MAX_MATERIALS` у photo.wgsl).
pub const MAX_MATERIALS: usize = 32;
/// Напрямок до ключового світла (`KEY_DIR` у env.wgsl).
///
/// Азимут −150°, висота 35°: між гранню −X і типовим ракурсом камери (азимут −100°), тож
/// сторона, на яку дивиться камера, освітлена не ковзно (див. docs/PHOTO-MODE.md, «Освітлення»).
pub const KEY_LIGHT: Vec3 = Vec3::new(-0.709_406_5, -0.409_576, 0.573_576_4);
/// Опромінення від ключового світла на грані, повернутій до нього (одиниці студії). Ключове
/// світло — єдине з тінню; заповнювальне, контрове й стельове — у кубічній карті, плюс
/// заповнювальне від камери (`cam_fill` у photo.wgsl). Разом із [`ENV_INTENSITY`] підібрано
/// на стенді матеріалів (docs/PHOTO-MODE.md, «Освітлення»): освітлена сторона непрозорого
/// пластику — його каталожний колір (опромінення / π ≈ 1), грань від світла темніша в ~2
/// рази в sRGB (≈ 4.5 лінійно), як на фото з жорстким світлом.
pub const KEY_INTENSITY: f32 = 3.5;
/// Множник оточення (фон, заповнювальне, контрове, стельове світло).
pub const ENV_INTENSITY: f32 = 0.8;
/// Колір ключового світла й оточення: майже нейтральний — фотограф ставить баланс білого за
/// ключовим світлом (з 1, 0.97, 0.92 синій канал синіх філаментів втрачав 8 %).
const KEY_COLOR: [f32; 3] = [1.0, 0.985, 0.96];

const ENV_SIZE: u32 = 256;
const ENV_MIPS: u32 = 9;
const SPEC_SIZE: u32 = 128;
/// Рівні шорсткості 0, 0.2 … 1 (`SPEC_MIPS` у photo.wgsl = 5 — останній індекс).
const SPEC_MIPS: u32 = 6;
const IRR_SIZE: u32 = 32;
const SHADOW_SIZE: u32 = 2048;
const OCCUPANCY_SIZE: u32 = 512;
/// Карта пропускання прозорих від ключового світла (кольорова тінь).
const TRANSMIT_SIZE: u32 = 1024;
const TRANSMIT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const TRANSMIT_NEAR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// Товщина прозорого вздовж променя ока (мм, r) і та сама товщина × відстань за найближчою
/// прозорою поверхнею (g): середня глибина того, що видно крізь стінку. На півроздільності.
const THICKNESS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
/// Розмита товщина (clear.wgsl, `fs_thick_blur`).
const THICKNESS_BLUR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// Розмиття «матового скла» (прозорість 0): радіус плями — стільки мм на мм відстані від
/// стінки до того, що за нею; радіус — `(1 − clarity)` від цього (clear.wgsl). З типовою
/// прозорістю 0.35 — ≈ 0.3 мм на мм: притулене впритул видно м’яко, за 25 мм — пляма 8 мм.
const BLUR_SLOPE: f32 = 0.3;
/// Розсіяння σs = `haze` · це (1/мм).
const HAZE_SCALE: f32 = 1.33;
/// Копія непрозорого кадру з mip-рівнями (півроздільність і далі вдвічі): те, що за прозорим,
/// розмите на потрібний радіус (clear.wgsl, `behind_blur`).
const BEHIND_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const BEHIND_LEVELS: u32 = 7;
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Як показувати підтримки.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SupportView {
    /// Тим самим матеріалом, що й модель.
    Shown,
    /// Світліші, матові й напівпрозорі.
    #[default]
    Dimmed,
    Hidden,
}

impl SupportView {
    fn code(self) -> u32 {
        match self {
            Self::Shown => 0,
            Self::Dimmed => 1,
            Self::Hidden => 2,
        }
    }
}

/// На чому стоїть виріб.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    /// Стіл активної пластини з тим самим виглядом, що в Preview (модель і написи профілю).
    #[default]
    Bed,
    /// Нейтральна світло-сіра підлога, що зливається з фоном.
    Floor,
    /// Світле безшовне тло каталогу філаментів (`crate::specimen`): рівний `#F0F0F0`, на
    /// ньому лише м’яка тінь.
    Catalog,
}

/// Налаштування режиму «Фото» з застосунку.
#[derive(Clone, Debug, PartialEq)]
pub struct PhotoSettings {
    /// Матеріал кожного слота філаменту (`Segment::tool`); бракує — останній або типовий.
    pub materials: Vec<PhotoMaterial>,
    pub supports: SupportView,
    pub stage: Stage,
    pub travel: bool,
    pub exposure: f32,
}

impl Default for PhotoSettings {
    fn default() -> Self {
        Self {
            materials: vec![PhotoMaterial::default()],
            supports: SupportView::default(),
            stage: Stage::default(),
            travel: false,
            exposure: 1.0,
        }
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuMaterial {
    base: [f32; 4],
    p0: [f32; 4],
    p1: [f32; 4],
    p2: [f32; 4],
    p3: [f32; 4],
    p4: [f32; 4],
    p5: [f32; 4],
    /// Другий колір двоколірної нитки (лінійний; x < 0 — однобарвна) і світіння тонкого.
    p6: [f32; 4],
}

impl From<&PhotoMaterial> for GpuMaterial {
    fn from(m: &PhotoMaterial) -> Self {
        let lin = |c: [f32; 3]| c.map(srgb_to_linear);
        // Для прозорих — пропускання шару `absorption_distance` (з компенсацією пастельних).
        let [r, g, b] = lin(m.shading_color());
        let [pr, pg, pb] = lin(m.pattern_color);
        let [ar, ag, ab] = m.absorption();
        // p3.a: прозорим — розсіяння σs, непрозорим — пелюстка ключового світла (`lobe`).
        let scatter = if m.is_transparent() { m.haze * HAZE_SCALE } else { m.lobe };
        Self {
            base: [r, g, b, m.translucency],
            p0: [m.roughness, m.metallic, m.specular, m.clearcoat],
            p1: [m.clearcoat_roughness, m.sheen, m.anisotropy, m.emission],
            p2: [m.pattern.id() as f32, m.pattern_scale, m.pattern_strength, m.transmission],
            p3: [pr, pg, pb, scatter],
            p4: [ar, ag, ab, m.absorption_distance],
            // relief зі знаком «−» для анізотропних: шейдер бере обидва з одного числа
            // (`bead_shading`, ціна другого завантаження — ~5 % кадру).
            p5: [m.clarity, if m.anisotropy > 0.01 { -m.relief } else { m.relief }, m.pattern_density, m.pattern_stretch],
            p6: match m.shading_color2() {
                Some(c) => {
                    let [r, g, b] = lin(c);
                    [r, g, b, m.thin_glow]
                }
                None => [-1.0, -1.0, -1.0, m.thin_glow],
            },
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    inv_view_proj: [[f32; 4]; 4],
    shadow: [[f32; 4]; 4],
    occupancy: [[f32; 4]; 4],
    light: [f32; 4],
    light_color: [f32; 4],
    view: [u32; 4],
    floor: [f32; 4],
    params: [f32; 4],
    params2: [f32; 4],
    bed_color: [f32; 4],
    clear: [u32; 4],
    screen: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShadowPass {
    view_proj: [[f32; 4]; 4],
    dir: [f32; 4],
    view: [u32; 4],
    /// Фільтр валиків (`BEADS_*` у bead.wgsl) і маска прозорих слотів.
    pick: [u32; 4],
}

/// Фільтр валиків проходу (`BEADS_*` у bead.wgsl).
const BEADS_ALL: u32 = 0;
const BEADS_OPAQUE: u32 = 1;
const BEADS_CLEAR: u32 = 2;

/// Цілі кадру під поточний розмір, усі на півроздільності: глибина попереднього проходу
/// валиків і товщина прозорого (без прозорих — заглушка 1×1). У групі 2 валиків.
struct FrameTargets {
    size: (u32, u32),
    prepass: wgpu::TextureView,
    /// Найближчі прозорі й товщина — лише з прозорими.
    clear_prepass: Option<wgpu::TextureView>,
    thickness: Option<wgpu::TextureView>,
    /// Розмита товщина (clear.wgsl, `fs_thick_blur`) — лише з прозорими.
    thickness_blur: Option<wgpu::TextureView>,
    /// Копія непрозорого кадру з mip-рівнями — лише з прозорими.
    behind: Option<Behind>,
    /// Те, що за прозорим, розмите (clear.wgsl, `fs_behind`): rgb і частка різкого — лише з
    /// прозорими.
    behind_blur: Option<wgpu::TextureView>,
    /// Група 2 проходу `fs_behind`: глибини попередніх проходів (1, 2) і копія кадру (4).
    behind_bind: Option<wgpu::BindGroup>,
    bind: wgpu::BindGroup,
    /// Група 2 проходу розмиття: товщина (0) і глибина найближчих прозорих (2).
    blur_bind: wgpu::BindGroup,
    /// Група 2 проходу товщини: глибина найближчих прозорих (2).
    thick_bind: wgpu::BindGroup,
}

/// Копія непрозорого кадру (фон, стіл, непрозорі валики) з mip-рівнями: рівень 0 —
/// півроздільність. Прозорі беруть з неї те, що за ними, розмите на радіус «матового скла».
struct Behind {
    /// Рівні окремо (ціль проходу зменшення) і прив’язки читання попереднього рівня
    /// (`binds[i]` читає рівень i, пише i + 1).
    levels: Vec<wgpu::TextureView>,
    binds: Vec<wgpu::BindGroup>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DecalGlobals {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
}

/// Проєкції тіньової карти й карти висот для рамки траєкторії.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LightRig {
    shadow: Mat4,
    occupancy: Mat4,
    /// Тексель тіні в мм.
    texel_mm: f32,
    /// Мм на одиницю глибини тіньової карти (ортогональна: far − near).
    shadow_depth_mm: f32,
    /// Висота, що відповідає глибині 0 карти висот, і діапазон глибини (мм).
    occupancy_top: f32,
    occupancy_depth: f32,
    /// Розмір карти висот у мм (x, y).
    occupancy_mm: [f32; 2],
}

/// NDC → UV текстури: x вправо, y вниз (рядок 0 — верх кадру), глибина як є.
fn uv_bias() -> Mat4 {
    Mat4::from_cols_array(&[
        0.5, 0.0, 0.0, 0.0, //
        0.0, -0.5, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.5, 0.5, 0.0, 1.0,
    ])
}

impl LightRig {
    fn new(lo: Vec3, hi: Vec3, key: Vec3) -> (Self, Mat4, Mat4) {
        let center = (lo + hi) * 0.5;
        let radius = ((hi - lo) * 0.5).length() + 2.0;
        let back = radius * 2.0 + 10.0;
        let eye = center + key * back;
        let view = view::look_at_mat4(eye, center, Vec3::Z);
        // Тінь найвищої точки падає далі за сферу — дальня площина з запасом на неї.
        let far = back + radius + (hi.z - lo.z).max(1.0) / key.z + 20.0;
        let proj = proj::directx::orthographic(-radius, radius, -radius, radius, 0.1, far);
        let shadow_vp = proj * view;

        // Згори: XY рамки з запасом під радіус контактної тіні.
        let margin = 25.0;
        let half = ((hi - lo).truncate() * 0.5 + margin).max(glam::Vec2::splat(5.0));
        let top_eye = Vec3::new(center.x, center.y, hi.z + 10.0);
        let near = 1.0;
        let top_far = top_eye.z - (lo.z.min(0.0) - 5.0);
        let top_view = view::look_at_mat4(top_eye, center.truncate().extend(lo.z), Vec3::Y);
        let top_proj = proj::directx::orthographic(-half.x, half.x, -half.y, half.y, near, top_far);
        let occupancy_vp = top_proj * top_view;
        (
            Self {
                shadow: uv_bias() * shadow_vp,
                occupancy: uv_bias() * occupancy_vp,
                texel_mm: 2.0 * radius / SHADOW_SIZE as f32,
                shadow_depth_mm: far - 0.1,
                occupancy_top: top_eye.z - near,
                occupancy_depth: top_far - near,
                occupancy_mm: [2.0 * half.x, 2.0 * half.y],
            },
            shadow_vp,
            occupancy_vp,
        )
    }
}

/// Що зараз у тіньових картах: перемальовуються лише при зміні.
#[derive(Clone, PartialEq)]
struct ShadowKey {
    buffer: wgpu::Buffer,
    visible: Range<u32>,
    supports: SupportView,
    bounds: [f32; 6],
    /// Матеріали (від прозорості й кольору залежить кольорова тінь).
    materials: Vec<[u32; 4]>,
}

/// Валики для одного проходу: прив’язка шматка й діапазон вершин у ньому.
pub(super) type BeadDraws<'a> = Vec<(&'a wgpu::BindGroup, Range<u32>)>;

/// Дані кадру від рендерера для основного проходу.
pub(super) struct PhotoFrame<'a> {
    /// Від ближніх шарів до дальніх.
    pub draws: BeadDraws<'a>,
    pub travel: Option<(&'a wgpu::Buffer, Range<u32>)>,
    pub decals: &'a bed::Decals,
}

/// Що потрібно для уніформ кадру й ключа тіньових карт.
pub(super) struct PhotoView<'a> {
    pub camera: &'a Camera,
    pub width: u32,
    pub height: u32,
    pub instance_buffer: Option<&'a wgpu::Buffer>,
    /// Видимі інстанси (для заокруглених торців на межах повзунків і ключа тіні).
    pub visible: Range<u32>,
    pub bounds: Option<(Vec3, Vec3)>,
    /// Зсув активної пластини, на якій лежать написи столу.
    pub bed_shift: Vec3,
    /// Видимі переміщення (ключ накопичення).
    pub travel: Range<u32>,
    /// Номер набору цілей кадру: нові цілі — новий буфер накопичення.
    pub target: u64,
    /// Скільки кадрів накопичувати (`accum::LIVE_FRAMES` чи `PNG_FRAMES`).
    pub frames: u32,
}

/// Що робити в кадрі «Фото» (`Photo::prepare`).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PhotoPlan {
    /// Тіньові карти застаріли й перемальовуються в цьому кадрі.
    pub shadows: bool,
    /// Місце кадру в накопиченні (згладжування).
    pub sample: accum::Sample,
}

/// Усе, від чого залежить кадр «Фото», без субпіксельного зсуву: доки не змінюється,
/// кадри накопичуються.
struct AccumKey {
    globals: Globals,
    decal: DecalGlobals,
    settings: PhotoSettings,
    shadow: Option<ShadowKey>,
    travel: Range<u32>,
    target: u64,
    bed: u64,
}

impl PartialEq for AccumKey {
    fn eq(&self, other: &Self) -> bool {
        bytemuck::bytes_of(&self.globals) == bytemuck::bytes_of(&other.globals)
            && bytemuck::bytes_of(&self.decal) == bytemuck::bytes_of(&other.decal)
            && self.settings == other.settings
            && self.shadow == other.shadow
            && self.travel == other.travel
            && self.target == other.target
            && self.bed == other.bed
    }
}

pub(crate) struct Photo {
    settings: PhotoSettings,
    globals: wgpu::Buffer,
    materials: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    bead_pipeline: wgpu::RenderPipeline,
    bed_pipeline: wgpu::RenderPipeline,
    floor_pipeline: wgpu::RenderPipeline,
    background_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    /// Непрозорі валики, коли є й прозорі.
    bead_opaque_pipeline: wgpu::RenderPipeline,
    /// Варіанти конвеєрів валиків з рідкісними гілками шейдера: іскри блискіток здалеку
    /// (`GLINTS` у photo.wgsl) і двоколірна нитка (`DUAL`) — звичайний і для кадру з
    /// прозорими. Будуються, лише коли в налаштуваннях з’являється Sparkle / Galaxy чи другий
    /// колір: решта пресетів так не платить ні регістрами (іскри +3–4 %, двоколірна +3.5 %
    /// кадру на 780M), ні часом входу в режим (+4 мс на модуль і два конвеєри).
    variant_pipelines: Vec<(Variant, [wgpu::RenderPipeline; 2])>,
    bead_layout: wgpu::PipelineLayout,
    /// Прозорі: колір найближчих зі змішуванням.
    clear_pipeline: wgpu::RenderPipeline,
    thickness_pipeline: wgpu::RenderPipeline,
    /// Попередній прохід: трасована глибина непрозорих валиків.
    prepass_pipeline: wgpu::RenderPipeline,
    /// Те саме для найближчих прозорих.
    clear_prepass_pipeline: wgpu::RenderPipeline,
    frame_layout: wgpu::BindGroupLayout,
    blur_frame_layout: wgpu::BindGroupLayout,
    thick_frame_layout: wgpu::BindGroupLayout,
    thickness_blur_pipeline: wgpu::RenderPipeline,
    /// Зменшення копії непрозорого кадру на рівень (`DOWNSAMPLE_WGSL`).
    down_layout: wgpu::BindGroupLayout,
    behind_frame_layout: wgpu::BindGroupLayout,
    behind_pipeline: wgpu::RenderPipeline,
    down_pipeline: wgpu::RenderPipeline,
    down_sampler: wgpu::Sampler,
    frame: Option<FrameTargets>,
    transmit_pipeline: wgpu::RenderPipeline,
    transmit_pass: wgpu::Buffer,
    transmit_bind: wgpu::BindGroup,
    transmit_view: wgpu::TextureView,
    transmit_near_view: wgpu::TextureView,
    decal_pipeline: wgpu::RenderPipeline,
    decal_globals: wgpu::Buffer,
    decal_bind: wgpu::BindGroup,
    shadow_pass: wgpu::Buffer,
    shadow_bind: wgpu::BindGroup,
    occupancy_pass: wgpu::Buffer,
    occupancy_bind: wgpu::BindGroup,
    shadow_view: wgpu::TextureView,
    occupancy_view: wgpu::TextureView,
    bed_mesh: Option<(wgpu::Buffer, u32)>,
    floor_mesh: Option<(wgpu::Buffer, u32, [f32; 4])>,
    shadow_key: Mutex<Option<ShadowKey>>,
    accum: accum::Accumulation<AccumKey>,
    accumulator: accum::Accumulator,
    /// Лічильник змін столу (ключ накопичення).
    bed_generation: u64,
    /// Камера нижче площини столу: стіл і підлога не закривають модель і перший шар.
    from_below: bool,
    /// Байти текстур і буферів режиму (оцінка VRAM).
    bytes: u64,
    bake_time: Duration,
}

/// Вихід прозорого з dual-source blending: колір і множник того, що за деталлю, на канал.
const CLEAR_DUAL_SOURCE: &str = "
struct ClearOut {
    @location(0) @blend_src(0) color: vec4<f32>,
    @location(0) @blend_src(1) transmit: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

//@early_depth_test(less_equal)
@fragment
fn fs_clear(in: BeadOut) -> ClearOut {
    let c = clear_shade(in);
    var out: ClearOut;
    out.color = vec4<f32>(tonemap(c.color) + c.behind, 1.0);
    out.transmit = vec4<f32>(c.transmit, 0.0);
    out.depth = c.depth;
    return out;
}
";

/// Зменшення вдвічі: чотири білінійні вибірки на ±1 тексель джерела (намет 4×4 текселі) —
/// на дрібних рівнях без «драбинки» блоків. Кадр — після тонмапінгу (лінійний, як у цілі).
const DOWNSAMPLE_WGSL: &str = "
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var smp: sampler;

struct DownOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_down(@builtin(vertex_index) vertex: u32) -> DownOut {
    let uv = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    var out: DownOut;
    out.clip = vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(uv.x, 1.0 - uv.y);
    return out;
}

@fragment
fn fs_down(in: DownOut) -> @location(0) vec4<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(src));
    var c = textureSampleLevel(src, smp, in.uv + vec2<f32>(-t.x, -t.y), 0.0);
    c += textureSampleLevel(src, smp, in.uv + vec2<f32>(t.x, -t.y), 0.0);
    c += textureSampleLevel(src, smp, in.uv + vec2<f32>(-t.x, t.y), 0.0);
    c += textureSampleLevel(src, smp, in.uv + vec2<f32>(t.x, t.y), 0.0);
    return vec4<f32>(c.rgb * 0.25, 1.0);
}
";

/// Біт на кожен прозорий слот; слоти без власного матеріалу беруть останній.
fn transparent_mask(materials: &[PhotoMaterial]) -> u32 {
    let last = materials.last().is_some_and(PhotoMaterial::is_transparent);
    (0..MAX_MATERIALS).fold(0, |mask, i| {
        let clear = materials.get(i).map_or(last, PhotoMaterial::is_transparent);
        mask | (u32::from(clear) << i)
    })
}

/// Ключ матеріалу для тіньових карт (бітово).
fn gpu_key(m: &PhotoMaterial) -> [u32; 4] {
    let g = GpuMaterial::from(m);
    [g.p2[3], g.p4[0], g.p4[1], g.p4[2]].map(f32::to_bits)
}

/// Збирає шейдер із частин: спільний код спереду. Валики пишуть трасовану глибину
/// (`frag_depth`), що вимикає ранній тест глибини; з `SHADER_EARLY_DEPTH_TEST` (Vulkan,
/// GLES) розкоментовується `//@early_depth_test(…)`: трасована поверхня завжди не ближча
/// за прямокутник, тож тест за глибиною прямокутника лишається раннім.
fn module(device: &wgpu::Device, label: &str, parts: &[&str]) -> wgpu::ShaderModule {
    let mut source = parts.concat();
    if device.features().contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST) {
        source = source.replace("//@early_depth_test(", "@early_depth_test(");
    }
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

fn texture_entry(binding: u32, dimension: wgpu::TextureViewDimension, sample: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: sample,
            view_dimension: dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn uniform_buffer(device: &wgpu::Device, label: &str, size: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Кубічна HDR-карта з `mips` рівнями, у яку пишуть обчислювальні шейдери.
fn cube_texture(device: &wgpu::Device, label: &str, size: u32, mips: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 6,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::Cube),
    })
}

fn cube_bytes(size: u32, mips: u32) -> u64 {
    (0..mips)
        .map(|m| u64::from((size >> m).max(1)).pow(2) * 6 * 8)
        .sum()
}

fn mip_view(texture: &wgpu::Texture, mip: u32, dimension: wgpu::TextureViewDimension) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(dimension),
        base_mip_level: mip,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

fn cube_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::Cube),
        ..Default::default()
    })
}

/// IBL з процедурної студії: оточення → mip-рівні → розмиті відблиски й опромінення.
fn bake_ibl(device: &wgpu::Device, queue: &wgpu::Queue, white_room: bool) -> (wgpu::Texture, wgpu::Texture) {
    let mut studio = include_str!("photo/env.wgsl").to_owned();
    if white_room {
        studio = studio.replace(WHITE_ROOM_OFF, "const WHITE_ROOM: bool = true;");
    }
    let shader = module(device, "photo_ibl", &[&studio, include_str!("photo/ibl.wgsl")]);
    let pipeline = |entry: &str| {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(entry),
            layout: None,
            module: &shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        })
    };
    let (env_p, down_p, pre_p, irr_p) = (
        pipeline("cs_env"),
        pipeline("cs_downsample"),
        pipeline("cs_prefilter"),
        pipeline("cs_irradiance"),
    );
    let env = cube_texture(device, "photo_env", ENV_SIZE, ENV_MIPS);
    let spec = cube_texture(device, "photo_specular", SPEC_SIZE, SPEC_MIPS);
    let irr = cube_texture(device, "photo_irradiance", IRR_SIZE, 1);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("photo_ibl"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    });
    let env_cube = cube_view(&env);
    let mut encoder = device.create_command_encoder(&Default::default());
    // Кожна диспетчеризація має власний буфер параметрів: усі вони в одному поданні.
    let params = |v: [f32; 4]| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("photo_ibl_params"),
            contents: bytemuck::cast_slice(&v),
            usage: wgpu::BufferUsages::UNIFORM,
        })
    };
    let dispatch = |encoder: &mut wgpu::CommandEncoder,
                    pipeline: &wgpu::ComputePipeline,
                    entries: &[wgpu::BindGroupEntry<'_>],
                    size: u32| {
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("photo_ibl"),
            layout: &pipeline.get_bind_group_layout(0),
            entries,
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("photo_ibl"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(size.div_ceil(8), size.div_ceil(8), 6);
    };

    let p = params([ENV_SIZE as f32, 0.0, 0.0, 0.0]);
    let target = mip_view(&env, 0, wgpu::TextureViewDimension::D2Array);
    dispatch(
        &mut encoder,
        &env_p,
        &[
            wgpu::BindGroupEntry { binding: 0, resource: p.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&target) },
        ],
        ENV_SIZE,
    );
    for mip in 1..ENV_MIPS {
        let size = (ENV_SIZE >> mip).max(1);
        let p = params([size as f32, 0.0, 0.0, 0.0]);
        let source = mip_view(&env, mip - 1, wgpu::TextureViewDimension::D2Array);
        let target = mip_view(&env, mip, wgpu::TextureViewDimension::D2Array);
        dispatch(
            &mut encoder,
            &down_p,
            &[
                wgpu::BindGroupEntry { binding: 0, resource: p.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&target) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&source) },
            ],
            size,
        );
    }
    for mip in 0..SPEC_MIPS {
        let size = (SPEC_SIZE >> mip).max(1);
        let roughness = mip as f32 / (SPEC_MIPS - 1) as f32;
        let samples = if mip == 0 { 1.0 } else { 96.0 };
        let p = params([size as f32, roughness, samples, ENV_SIZE as f32]);
        let target = mip_view(&spec, mip, wgpu::TextureViewDimension::D2Array);
        dispatch(
            &mut encoder,
            &pre_p,
            &[
                wgpu::BindGroupEntry { binding: 0, resource: p.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&target) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&env_cube) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
            size,
        );
    }
    let p = params([IRR_SIZE as f32, 0.0, 512.0, ENV_SIZE as f32]);
    let target = mip_view(&irr, 0, wgpu::TextureViewDimension::D2Array);
    dispatch(
        &mut encoder,
        &irr_p,
        &[
            wgpu::BindGroupEntry { binding: 0, resource: p.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&target) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&env_cube) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sampler) },
        ],
        IRR_SIZE,
    );
    queue.submit([encoder.finish()]);
    // Карта оточення потрібна лише для запікання: після подання її можна відпустити —
    // wgpu тримає ресурс, доки GPU не закінчить.
    (spec, irr)
}

/// Колірна ціль, яку потім читає шейдер.
fn color_texture(device: &wgpu::Device, label: &str, (width, height): (u32, u32), format: wgpu::TextureFormat) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

fn depth_texture(device: &wgpu::Device, label: &str, (width, height): (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SHADOW_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

/// Рядок env.wgsl, який вимикає білу студію каталогу ([`bake_ibl`]).
const WHITE_ROOM_OFF: &str = "const WHITE_ROOM: bool = false;";
const CATALOG_CLEAR_OFF: &str = "const CATALOG_CLEAR: bool = false;";
/// Напрямок ключового світла білої студії (`ROOM_KEY_DIR` в env.wgsl): нижче й ближче до
/// камери, ніж у звичайному «Фото», — грань до камери освітлена без різкої власної тіні.
const ROOM_KEY_LIGHT: Vec3 = Vec3::new(-0.638274, -0.749969, 0.173648);
/// Ключове й заповнювальне світло білої студії відносно звичайного «Фото».
const ROOM_KEY: f32 = 0.62;
const ROOM_FILL: f32 = 3.8;
const ROOM_EXPOSURE: f32 = 0.8;
/// М’якість тіні в білій студії: радіус вибірок відносно звичайного.
const ROOM_SHADOW_SOFT: f32 = 26.0;
/// Рядок photo.wgsl, який вимикає іскри блискіток здалеку (`Photo::ensure_variant`).
const GLINTS_OFF: &str = "const GLINTS: bool = false;";
/// Рядок photo.wgsl, який вимикає двоколірну нитку (`Photo::ensure_variant`).
const DUAL_OFF: &str = "const DUAL: bool = false;";

/// Які рідкісні гілки шейдера валиків увімкнено в конвеєрі (`variant_pipelines`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Variant {
    glints: bool,
    dual: bool,
}

impl Variant {
    fn of(materials: &[PhotoMaterial]) -> Self {
        Self {
            glints: materials.iter().any(|m| m.pattern == Pattern::Sparkle),
            dual: materials.iter().any(|m| m.shading_color2().is_some()),
        }
    }
}

/// Опис кольорового конвеєра для `render_pipeline`.
struct Spec<'a> {
    layout: &'a wgpu::PipelineLayout,
    label: &'a str,
    vs: &'a str,
    fs: &'a str,
    buffer: Option<wgpu::VertexBufferLayout<'a>>,
    topology: wgpu::PrimitiveTopology,
    depth: bool,
    coverage: bool,
}

/// Конвеєр кольорового проходу режиму (валики, стіл, підлога, фон, лінії).
fn render_pipeline(device: &wgpu::Device, shader: &wgpu::ShaderModule, s: Spec<'_>) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(s.label),
        layout: Some(s.layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(s.vs),
            compilation_options: Default::default(),
            buffers: &[s.buffer],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(s.fs),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: COLOR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: s.topology,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(s.depth),
            depth_compare: Some(if s.depth {
                wgpu::CompareFunction::GreaterEqual
            } else {
                wgpu::CompareFunction::Always
            }),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: SAMPLES,
            alpha_to_coverage_enabled: s.coverage,
            ..Default::default()
        },
        multiview_mask: None,
        cache: None,
    })
}

impl Photo {
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        toolpath_layout: &wgpu::BindGroupLayout,
        decals: &bed::Decals,
        settings: PhotoSettings,
    ) -> Self {
        let started = Instant::now();
        let (spec, irr) = bake_ibl(device, queue, settings.stage == Stage::Catalog);
        let shadow_view = depth_texture(device, "photo_shadow", (SHADOW_SIZE, SHADOW_SIZE));
        let occupancy_view = depth_texture(device, "photo_occupancy", (OCCUPANCY_SIZE, OCCUPANCY_SIZE));
        let transmit_size = (TRANSMIT_SIZE, TRANSMIT_SIZE);
        let transmit_view = color_texture(device, "photo_transmit", transmit_size, TRANSMIT_FORMAT);
        let transmit_near_view = color_texture(device, "photo_transmit_near", transmit_size, TRANSMIT_NEAR_FORMAT);
        let dual_source = device.features().contains(wgpu::Features::DUAL_SOURCE_BLENDING);

        let globals = uniform_buffer(device, "photo_globals", size_of::<Globals>());
        let materials = uniform_buffer(device, "photo_materials", size_of::<GpuMaterial>() * MAX_MATERIALS);
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                uniform_entry(1, wgpu::ShaderStages::FRAGMENT),
                texture_entry(2, wgpu::TextureViewDimension::Cube, float),
                texture_entry(3, wgpu::TextureViewDimension::Cube, float),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture_entry(5, wgpu::TextureViewDimension::D2, wgpu::TextureSampleType::Depth),
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                texture_entry(7, wgpu::TextureViewDimension::D2, wgpu::TextureSampleType::Depth),
                texture_entry(8, wgpu::TextureViewDimension::D2, float),
                texture_entry(9, wgpu::TextureViewDimension::D2, float),
            ],
        });
        let cube_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("photo_cube"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("photo_shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let (spec_view, irr_view) = (cube_view(&spec), cube_view(&irr));
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("photo"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: materials.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&spec_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&irr_view) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&cube_sampler) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&shadow_view) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(&shadow_sampler) },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&occupancy_view) },
                wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&transmit_view) },
                wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(&transmit_near_view) },
            ],
        });

        let shader = module(
            device,
            "photo",
            &[
                include_str!("photo/env.wgsl"),
                include_str!("photo/bead.wgsl"),
                include_str!("photo/photo.wgsl"),
            ],
        );
        // Група 2 валиків: товщина прозорого (0), глибина попередніх проходів непрозорих (1)
        // і прозорих (2), розмита товщина (3), копія непрозорого кадру з mip-рівнями (4).
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo_frame"),
            entries: &[
                texture_entry(0, wgpu::TextureViewDimension::D2, float),
                texture_entry(1, wgpu::TextureViewDimension::D2, wgpu::TextureSampleType::Depth),
                texture_entry(2, wgpu::TextureViewDimension::D2, wgpu::TextureSampleType::Depth),
                texture_entry(3, wgpu::TextureViewDimension::D2, float),
                texture_entry(4, wgpu::TextureViewDimension::D2, float),
                texture_entry(5, wgpu::TextureViewDimension::D2, float),
            ],
        });
        // Розмиття того, що за прозорим (`fs_behind`): глибини обох попередніх проходів і
        // копія непрозорого кадру.
        let behind_frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo_behind_blur"),
            entries: &[
                texture_entry(1, wgpu::TextureViewDimension::D2, wgpu::TextureSampleType::Depth),
                texture_entry(2, wgpu::TextureViewDimension::D2, wgpu::TextureSampleType::Depth),
                texture_entry(4, wgpu::TextureViewDimension::D2, float),
            ],
        });
        // Прохід товщини читає глибину найближчих прозорих: відстань кожного валика за нею.
        let thick_frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo_thickness"),
            entries: &[texture_entry(2, wgpu::TextureViewDimension::D2, wgpu::TextureSampleType::Depth)],
        });
        // Прохід розмиття товщини пише власну ціль, тож читає лише товщину й глибину.
        let blur_frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo_thickness_blur"),
            entries: &[
                texture_entry(0, wgpu::TextureViewDimension::D2, float),
                texture_entry(2, wgpu::TextureViewDimension::D2, wgpu::TextureSampleType::Depth),
            ],
        });
        let bead_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_beads"),
            bind_group_layouts: &[Some(&layout), Some(toolpath_layout), Some(&frame_layout)],
            ..Default::default()
        });
        // Проходи, що самі пишуть цілі кадру (глибина, товщина): без групи 2.
        let bead_plain_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_beads_plain"),
            bind_group_layouts: &[Some(&layout), Some(toolpath_layout)],
            ..Default::default()
        });
        let prepass_of = |label: &str, vs: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&bead_plain_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_bead_prepass"),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let prepass_pipeline = prepass_of("photo_bead_prepass", "vs_bead_prepass");
        let clear_prepass_pipeline = prepass_of("photo_clear_prepass", "vs_bead_clear_prepass");
        // Стіл, підлога, фон і лінії не читають траєкторію: група 1 їм не потрібна.
        let scene_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_scene"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let mesh_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
        let flat_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
        let pipeline = |s: Spec<'_>| render_pipeline(device, &shader, s);
        let mesh_layout = || wgpu::VertexBufferLayout {
            array_stride: size_of::<MeshVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &mesh_attrs,
        };
        let tri = wgpu::PrimitiveTopology::TriangleList;
        let bead_pipeline = pipeline(Spec { layout: &bead_layout, label: "photo_bead", vs: "vs_bead", fs: "fs_bead", buffer: None, topology: tri, depth: true, coverage: true });
        let bead_opaque_pipeline = pipeline(Spec { layout: &bead_layout, label: "photo_bead_opaque", vs: "vs_bead_opaque", fs: "fs_bead", buffer: None, topology: tri, depth: true, coverage: true });
        let bed_pipeline = pipeline(Spec { layout: &scene_layout, label: "photo_bed", vs: "vs_mesh", fs: "fs_bed", buffer: Some(mesh_layout()), topology: tri, depth: true, coverage: false });
        let floor = |shader, vs, fs| {
            render_pipeline(device, shader, Spec { layout: &scene_layout, label: "photo_floor", vs, fs, buffer: Some(mesh_layout()), topology: tri, depth: true, coverage: false })
        };
        // Папір каталогу трасує шляхи до вази (trace.wgsl); окремий модуль, щоб «Фото» його не збирало.
        let floor_pipeline = if settings.stage == Stage::Catalog {
            let shape = crate::specimen::shape_wgsl();
            let trace = module(
                device,
                "photo_paper",
                &[include_str!("photo/env.wgsl"), include_str!("photo/bead.wgsl"), include_str!("photo/photo.wgsl"), &shape, include_str!("photo/trace.wgsl")],
            );
            floor(&trace, "vs_paper", "fs_paper")
        } else {
            floor(&shader, "vs_mesh", "fs_floor")
        };
        let background_pipeline = pipeline(Spec { layout: &scene_layout, label: "photo_background", vs: "vs_screen", fs: "fs_background", buffer: None, topology: tri, depth: false, coverage: false });
        let line_pipeline = pipeline(Spec {
            layout: &scene_layout,
            label: "photo_lines",
            vs: "vs_line",
            fs: "fs_line",
            buffer: Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<FlatVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &flat_attrs,
            }),
            topology: wgpu::PrimitiveTopology::LineList,
            depth: true,
            coverage: false,
        });

        // Тіньові проходи: лише глибина, стандартна (не обернена), з нахиловим зсувом.
        let pass_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo_shadow_pass"),
            // Прохід читає й фрагментний шейдер: трасування капсули валика (bead.wgsl).
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT), uniform_entry(1, wgpu::ShaderStages::FRAGMENT)],
        });
        let shadow_shader = module(
            device,
            "photo_shadow",
            &[include_str!("photo/bead.wgsl"), include_str!("photo/shadow.wgsl")],
        );
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_shadow"),
            bind_group_layouts: &[Some(&pass_layout), Some(toolpath_layout)],
            ..Default::default()
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("photo_shadow"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_shadow"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: SHADOW_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 1.5,
                    clamp: 0.0,
                },
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let pass = |label| {
            let buffer = uniform_buffer(device, label, size_of::<ShadowPass>());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &pass_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: materials.as_entire_binding() },
                ],
            });
            (buffer, bind)
        };
        let (shadow_pass, shadow_bind) = pass("photo_shadow_pass");
        let (occupancy_pass, occupancy_bind) = pass("photo_occupancy_pass");
        let (transmit_pass, transmit_bind) = pass("photo_transmit_pass");
        // Пропускання: оптична густина додається, найдальша (альфа) і найближча глибини —
        // максимум і мінімум.
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let extreme = |operation| wgpu::BlendComponent { operation, ..add };
        let transmit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("photo_transmit"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_transmit"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_transmit"),
                compilation_options: Default::default(),
                targets: &[
                    Some(wgpu::ColorTargetState {
                        format: TRANSMIT_FORMAT,
                        blend: Some(wgpu::BlendState { color: add, alpha: extreme(wgpu::BlendOperation::Max) }),
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                    Some(wgpu::ColorTargetState {
                        format: TRANSMIT_NEAR_FORMAT,
                        blend: Some(wgpu::BlendState {
                            color: extreme(wgpu::BlendOperation::Min),
                            alpha: extreme(wgpu::BlendOperation::Min),
                        }),
                        write_mask: wgpu::ColorWrites::RED,
                    }),
                ],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // Прозорі. Модуль із dual-source — лише коли пристрій його вміє (директива `enable`
        // інакше не скомпілюється).
        let mut clear = include_str!("photo/clear.wgsl").to_owned();
        if settings.stage == Stage::Catalog {
            clear = clear.replace(CATALOG_CLEAR_OFF, "const CATALOG_CLEAR: bool = true;");
        }
        let clear_parts = [
            include_str!("photo/env.wgsl"),
            include_str!("photo/bead.wgsl"),
            include_str!("photo/photo.wgsl"),
            clear.as_str(),
        ];
        let clear_shader = if dual_source {
            let mut parts = vec!["enable dual_source_blending;\n"];
            parts.extend(clear_parts);
            parts.push(CLEAR_DUAL_SOURCE);
            module(device, "photo_clear", &parts)
        } else {
            module(device, "photo_clear", &clear_parts)
        };
        let clear_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_clear"),
            bind_group_layouts: &[Some(&layout), Some(toolpath_layout), Some(&frame_layout)],
            ..Default::default()
        });
        struct Clear<'a> {
            label: &'a str,
            layout: &'a wgpu::PipelineLayout,
            vs: &'a str,
            fs: &'a str,
            target: wgpu::ColorTargetState,
            depth: Option<(bool, wgpu::CompareFunction)>,
            samples: u32,
        }
        let clear_pipeline_of = |c: Clear<'_>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(c.label),
                layout: Some(c.layout),
                vertex: wgpu::VertexState {
                    module: &clear_shader,
                    entry_point: Some(c.vs),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &clear_shader,
                    entry_point: Some(c.fs),
                    compilation_options: Default::default(),
                    targets: &[Some(c.target)],
                }),
                primitive: Default::default(),
                depth_stencil: c.depth.map(|(write, compare)| wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(write),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: c.samples, ..Default::default() },
                multiview_mask: None,
                cache: None,
            })
        };
        let frame_target = |blend, write_mask| wgpu::ColorTargetState { format: COLOR_FORMAT, blend, write_mask };
        let thick_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_thickness"),
            bind_group_layouts: &[Some(&layout), Some(toolpath_layout), Some(&thick_frame_layout)],
            ..Default::default()
        });
        let thickness_pipeline = clear_pipeline_of(Clear {
            label: "photo_thickness",
            layout: &thick_layout,
            vs: "vs_thick",
            fs: "fs_thick",
            target: wgpu::ColorTargetState {
                format: THICKNESS_FORMAT,
                blend: Some(wgpu::BlendState { color: add, alpha: add }),
                write_mask: wgpu::ColorWrites::RED | wgpu::ColorWrites::GREEN,
            },
            depth: None,
            samples: 1,
        });
        let blur_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_thickness_blur"),
            bind_group_layouts: &[Some(&layout), None, Some(&blur_frame_layout)],
            ..Default::default()
        });
        let thickness_blur_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("photo_thickness_blur"),
            layout: Some(&blur_layout),
            vertex: wgpu::VertexState {
                module: &clear_shader,
                entry_point: Some("vs_screen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &clear_shader,
                entry_point: Some("fs_thick_blur"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: THICKNESS_BLUR_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::RED,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        // Зменшення копії непрозорого кадру (mip-рівні того, що за прозорим).
        let down_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo_behind"),
            entries: &[
                texture_entry(0, wgpu::TextureViewDimension::D2, float),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let down_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("photo_behind"),
            source: wgpu::ShaderSource::Wgsl(DOWNSAMPLE_WGSL.into()),
        });
        let down_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_behind"),
            bind_group_layouts: &[Some(&down_layout)],
            ..Default::default()
        });
        let down_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("photo_behind"),
            layout: Some(&down_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &down_shader,
                entry_point: Some("vs_down"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &down_shader,
                entry_point: Some("fs_down"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: BEHIND_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let down_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("photo_behind"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let behind_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("photo_behind_blur"),
            bind_group_layouts: &[Some(&layout), None, Some(&behind_frame_layout)],
            ..Default::default()
        });
        let behind_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("photo_behind_blur"),
            layout: Some(&behind_layout),
            vertex: wgpu::VertexState {
                module: &clear_shader,
                entry_point: Some("vs_screen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &clear_shader,
                entry_point: Some("fs_behind"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: BEHIND_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // Лише найближча прозора поверхня: попередній прохід відкидає дальні валики, а
        // запис глибини — дальній, що лишився в межах допуску (канавка) й прийшов пізніше.
        let clear_blend = if dual_source {
            let over = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::Src1,
                operation: wgpu::BlendOperation::Add,
            };
            wgpu::BlendState { color: over, alpha: over }
        } else {
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING
        };
        let clear_pipeline = clear_pipeline_of(Clear {
            label: "photo_clear",
            layout: &clear_layout,
            vs: "vs_bead_clear",
            fs: if dual_source { "fs_clear" } else { "fs_clear_alpha" },
            target: frame_target(Some(clear_blend), wgpu::ColorWrites::ALL),
            depth: Some((true, wgpu::CompareFunction::GreaterEqual)),
            samples: SAMPLES,
        });

        // Написи столу — тим самим шейдером, що в Preview, але у свою прив’язку globals
        // (матриця зсунута на активну пластину, яскравість приглушена).
        let decal_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("photo_decals"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT)],
        });
        let decal_pipeline = decals.pipeline(device, &decal_layout);
        let decal_globals = uniform_buffer(device, "photo_decals", size_of::<DecalGlobals>());
        let decal_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("photo_decals"),
            layout: &decal_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: decal_globals.as_entire_binding() }],
        });

        let bytes = cube_bytes(SPEC_SIZE, SPEC_MIPS)
            + cube_bytes(IRR_SIZE, 1)
            + u64::from(SHADOW_SIZE).pow(2) * 4
            + u64::from(OCCUPANCY_SIZE).pow(2) * 4
            + u64::from(TRANSMIT_SIZE).pow(2) * (8 + 2)
            + (size_of::<Globals>() + size_of::<GpuMaterial>() * MAX_MATERIALS) as u64;
        // Чекаємо запікання: вхід у режим — одноразова пауза в кілька мс, а час потрібен для
        // звіту продуктивності.
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mut photo = Self {
            settings: settings.clone(),
            globals,
            materials,
            bind_group,
            bead_pipeline,
            bed_pipeline,
            floor_pipeline,
            background_pipeline,
            line_pipeline,
            shadow_pipeline,
            bead_opaque_pipeline,
            variant_pipelines: Vec::new(),
            bead_layout,
            clear_pipeline,
            thickness_pipeline,
            prepass_pipeline,
            clear_prepass_pipeline,
            frame_layout,
            blur_frame_layout,
            thick_frame_layout,
            thickness_blur_pipeline,
            down_layout,
            behind_frame_layout,
            behind_pipeline,
            down_pipeline,
            down_sampler,
            frame: None,
            transmit_pipeline,
            transmit_pass,
            transmit_bind,
            transmit_view,
            transmit_near_view,
            decal_pipeline,
            decal_globals,
            decal_bind,
            shadow_pass,
            shadow_bind,
            occupancy_pass,
            occupancy_bind,
            shadow_view,
            occupancy_view,
            bed_mesh: None,
            floor_mesh: None,
            shadow_key: Mutex::new(None),
            accum: accum::Accumulation::default(),
            accumulator: accum::Accumulator::new(device),
            bed_generation: 0,
            from_below: false,
            bytes,
            bake_time: started.elapsed(),
        };
        photo.write_materials(queue);
        photo.ensure_variant(device);
        photo
    }

    /// Будує конвеєри з рідкісними гілками (`variant_pipelines`), коли в кадрі з’явилися
    /// блискітки чи двоколірна нитка.
    fn ensure_variant(&mut self, device: &wgpu::Device) {
        let want = Variant::of(&self.settings.materials);
        if want == Variant::default() || self.variant_pipelines.iter().any(|(v, _)| *v == want) {
            return;
        }
        // Окремий модуль зі сталими, а не override-константи: з override naga переобробляє
        // модуль для кожного конвеєра, і вхід у режим дорожчав на 6 мс усім.
        let mut photo = include_str!("photo/photo.wgsl").to_owned();
        if want.glints {
            photo = photo.replace(GLINTS_OFF, "const GLINTS: bool = true;");
        }
        if want.dual {
            photo = photo.replace(DUAL_OFF, "const DUAL: bool = true;");
        }
        let shader = module(device, "photo_variant", &[include_str!("photo/env.wgsl"), include_str!("photo/bead.wgsl"), &photo]);
        let variant = |label, vs| {
            render_pipeline(
                device,
                &shader,
                Spec {
                    layout: &self.bead_layout,
                    label,
                    vs,
                    fs: "fs_bead",
                    buffer: None,
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    depth: true,
                    coverage: true,
                },
            )
        };
        let pipelines = [variant("photo_bead_variant", "vs_bead"), variant("photo_bead_opaque_variant", "vs_bead_opaque")];
        self.variant_pipelines.push((want, pipelines));
    }

    pub(super) fn bake_time(&self) -> Duration {
        self.bake_time
    }

    /// Оцінка VRAM ресурсів режиму, байти (без цілей кадру — вони спільні з Preview).
    pub(super) fn bytes(&self) -> u64 {
        self.bytes
            + self.frame.as_ref().map_or(0, |f| {
                let pixels = u64::from(f.size.0) * u64::from(f.size.1);
                // Усі на півроздільності: глибини по 4 байти, товщина (2 × f16), розмита (f16),
                // копія кадру (4 × f16) з mip-рівнями (+1/3) і розмите за прозорим (4 × f16).
                pixels * 4 + if f.thickness.is_some() { pixels * (4 + 4 + 2 + 8 * 4 / 3 + 8) } else { 0 }
            })
            + self.bed_mesh.as_ref().map_or(0, |m| m.0.size())
            + self.floor_mesh.as_ref().map_or(0, |m| m.0.size())
    }

    pub(super) fn settings(&self) -> &PhotoSettings {
        &self.settings
    }

    pub(super) fn set_settings(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, settings: PhotoSettings) {
        if settings == self.settings {
            return;
        }
        self.settings = settings;
        self.write_materials(queue);
        self.ensure_variant(device);
    }

    /// Біт на кожен прозорий слот (`Segment::tool`); слоти без власного матеріалу беруть
    /// останній (як `write_materials`).
    fn transparent_mask(&self) -> u32 {
        transparent_mask(&self.settings.materials)
    }

    /// Чи є в кадрі прозорі (окремі проходи товщини й пропускання).
    pub(super) fn has_transparent(&self) -> bool {
        self.transparent_mask() != 0
    }

    /// Цілі кадру під розмір (див. [`FrameTargets`]); товщина — лише з прозорими.
    fn ensure_frame(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let size = (width.div_ceil(2).max(1), height.div_ceil(2).max(1));
        let transparent = self.has_transparent();
        if self.frame.as_ref().is_some_and(|f| f.size == size && f.thickness.is_some() == transparent) {
            return;
        }
        let depth = |label: &str, (width, height): (u32, u32)| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: DEPTH_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default())
        };
        let prepass = depth("photo_prepass", size);
        let clear_prepass = transparent.then(|| depth("photo_clear_prepass", size));
        // Товщина — теж на півроздільності, як і раніше.
        let thickness = transparent.then(|| color_texture(device, "photo_thickness", size, THICKNESS_FORMAT));
        let thickness_blur = transparent.then(|| color_texture(device, "photo_thickness_blur", size, THICKNESS_BLUR_FORMAT));
        let placeholder = color_texture(device, "photo_thickness_none", (1, 1), THICKNESS_FORMAT);
        let behind_texture = transparent.then(|| {
            let levels = BEHIND_LEVELS.min(32 - size.0.min(size.1).max(1).leading_zeros());
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("photo_behind"),
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: BEHIND_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        });
        let behind_all = behind_texture.as_ref().map(|t| t.create_view(&Default::default()));
        let behind_blur = transparent.then(|| color_texture(device, "photo_behind_blur", size, BEHIND_FORMAT));
        let behind_placeholder = color_texture(device, "photo_behind_none", (1, 1), BEHIND_FORMAT);
        let behind = behind_texture.as_ref().map(|t| {
            let levels: Vec<wgpu::TextureView> = (0..t.mip_level_count())
                .map(|mip| mip_view(t, mip, wgpu::TextureViewDimension::D2))
                .collect();
            let binds = levels[..levels.len() - 1]
                .iter()
                .map(|view| {
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("photo_behind"),
                        layout: &self.down_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.down_sampler) },
                        ],
                    })
                })
                .collect();
            Behind { levels, binds }
        });
        let placeholder_depth = depth("photo_clear_prepass_none", (1, 1));
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("photo_frame"),
            layout: &self.frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(thickness.as_ref().unwrap_or(&placeholder)),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&prepass) },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(clear_prepass.as_ref().unwrap_or(&placeholder_depth)),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(thickness_blur.as_ref().unwrap_or(&placeholder)),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(behind_all.as_ref().unwrap_or(&behind_placeholder)),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(behind_blur.as_ref().unwrap_or(&behind_placeholder)),
                },
            ],
        });
        let behind_bind = behind_all.as_ref().zip(clear_prepass.as_ref()).map(|(all, clear)| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("photo_behind_blur"),
                layout: &self.behind_frame_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&prepass) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(clear) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(all) },
                ],
            })
        });
        let blur_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("photo_thickness_blur"),
            layout: &self.blur_frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(thickness.as_ref().unwrap_or(&placeholder)),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(clear_prepass.as_ref().unwrap_or(&placeholder_depth)),
                },
            ],
        });
        let thick_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("photo_thickness"),
            layout: &self.thick_frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(clear_prepass.as_ref().unwrap_or(&placeholder_depth)),
            }],
        });
        self.frame = Some(FrameTargets {
            size,
            prepass,
            clear_prepass,
            thickness,
            thickness_blur,
            behind,
            behind_blur,
            behind_bind,
            bind,
            blur_bind,
            thick_bind,
        });
    }

    fn write_materials(&self, queue: &wgpu::Queue) {
        let fallback = self.settings.materials.last().copied().unwrap_or_default();
        let data: Vec<GpuMaterial> = (0..MAX_MATERIALS)
            .map(|i| GpuMaterial::from(self.settings.materials.get(i).unwrap_or(&fallback)))
            .collect();
        queue.write_buffer(&self.materials, 0, bytemuck::cast_slice(&data));
    }

    /// Модель столу активної пластини (як у Preview) зі зсувом `offset`.
    pub(super) fn set_bed(&mut self, device: &wgpu::Device, body: &Mesh, offset: Vec3) {
        let vertices: Vec<MeshVertex> = body
            .positions
            .iter()
            .zip(&body.normals)
            .map(|(p, n)| MeshVertex {
                pos: (Vec3::from(*p) + offset).to_array(),
                normal: *n,
            })
            .collect();
        self.bed_generation += 1;
        self.bed_mesh = (!vertices.is_empty()).then(|| {
            (
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("photo_bed"),
                    contents: bytemuck::cast_slice(&vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
                vertices.len() as u32,
            )
        });
    }

    /// Підлога під рамкою траєкторії: квадрат, що далі зливається з фоном.
    fn ensure_floor(&mut self, device: &wgpu::Device, bounds: Option<(Vec3, Vec3)>) -> [f32; 4] {
        let (lo, hi) = bounds.unwrap_or((Vec3::ZERO, Vec3::new(crate::BED_SIZE, crate::BED_SIZE, 0.0)));
        let center = (lo + hi) * 0.5;
        let size = (hi - lo).truncate().max_element().max(20.0);
        let fade = size * 3.0 + 150.0;
        let key = [center.x, center.y, -0.01, fade];
        if self.floor_mesh.as_ref().is_some_and(|f| f.2 == key) {
            return key;
        }
        let r = fade * 1.2;
        let corner = |x: f32, y: f32| MeshVertex {
            pos: [center.x + x * r, center.y + y * r, key[2]],
            normal: [0.0, 0.0, 1.0],
        };
        let quad = [
            corner(-1., -1.),
            corner(1., -1.),
            corner(1., 1.),
            corner(-1., -1.),
            corner(1., 1.),
            corner(-1., 1.),
        ];
        self.floor_mesh = Some((
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("photo_floor"),
                contents: bytemuck::cast_slice(&quad),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            6,
            key,
        ));
        key
    }

    /// Готує уніформи кадру (і за потреби підлогу) — до кодування: чи перемальовувати
    /// тіньові карти й місце кадру в накопиченні (субпіксельний зсув проєкції).
    pub(super) fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: &PhotoView<'_>) -> PhotoPlan {
        let floor = self.ensure_floor(device, frame.bounds);
        self.ensure_frame(device, frame.width, frame.height);
        let mask = self.transparent_mask();
        let aspect = frame.width as f32 / frame.height.max(1) as f32;
        let view_proj = frame.camera.view_proj(aspect);
        let eye = frame.camera.eye();
        self.from_below = eye.z < 0.0;
        let (lo, hi) = frame
            .bounds
            .map(|(lo, hi)| (lo - Vec3::new(1.0, 1.0, 0.5), hi + Vec3::splat(1.0)))
            .unwrap_or((Vec3::ZERO, Vec3::new(crate::BED_SIZE, crate::BED_SIZE, 1.0)));
        let room = self.settings.stage == Stage::Catalog;
        let light = if room { ROOM_KEY_LIGHT } else { KEY_LIGHT };
        let (rig, shadow_vp, occupancy_vp) = LightRig::new(lo, hi, light);
        let visible_last = frame.visible.end.saturating_sub(1);
        let view = [
            self.settings.supports.code(),
            frame.visible.start,
            visible_last,
            match self.settings.stage {
                Stage::Floor => 0,
                Stage::Bed => 1,
                Stage::Catalog => 2,
            },
        ];
        let mut globals = Globals {
            view_proj: view_proj.to_cols_array_2d(),
            // w — мм на одиницю глибини тіньової карти (залишено: раніше звідси брався
            // шлях проти світла для `thin_glow`; тепер товщина — атрибут валика з CPU).
            eye: [eye.x, eye.y, eye.z, rig.shadow_depth_mm],
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            shadow: rig.shadow.to_cols_array_2d(),
            occupancy: rig.occupancy.to_cols_array_2d(),
            light: [light.x, light.y, light.z, if room { KEY_INTENSITY * ROOM_KEY / ROOM_FILL } else { KEY_INTENSITY }],
            light_color: if room {
                [KEY_COLOR[0] * ROOM_FILL, KEY_COLOR[1] * ROOM_FILL, KEY_COLOR[2] * ROOM_FILL, ENV_INTENSITY]
            } else {
                [KEY_COLOR[0], KEY_COLOR[1], KEY_COLOR[2], ENV_INTENSITY]
            },
            view,
            floor,
            params: [
                self.settings.exposure * if room { ROOM_EXPOSURE } else { 1.0 },
                if room { ROOM_SHADOW_SOFT } else { 1.0 } / SHADOW_SIZE as f32,
                rig.texel_mm * if room { ROOM_SHADOW_SOFT * 0.5 } else { 1.0 },
                rig.occupancy_top,
            ],
            params2: [rig.occupancy_depth, rig.occupancy_mm[0], rig.occupancy_mm[1], 0.0],
            bed_color: [0.05, 0.05, 0.056, 0.55],
            clear: [mask, 0, 0, 0],
            screen: [
                1.0 / frame.width.max(1) as f32,
                1.0 / frame.height.max(1) as f32,
                frame.height as f32 * 0.5 / (frame.camera.fov_deg.to_radians() * 0.5).tan(),
                self.clear_blur_slope(),
            ],
        };
        let mut decal = DecalGlobals {
            view_proj: (view_proj * Mat4::from_translation(-frame.bed_shift)).to_cols_array_2d(),
            // w — яскравість написів: вони не освітлюються, тож приглушені під тонмапінг.
            eye: [eye.x, eye.y, eye.z, 0.45],
        };
        let key = frame.instance_buffer.map(|buffer| ShadowKey {
            buffer: buffer.clone(),
            visible: frame.visible.clone(),
            supports: self.settings.supports,
            bounds: [lo.x, lo.y, lo.z, hi.x, hi.y, hi.z],
            materials: self.settings.materials.iter().map(gpu_key).collect(),
        });
        let sample = self.accum.next(
            AccumKey {
                globals,
                decal,
                settings: self.settings.clone(),
                shadow: key.clone(),
                travel: frame.travel.clone(),
                target: frame.target,
                bed: self.bed_generation,
            },
            frame.frames,
        );
        // Номер кадру накопичення — поворот вибірок розмиття прозорих (clear.wgsl); поза
        // ключем накопичення, як і зсув.
        globals.params2[3] = sample.index as f32;
        if sample.index > 0 {
            // Зсув у пікселях → NDC; той самий для валиків, попереднього проходу, фону й написів.
            let [jx, jy] = sample.jitter;
            let shift = Mat4::from_translation(Vec3::new(
                2.0 * jx / frame.width.max(1) as f32,
                2.0 * jy / frame.height.max(1) as f32,
                0.0,
            ));
            let jittered = shift * view_proj;
            globals.view_proj = jittered.to_cols_array_2d();
            globals.inv_view_proj = jittered.inverse().to_cols_array_2d();
            decal.view_proj = (jittered * Mat4::from_translation(-frame.bed_shift)).to_cols_array_2d();
        }
        queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
        queue.write_buffer(&self.decal_globals, 0, bytemuck::bytes_of(&decal));

        let mut current = self.shadow_key.lock().unwrap_or_else(|e| e.into_inner());
        if *current == key && key.is_some() {
            return PhotoPlan { shadows: false, sample };
        }
        *current = key;
        let pass = |vp: Mat4, dir: Vec3, beads: u32| ShadowPass {
            view_proj: vp.to_cols_array_2d(),
            dir: [dir.x, dir.y, dir.z, 1.0],
            view,
            pick: [beads, mask, 0, 0],
        };
        // З прозорими тіньова карта — лише від непрозорих; прозорі дають карту пропускання.
        // Карта висот (контактна тінь, затінення формою) — теж: прозоре небо майже не закриває,
        // і картка під прозорою пластиною 1 мм лишалась у «тіні» до −70 % розсіяного світла
        // (контраст візерунка крізь неї — 0.16 від прямого проти 0.47 на фото).
        let shadow_beads = if mask == 0 { BEADS_ALL } else { BEADS_OPAQUE };
        // У каталозі карта висот — лише контактна тінь на папері: прозора ваза її теж кидає.
        let contact_beads = if room { BEADS_ALL } else { shadow_beads };
        queue.write_buffer(&self.shadow_pass, 0, bytemuck::bytes_of(&pass(shadow_vp, light, shadow_beads)));
        queue.write_buffer(&self.occupancy_pass, 0, bytemuck::bytes_of(&pass(occupancy_vp, Vec3::Z, contact_beads)));
        queue.write_buffer(&self.transmit_pass, 0, bytemuck::bytes_of(&pass(shadow_vp, light, BEADS_CLEAR)));
        PhotoPlan { shadows: true, sample }
    }

    /// Чи картинка ще «доводиться»: камера й сцена не змінились, а накопичено менше за
    /// `frames` кадрів. Застосунок тоді подає наступний кадр сам, без вводу.
    pub(super) fn refining(&self, frames: u32) -> bool {
        self.accum.refining(frames)
    }

    /// Наступний кадр почне накопичення заново (знімок замінив цілі кадру).
    pub(super) fn reset_accumulation(&mut self) {
        self.accum.reset();
    }

    /// Після основного проходу: додати розв’язаний кадр `frame` у буфер `accum` і з другого
    /// кадру показати середнє.
    pub(super) fn encode_accumulate(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::TextureView, accum: &wgpu::TextureView, plan: PhotoPlan) {
        self.accumulator.encode(device, encoder, frame, accum, plan.sample);
    }

    /// Тіньова карта й карта висот (лише коли змінились траєкторія, видимі шари чи підтримки).
    pub(super) fn encode_shadows(&self, encoder: &mut wgpu::CommandEncoder, draws: &BeadDraws<'_>) {
        for (view, bind) in [
            (&self.shadow_view, &self.shadow_bind),
            (&self.occupancy_view, &self.occupancy_bind),
        ] {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("photo_shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.shadow_pipeline);
            pass.set_bind_group(0, bind, &[]);
            for (chunk, range) in draws {
                pass.set_bind_group(1, *chunk, &[]);
                pass.draw(range.clone(), 0..1);
            }
        }
        if !self.has_transparent() {
            return;
        }
        let target = |view, clear| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear), store: wgpu::StoreOp::Store },
            })
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("photo_transmit"),
            color_attachments: &[
                target(&self.transmit_view, wgpu::Color::TRANSPARENT),
                target(&self.transmit_near_view, wgpu::Color::WHITE),
            ],
            ..Default::default()
        });
        pass.set_pipeline(&self.transmit_pipeline);
        pass.set_bind_group(0, &self.transmit_bind, &[]);
        for (chunk, range) in draws {
            pass.set_bind_group(1, *chunk, &[]);
            pass.draw(range.clone(), 0..1);
        }
    }

    /// Попередні проходи (щокадру, перед основним): трасована глибина найближчих непрозорих
    /// і (з прозорими) найближчих прозорих валиків. Основний прохід за ними відкидає закриті
    /// валики до затінення (`hidden_in`). Усі слоти прозорі — непрозорий порожній, лише
    /// очищається.
    pub(super) fn encode_prepass(&self, encoder: &mut wgpu::CommandEncoder, draws: &BeadDraws<'_>) {
        let Some(frame) = &self.frame else {
            return;
        };
        let passes = [(Some(&frame.prepass), &self.prepass_pipeline), (frame.clear_prepass.as_ref(), &self.clear_prepass_pipeline)];
        for (view, pipeline) in passes {
            let Some(view) = view else { continue };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("photo_prepass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if std::ptr::eq(pipeline, &self.prepass_pipeline) && self.transparent_mask() == u32::MAX {
                continue;
            }
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            for (chunk, range) in draws {
                pass.set_bind_group(1, *chunk, &[]);
                pass.draw(range.clone(), 0..1);
            }
        }
    }

    /// Розмиття того, що видно крізь стінку прозорого: мм радіуса плями на мм відстані від
    /// стінки, від прозорості першого прозорого слота (кілька прозорих слотів з різною
    /// прозорістю ділять одне значення).
    fn clear_blur_slope(&self) -> f32 {
        self.settings
            .materials
            .iter()
            .find(|m| m.is_transparent())
            .map_or(0.0, |m| BLUR_SLOPE * (1.0 - m.clarity.clamp(0.0, 1.0)))
    }

    /// Товщина прозорого вздовж променів ока (перед основним проходом, щокадру; після
    /// попередніх проходів — розмиття бере відстань із глибини найближчих прозорих).
    pub(super) fn encode_thickness(&self, encoder: &mut wgpu::CommandEncoder, draws: &BeadDraws<'_>) {
        let Some(frame) = self.frame.as_ref() else {
            return;
        };
        let Some(view) = frame.thickness.as_ref() else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("photo_thickness"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.thickness_pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_bind_group(2, &frame.thick_bind, &[]);
        for (chunk, range) in draws {
            pass.set_bind_group(1, *chunk, &[]);
            pass.draw(range.clone(), 0..1);
        }
        drop(pass);
        let Some(blurred) = frame.thickness_blur.as_ref().filter(|_| self.clear_blur_slope() > 0.0) else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("photo_thickness_blur"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: blurred,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.thickness_blur_pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_bind_group(2, &frame.blur_bind, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Чи кадр малюється двома проходами: з прозорими спершу непрозоре (фон, стіл, непрозорі
    /// валики), потім його копія з mip-рівнями ([`Self::encode_behind`]), потім прозорі
    /// ([`Self::draw_clear`]) — вони беруть з копії те, що за ними, розмите. Без прозорих —
    /// один прохід, як і раніше.
    pub(super) fn split_pass(&self) -> bool {
        self.has_transparent() && self.frame.as_ref().is_some_and(|f| f.behind.is_some())
    }

    /// Основний прохід у вже відкритий render pass рендерера; з [`Self::split_pass`] — лише
    /// непрозора частина.
    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, frame: &PhotoFrame<'_>) {
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_pipeline(&self.background_pipeline);
        pass.draw(0..3, 0..1);

        match self.settings.stage {
            // Непрозорий стіл знизу — чорна плита на весь кадр (у «Шарах» він напівпрозорий).
            Stage::Bed | Stage::Floor if self.from_below => {}
            Stage::Bed => {
                if let Some((buffer, count)) = &self.bed_mesh {
                    pass.set_pipeline(&self.bed_pipeline);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..*count, 0..1);
                }
                pass.set_bind_group(0, &self.decal_bind, &[]);
                frame.decals.draw_with(pass, &self.decal_pipeline, false);
                pass.set_bind_group(0, &self.bind_group, &[]);
            }
            Stage::Floor | Stage::Catalog => {
                if let Some((buffer, count, _)) = &self.floor_mesh {
                    pass.set_pipeline(&self.floor_pipeline);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..*count, 0..1);
                }
            }
        }

        let targets = self.frame.as_ref();
        let clear = targets.filter(|f| f.thickness.is_some() && self.has_transparent());
        if let Some(targets) = targets {
            pass.set_bind_group(2, &targets.bind, &[]);
        }
        if !frame.draws.is_empty() && targets.is_some() {
            let want = Variant::of(&self.settings.materials);
            let variant = self.variant_pipelines.iter().find(|(v, _)| *v == want).map(|(_, p)| p);
            pass.set_pipeline(match (clear.is_some(), variant) {
                (true, Some([_, opaque])) => opaque,
                (false, Some([bead, _])) => bead,
                (true, None) => &self.bead_opaque_pipeline,
                (false, None) => &self.bead_pipeline,
            });
            for (chunk, range) in &frame.draws {
                pass.set_bind_group(1, *chunk, &[]);
                pass.draw(range.clone(), 0..1);
            }
        }
        if !self.split_pass() {
            self.draw_clear(pass, frame);
        }
    }

    /// Прозорі валики й переміщення: з [`Self::split_pass`] — у другий прохід, після копії
    /// непрозорого кадру.
    pub(super) fn draw_clear(&self, pass: &mut wgpu::RenderPass<'_>, frame: &PhotoFrame<'_>) {
        pass.set_bind_group(0, &self.bind_group, &[]);
        let targets = self.frame.as_ref();
        if let Some(targets) = targets {
            pass.set_bind_group(2, &targets.bind, &[]);
        }
        let clear = targets.filter(|f| f.thickness.is_some() && self.has_transparent());
        if clear.is_some() && !frame.draws.is_empty() {
            // Колір лише найближчих прозорих (попередній прохід): інакше дальній валик,
            // намальований раніше за ближчий, змішався б двічі.
            pass.set_pipeline(&self.clear_pipeline);
            for (chunk, range) in &frame.draws {
                pass.set_bind_group(1, *chunk, &[]);
                pass.draw(range.clone(), 0..1);
            }
        }
        if self.settings.travel
            && let Some((buffer, range)) = &frame.travel
            && !range.is_empty()
        {
            pass.set_pipeline(&self.line_pipeline);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(range.clone(), 0..1);
        }
    }

    /// Копія розв’язаного непрозорого кадру `resolved` у mip-рівні (півроздільність і далі
    /// вдвічі) і те, що за прозорим, розмите (`fs_behind`): між двома проходами
    /// [`Self::split_pass`].
    pub(super) fn encode_behind(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, resolved: &wgpu::TextureView) {
        let Some(frame) = self.frame.as_ref() else {
            return;
        };
        let (Some(behind), Some(blurred), Some(bind)) = (frame.behind.as_ref(), frame.behind_blur.as_ref(), frame.behind_bind.as_ref()) else {
            return;
        };
        let first = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("photo_behind_frame"),
            layout: &self.down_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(resolved) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.down_sampler) },
            ],
        });
        for (i, target) in behind.levels.iter().enumerate() {
            let source = if i == 0 { &first } else { &behind.binds[i - 1] };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("photo_behind"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.down_pipeline);
            pass.set_bind_group(0, source, &[]);
            pass.draw(0..3, 0..1);
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("photo_behind_blur"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: blurred,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.behind_pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_bind_group(2, bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ensure_variant` вмикає іскри й двоколірну нитку заміною рядків: кожен має бути в
    /// photo.wgsl рівно один раз.
    #[test]
    fn glints_switch_is_in_shader() {
        assert_eq!(include_str!("photo/photo.wgsl").matches(GLINTS_OFF).count(), 1);
        assert_eq!(include_str!("photo/photo.wgsl").matches(DUAL_OFF).count(), 1);
        assert_eq!(include_str!("photo/clear.wgsl").matches(CATALOG_CLEAR_OFF).count(), 1);
    }

    #[test]
    fn light_rig_maps_bounds_inside_both_maps() {
        let (lo, hi) = (Vec3::new(100.0, 90.0, 0.0), Vec3::new(160.0, 150.0, 80.0));
        let (rig, _, _) = LightRig::new(lo, hi, KEY_LIGHT);
        for i in 0..8 {
            let p = Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            );
            let s = rig.shadow.project_point3(p);
            assert!(s.x > 0.0 && s.x < 1.0 && s.y > 0.0 && s.y < 1.0 && s.z > 0.0 && s.z < 1.0, "{s}");
            let o = rig.occupancy.project_point3(p);
            assert!(o.x > 0.0 && o.x < 1.0 && o.y > 0.0 && o.y < 1.0 && o.z > 0.0 && o.z < 1.0, "{o}");
            // Глибина карти висот відновлює висоту точки.
            let z = rig.occupancy_top - o.z * rig.occupancy_depth;
            assert!((z - p.z).abs() < 1e-2, "{z} ≠ {}", p.z);
        }
        // Тінь верхньої точки на підлозі теж у межах карти (і не за дальньою площиною).
        let top = Vec3::new(130.0, 120.0, 80.0);
        let on_floor = top - KEY_LIGHT * (top.z / KEY_LIGHT.z);
        let s = rig.shadow.project_point3(on_floor);
        assert!(s.z < 1.0 && s.z > rig.shadow.project_point3(top).z);
        // Ближче до світла — менша глибина.
        let near = rig.shadow.project_point3(top + KEY_LIGHT * 5.0);
        assert!(near.z < rig.shadow.project_point3(top).z);
        // Згори y UV зростає до −Y світу (рядок 0 — верх кадру = +Y).
        let a = rig.occupancy.project_point3(Vec3::new(130.0, 140.0, 0.0));
        let b = rig.occupancy.project_point3(Vec3::new(130.0, 100.0, 0.0));
        assert!(a.y < b.y);
    }

    #[test]
    fn gpu_material_is_linear_and_packed_for_wgsl() {
        assert_eq!(size_of::<GpuMaterial>(), 128);
        assert_eq!(size_of::<Globals>() % 16, 0);
        assert_eq!(size_of::<ShadowPass>(), 112);
        let table = MaterialTable::builtin();
        let silk = table.resolve(table.index_of("silk").unwrap(), [1.0, 0.5, 0.0]);
        let gpu = GpuMaterial::from(&silk);
        assert_eq!(gpu.base[0], 1.0);
        // sRGB 0.5 → лінійне 0.214: чорна підлога надрукованого кольору (`printed_color`) у
        // кольору з каналом 1 нульова — насичений колір не сіріє.
        assert!((gpu.base[1] - 0.214).abs() < 1e-3, "{}", gpu.base[1]);
        let dark = table.resolve(table.index_of("silk").unwrap(), [0.0, 0.5, 0.0]);
        let floor = material::color_rule("silk").black * (1.0 - 0.214) * (1.0 - 0.214);
        assert!((GpuMaterial::from(&dark).base[1] - (0.214 + floor * (1.0 - 0.214))).abs() < 1e-3);
        assert_eq!(gpu.p1[2], silk.anisotropy);
        // relief і «анізотропний» — одне число (знак), шейдер бере їх одним завантаженням.
        assert_eq!(gpu.p5[1], -silk.relief);
        // p3.a непрозорого — пелюстка ключового світла (у прозорих там σs).
        assert!(silk.lobe > 0.0);
        assert_eq!(gpu.p3[3], silk.lobe);
        assert_eq!(GpuMaterial::from(&table.resolve(table.index_of("matte").unwrap(), [0.5; 3])).p3[3], 0.0);
        let marble = table.resolve(table.index_of("marble").unwrap(), [1.0; 3]);
        let gm = GpuMaterial::from(&marble);
        assert_eq!(gm.p2[0], Pattern::Marble.id() as f32);
        assert_eq!(gm.p5[1..], [marble.relief, marble.pattern_density, marble.pattern_stretch]);
        assert!(gm.p5[1] > 0.0 && gm.p5[3] > 3.0);
        // p6: другий колір двоколірної нитки (лінійний, надрукований) — x < 0 без нього; w —
        // світіння тонкого проти світла.
        assert_eq!(gpu.p6, [-1.0, -1.0, -1.0, 0.0]);
        let mut dual = silk;
        dual.color2 = Some([0.0, 0.5, 1.0]);
        let gd = GpuMaterial::from(&dual);
        assert!(gd.p6[0] >= 0.0 && (gd.p6[1] - 0.214).abs() < 0.01 && gd.p6[2] == 1.0, "{:?}", gd.p6);
        assert_eq!(gd.base, gpu.base);
        let mut glow = table.clone();
        glow.presets[glow.default].thin_glow = 0.5;
        let white = glow.resolve(glow.default, [1.0; 3]);
        assert!(white.thin_glow > 0.0);
        assert_eq!(GpuMaterial::from(&white).p6[3], white.thin_glow);
        // Прозорим другий колір не діє (їхній колір — пропускання шляху).
        let mut clear = table.resolve(table.index_of("translucent").unwrap(), [0.4, 0.7, 1.0]);
        clear.color2 = Some([1.0, 0.0, 0.0]);
        assert!(GpuMaterial::from(&clear).p6[0] < 0.0);
    }

    #[test]
    fn transparent_mask_marks_clear_slots_and_inherits_last() {
        let table = MaterialTable::builtin();
        let basic = table.resolve(table.default, [0.5; 3]);
        let clear = table.resolve(table.index_of("translucent").unwrap(), [0.4, 0.7, 1.0]);
        assert_eq!(transparent_mask(&[basic]), 0);
        assert_eq!(transparent_mask(&[]), 0);
        assert_eq!(transparent_mask(&[basic, clear, basic]), 0b10);
        // Слоти за межами списку беруть останній матеріал — тут прозорий.
        assert_eq!(transparent_mask(&[basic, clear]), !1);
        let gpu = GpuMaterial::from(&clear);
        assert_eq!(gpu.p2[3], clear.transmission);
        assert!(gpu.p4[0] > gpu.p4[1] && gpu.p4[2] == 0.0 && gpu.p3[3] > 0.0);
        assert_eq!(GpuMaterial::from(&basic).p4, [0.0, 0.0, 0.0, basic.absorption_distance]);
    }

    /// Суцільний блок 10×10 мм із вкладених квадратів, `layers` шарів; `feature` — роль.
    fn block_gcode(layers: usize, feature: &str) -> String {
        use std::fmt::Write as _;
        let mut out = String::from("G90\nM83\n");
        for layer in 0..layers {
            let z = 0.2 * (layer + 1) as f32;
            let _ = writeln!(out, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.2}\n; FEATURE: {feature}\n; LINE_WIDTH: 0.42");
            for ring in 0..13 {
                let (a, b) = (120.0 + ring as f32 * 0.4, 130.0 - ring as f32 * 0.4);
                let _ = writeln!(out, "G0 X{a:.2} Y{a:.2}\nG1 X{b:.2} E0.1\nG1 Y{b:.2} E0.1\nG1 X{a:.2} E0.1\nG1 Y{a:.2} E0.1");
            }
        }
        out
    }

    /// Опуклий кут 38° із G-code рушія (шар 292 квітки власника, лінія 0.22, шар 0.06),
    /// п’ять шарів, зблизька під косим кутом. Прямокутник сусіднього сегмента лежить
    /// усередині продовження його ж циліндра за косим стиком: вхід у циліндр позаду
    /// променя, і без входу крізь площину стику на кожному шарі світилась темна «лінза».
    #[test]
    fn photo_convex_miter_corner_has_no_holes() {
        use crate::ToolpathGpuExt as _;
        use std::fmt::Write as _;
        let Some(mut r) = crate::test_renderer("photo_miter_corner") else {
            return;
        };
        let pts = [
            (-0.20372, 0.0635), (-0.16717, 0.039424), (-0.12846, 0.01901), (-0.08796, 0.002444),
            (-0.046, -0.01), (0.093, 0.019), (0.160074, 0.098834), (0.21891, 0.18493),
            (0.268915, 0.27643), (0.30961, 0.37244),
        ];
        let mut g = String::from("M83\n");
        for layer in 0..5 {
            let z = 0.06 * (layer + 1) as f32;
            let _ = writeln!(g, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.06\nG1 Z{z:.2}\n; FEATURE: Outer wall\n; LINE_WIDTH: 0.22");
            let _ = writeln!(g, "G0 X{} Y{}", pts[0].0, pts[0].1);
            for (x, y) in &pts[1..] {
                let _ = writeln!(g, "G1 X{x} Y{y} E0.01");
            }
        }
        let t = gcode::parse(&g).unwrap();
        let built = t.build_photo(r.device());
        r.set_toolpath(&built.gpu);
        let table = MaterialTable::builtin();
        let matte = table.resolve(table.index_of("matte").unwrap(), [0.88, 0.44, 0.19]);
        r.set_photo(Some(PhotoSettings { materials: vec![matte], ..Default::default() }));
        let mut camera = Camera::default();
        camera.set_angles(-60.0, 15.0);
        camera.target = glam::Vec3::new(0.093, 0.0, 0.15);
        camera.distance = 0.45;
        let (w, h) = (200u32, 200u32);
        let px = r.render(w, h, &camera);
        let lum: Vec<u32> = (60..140)
            .flat_map(|y| (60..140).map(move |x| (x, y)))
            .map(|(x, y)| {
                let i = ((y * w + x) * 4) as usize;
                u32::from(px[i]) + u32::from(px[i + 1]) + u32::from(px[i + 2])
            })
            .collect();
        let mut sorted = lum.clone();
        sorted.sort_unstable();
        let median = sorted[sorted.len() / 2];
        // Темне — лише канавки між шарами в куті (~50 пікселів); «лінзи» давали ~400.
        let dark = lum.iter().filter(|&&l| l * 10 < median * 3).count();
        assert!(median > 120, "кут не в кадрі: медіана {median}");
        assert!(dark < 150, "дірки на косому стику: {dark} темних пікселів із {}", lum.len());
    }

    /// Прозора стінка з кутом 90°: поворот понад 60° — пара заокруглених торців в одній
    /// точці. Прохід товщини сумує шлях крізь усі прозорі валики на промені, і перекриття
    /// торців рахувалось двічі: кут густішав (насиченіший червоний) — на квітці власника
    /// так виглядали темно-червоні цятки на кожному такому стику. Тепер кут як стінка поруч.
    #[test]
    fn photo_clear_round_joint_is_not_twice_as_thick() {
        use crate::ToolpathGpuExt as _;
        use std::fmt::Write as _;
        let Some(mut r) = crate::test_renderer("photo_round_joint") else {
            return;
        };
        let mut g = String::from("M83\n");
        for layer in 0..8 {
            let z = 0.2 * (layer + 1) as f32;
            let _ = writeln!(g, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.2}\n; FEATURE: Outer wall\n; LINE_WIDTH: 0.42");
            let _ = writeln!(g, "G0 X100 Y100\nG1 X104 Y100 E0.1\nG1 X104 Y104 E0.1");
        }
        let t = gcode::parse(&g).unwrap();
        let built = t.build_photo(r.device());
        r.set_toolpath(&built.gpu);
        let table = MaterialTable::builtin();
        let red = crate::photo::material::parse_hex("#C0392B").unwrap();
        let clear = table.resolve(table.index_of("translucent").unwrap(), red);
        r.set_photo(Some(PhotoSettings { materials: vec![clear], ..Default::default() }));
        let mut camera = Camera::default();
        camera.set_angles(-45.0, 15.0);
        camera.target = glam::Vec3::new(104.0, 100.0, 0.8);
        camera.distance = 3.0;
        let (w, h) = (200u32, 200u32);
        let px = r.render(w, h, &camera);
        // Насиченість (R − G) у смузі: кут посередині кадру, стінка — ліворуч від нього.
        let saturation = |x0: u32, x1: u32| {
            let mut sum = 0.0;
            for y in 60..140 {
                for x in x0..x1 {
                    let i = ((y * w + x) * 4) as usize;
                    sum += f64::from(px[i + 2]) - f64::from(px[i + 1]);
                }
            }
            sum / f64::from((x1 - x0) * 80)
        };
        let (corner, wall) = (saturation(95, 105), saturation(40, 60));
        // Одна стінка тепер майже безбарвна (тонке непропорційно світліше, `effective_path`):
        // R − G ≈ 24, було понад 30.
        assert!(wall > 15.0, "стінка не в кадрі: R − G {wall:.1}");
        // З подвійною товщиною кут був на ~24 насиченіший за стінку, тепер ~3.
        assert!(corner - wall < 14.0, "кут густіший за стінку: R − G {corner:.1} проти {wall:.1}");
    }

    /// Відблиск Silk — окремі рисочки, по одній на шар (фото eSUN ePLA-Silk): середина шару яскрава,
    /// стик темніший.
    #[test]
    fn photo_silk_highlight_breaks_into_layers() {
        use crate::ToolpathGpuExt as _;
        use std::fmt::Write as _;
        let Some(mut r) = crate::test_renderer("photo_silk_dashes") else {
            return;
        };
        // Циліндр радіусом 8 мм: смуга відблиску вертикальна, шари йдуть поперек неї.
        let mut g = String::from("M83\n");
        for layer in 0..20 {
            let z = 0.2 * (layer + 1) as f32;
            let _ = writeln!(g, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.2}\n; FEATURE: Outer wall\n; LINE_WIDTH: 0.42");
            for i in 0..=120 {
                let (sin, cos) = (i as f32 * std::f32::consts::TAU / 120.0).sin_cos();
                let cmd = if i == 0 { "G0" } else { "G1" };
                let _ = writeln!(g, "{cmd} X{:.3} Y{:.3}{}", 100.0 + 8.0 * cos, 100.0 + 8.0 * sin, if i == 0 { "" } else { " E0.02" });
            }
        }
        let built = gcode::parse(&g).unwrap().build_photo(r.device());
        r.set_toolpath(&built.gpu);
        let table = MaterialTable::builtin();
        let gray = crate::photo::material::parse_hex("#8A8E92").unwrap();
        let silk = table.resolve(table.index_of("silk").unwrap(), gray);
        r.set_photo(Some(PhotoSettings { materials: vec![silk], ..Default::default() }));
        let mut camera = Camera::default();
        camera.set_angles(-90.0, 6.0);
        camera.target = glam::Vec3::new(100.0, 100.0, 2.0);
        camera.distance = 26.0;
        let (w, h) = (900u32, 600u32);
        let px = r.render(w, h, &camera);
        let at = |x: u32, y: u32| f64::from(px[((y * w + x) * 4 + 1) as usize]);
        let rows = h / 2 - 40..h / 2 + 40;
        // Стовпчик посеред смуги — найяскравіший у середньому.
        let mean = |x: u32| rows.clone().map(|y| at(x, y)).sum::<f64>() / f64::from(rows.end - rows.start);
        let x = (w / 5..w * 4 / 5).max_by(|a, b| mean(*a).total_cmp(&mean(*b))).unwrap();
        let mut column: Vec<f64> = rows.clone().map(|y| at(x, y)).collect();
        column.sort_by(f64::total_cmp);
        let (dark, bright) = (column[column.len() / 10], column[column.len() * 9 / 10]);
        assert!(bright > 150.0, "смуги відблиску немає: {bright:.0}");
        // Було 0.63 (сам лише рельєф шару), тепер 0.42.
        assert!(dark < 0.52 * bright, "смуга суцільна: стик {dark:.0}, середина {bright:.0}");
    }

    /// Двоколірний Silk, чорний із зеленим (бенчі користувача з Sunlu Silk): чорний криє більше
    /// половини обводу — зелений лише навпроти своєї осі, а стінки під 90° до неї вже чорні.
    #[test]
    fn photo_dual_silk_dark_half_covers_more() {
        use crate::ToolpathGpuExt as _;
        use std::fmt::Write as _;
        let Some(mut r) = crate::test_renderer("photo_dual_silk") else {
            return;
        };
        let mut g = String::from("M83\n");
        for layer in 0..20 {
            let z = 0.2 * (layer + 1) as f32;
            let _ = writeln!(g, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.2}\n; FEATURE: Outer wall\n; LINE_WIDTH: 0.42");
            for i in 0..=120 {
                let (sin, cos) = (i as f32 * std::f32::consts::TAU / 120.0).sin_cos();
                let cmd = if i == 0 { "G0" } else { "G1" };
                let _ = writeln!(g, "{cmd} X{:.3} Y{:.3}{}", 100.0 + 8.0 * cos, 100.0 + 8.0 * sin, if i == 0 { "" } else { " E0.02" });
            }
        }
        let built = gcode::parse(&g).unwrap().build_photo(r.device());
        r.set_toolpath(&built.gpu);
        let table = MaterialTable::builtin();
        let hex = |c| crate::photo::material::parse_hex(c).unwrap();
        let mut silk = table.resolve(table.index_of("silk").unwrap(), hex("#1A1919"));
        silk.color2 = Some(hex("#5A8468"));
        r.set_photo(Some(PhotoSettings { materials: vec![silk], ..Default::default() }));
        let mut camera = Camera::default();
        camera.target = glam::Vec3::new(100.0, 100.0, 2.0);
        camera.distance = 26.0;
        let (w, h) = (300u32, 200u32);
        // Зелений мінус червоний посередині циліндра — стінка з азимутом камери.
        let green = [190.0, 100.0, 280.0].map(|yaw| {
            camera.set_angles(yaw, 6.0);
            let px = r.render(w, h, &camera);
            let area = || (90..110).flat_map(|y| (145..155).map(move |x| ((y * w + x) * 4) as usize));
            area().map(|i| f64::from(px[i + 1]) - f64::from(px[i + 2])).sum::<f64>() / area().count() as f64
        });
        assert!(green[0] > 20.0, "зеленого боку немає: {green:.0?}");
        assert!(green[1].max(green[2]) < 0.25 * green[0], "зелений заходить на бічні стінки: {green:.0?}");
    }

    /// Тінь світлого PLA — тепла й свого кольору, а не бордово-чорна (бенчі з LBL PLA, рожевий):
    /// світло, що блукає в пластику, лишає канал пігменту.
    #[test]
    fn photo_pink_pla_shade_stays_pink() {
        use crate::ToolpathGpuExt as _;
        use std::fmt::Write as _;
        let Some(mut r) = crate::test_renderer("photo_pink_shade") else {
            return;
        };
        let mut g = String::from("M83\n");
        for layer in 0..40 {
            let z = 0.2 * (layer + 1) as f32;
            let _ = writeln!(g, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.2}\n; FEATURE: Outer wall\n; LINE_WIDTH: 0.42");
            for line in 0..20 {
                let y = 100.0 + 0.4 * line as f32;
                let _ = writeln!(g, "G0 X100 Y{y:.1}\nG1 X110 Y{y:.1} E0.3");
            }
        }
        let built = gcode::parse(&g).unwrap().build_photo(r.device());
        r.set_toolpath(&built.gpu);
        let table = MaterialTable::builtin();
        let pink = crate::photo::material::parse_hex("#F58AA8").unwrap();
        let basic = table.resolve(table.index_of("basic").unwrap(), pink);
        r.set_photo(Some(PhotoSettings { materials: vec![basic], ..Default::default() }));
        let mut camera = Camera::default();
        camera.target = glam::Vec3::new(105.0, 104.0, 4.0);
        camera.distance = 30.0;
        let (w, h) = (200u32, 160u32);
        // Середній червоний найтемнішого з чотирьох боків — того, що від світла.
        let mut sides = [-90.0, 0.0, 90.0, 180.0].map(|yaw| {
            camera.set_angles(yaw, 5.0);
            let px = r.render(w, h, &camera);
            let area = || (75..85).flat_map(|y| (90..110).map(move |x| ((y * w + x) * 4) as usize));
            [2usize, 1].map(|c| area().map(|i| f64::from(px[i + c])).sum::<f64>() / area().count() as f64)
        });
        sides.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let [red, green] = sides[0];
        assert!(red > 160.0, "тінь рожевого темна: червоний {red:.0}");
        assert!(green < 0.55 * red, "тінь рожевого сіра: {red:.0}, {green:.0}");
    }

    /// Товстий прозорий не чорніє, як кольорове скло: з глибини повертається молочне світло свого
    /// кольору (бенчі з Bambu PETG Translucent), а лінії шарів видно на поверхні.
    #[test]
    fn photo_thick_clear_is_milky_and_shows_layers() {
        use crate::ToolpathGpuExt as _;
        use std::fmt::Write as _;
        let Some(mut r) = crate::test_renderer("photo_thick_clear") else {
            return;
        };
        // Суцільний брусок 10 × 6 мм: лінії впритул уздовж X.
        let mut g = String::from("M83\n");
        for layer in 0..15 {
            let z = 0.2 * (layer + 1) as f32;
            let _ = writeln!(g, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.2\nG1 Z{z:.2}\n; FEATURE: Outer wall\n; LINE_WIDTH: 0.42");
            for line in 0..15 {
                let y = 100.0 + 0.4 * line as f32;
                let _ = writeln!(g, "G0 X100 Y{y:.1}\nG1 X110 Y{y:.1} E0.3");
            }
        }
        let built = gcode::parse(&g).unwrap().build_photo(r.device());
        r.set_toolpath(&built.gpu);
        let table = MaterialTable::builtin();
        let blue = crate::photo::material::parse_hex("#61B0FF").unwrap();
        let clear = table.resolve(table.index_of("translucent").unwrap(), blue);
        r.set_photo(Some(PhotoSettings { materials: vec![clear], ..Default::default() }));
        let mut camera = Camera::default();
        camera.set_angles(-90.0, 5.0);
        camera.target = glam::Vec3::new(105.0, 100.0, 1.5);
        camera.distance = 6.0;
        let (w, h) = (240u32, 200u32);
        let px = r.render(w, h, &camera);
        let at = |x: u32, y: u32, c: usize| f64::from(px[((y * w + x) * 4) as usize + c]);
        let area = || (70..130).flat_map(|y| (60..180).map(move |x| (x, y)));
        let mean = |c: usize| area().map(|(x, y)| at(x, y, c)).sum::<f64>() / area().count() as f64;
        let (red, blue) = (mean(2), mean(0));
        assert!(blue > 80.0, "брусок не в кадрі: синій {blue:.0}");
        // Було 0.13: насичений темно-синій, як лите скло; тепер ≈ 0.32.
        assert!(red > 0.2 * blue, "товстий прозорий — темне скло: червоний {red:.0} проти синього {blue:.0}");
        // Тон рядків різний: лінії шарів не злилися в гладку поверхню.
        let rows: Vec<f64> = (70..130).map(|y| (60..180).map(|x| at(x, y, 1)).sum::<f64>() / 120.0).collect();
        let avg = rows.iter().sum::<f64>() / rows.len() as f64;
        let spread = (rows.iter().map(|v| (v - avg).powi(2)).sum::<f64>() / rows.len() as f64).sqrt();
        assert!(spread > 1.0, "шарів не видно: {spread:.2}");
    }

    /// Горбик шва посеред прямої стінки, матовий, зблизька спереду. Еліпсоїд горбика вищий
    /// за шар (як усі валики) і звисає в канавку шару нижче; зі справжньою нормаллю
    /// еліпсоїда його низ дивився вниз і під кожним горбиком лягала чорна риска. Тепер у
    /// колонці шва темних пікселів майже стільки ж, скільки в канавках рівної стінки.
    #[test]
    fn photo_seam_bump_has_no_dark_rim() {
        use crate::ToolpathGpuExt as _;
        use std::fmt::Write as _;
        let Some(mut r) = crate::test_renderer("photo_seam_bump") else {
            return;
        };
        let mut g = String::from("M83\n");
        for layer in 0..10 {
            let z = 0.1 * (layer + 1) as f32;
            let _ = writeln!(g, "; CHANGE_LAYER\n; Z_HEIGHT: {z:.2}\n; LAYER_HEIGHT: 0.1\nG1 Z{z:.2}\n; FEATURE: Outer wall\n; LINE_WIDTH: 0.42");
            let _ = writeln!(g, "G0 X102 Y100\nG1 X104 Y100 E0.1\nG1 X104 Y104 E0.1\nG1 X100 Y104 E0.1\nG1 X100 Y100 E0.1\nG1 X101.94 Y100 E0.1\nG0 X101 Y102");
        }
        let t = gcode::parse(&g).unwrap();
        assert_eq!(t.markers.iter().filter(|m| m.kind == gcode::Role::Seam).count(), 10);
        let built = t.build_photo(r.device());
        r.set_toolpath(&built.gpu);
        let table = MaterialTable::builtin();
        let orange = crate::photo::material::parse_hex("#E07A3A").unwrap();
        let matte = table.resolve(table.index_of("matte").unwrap(), orange);
        r.set_photo(Some(PhotoSettings { materials: vec![matte], ..Default::default() }));
        let mut camera = Camera::default();
        camera.set_angles(-90.0, 10.0);
        camera.target = glam::Vec3::new(102.0, 100.0, 0.5);
        camera.distance = 2.0;
        let (w, h) = (200u32, 200u32);
        let px = r.render(w, h, &camera);
        let lum = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            u32::from(px[i]) + u32::from(px[i + 1]) + u32::from(px[i + 2])
        };
        // Темне — темніше за 0.6 медіани рівної стінки: там це лише дно канавок (у розсіяному
        // світлі студії канавка ≈ 0.5 медіани).
        let column = |x0: u32| (30..190).flat_map(move |y| (x0..x0 + 40).map(move |x| (x, y)));
        let mut wall: Vec<u32> = column(20).map(|(x, y)| lum(x, y)).collect();
        wall.sort_unstable();
        let median = wall[wall.len() / 2];
        let dark = |x0: u32| column(x0).filter(|&(x, y)| lum(x, y) * 10 < median * 6).count();
        let (seam, plain) = (dark(80), dark(20));
        assert!(median > 150 && plain > 30, "стінка не в кадрі: медіана {median}, канавок {plain}");
        // Зі справжньою нормаллю еліпсоїда — ~600 зайвих темних пікселів, тепер ~90.
        assert!(seam < plain + 300, "чорна риска під горбиком шва: {seam} темних проти {plain} на стінці");

        // Те саме прозорим: горбик майже збігається зі стінкою, і обидва малювались як
        // «найближчі» — уздовж шва йшла насичена смуга; на косому стику замкнутої петлі
        // смугу допуску малювали обидва сусіди — тонка лінія. Тепер колонка шва як стінка.
        let clear = table.resolve(table.index_of("translucent").unwrap(), orange);
        r.set_photo(Some(PhotoSettings { materials: vec![clear], ..Default::default() }));
        let px = r.render(w, h, &camera);
        let saturation = |x0: u32, x1: u32| {
            let mut sum = 0.0;
            for y in 30..190 {
                for x in x0..x1 {
                    let i = ((y * w + x) * 4) as usize;
                    sum += f64::from(px[i + 2]) - f64::from(px[i + 1]);
                }
            }
            sum / f64::from((x1 - x0) * 160)
        };
        let (seam, plain) = (saturation(97, 103), saturation(20, 60));
        // Одна стінка майже безбарвна: R − G ≈ 20.
        assert!(plain > 12.0, "прозора стінка не в кадрі: R − G {plain:.1}");
        // Зі смугою й лінією — на 25 насиченіше за стінку (лише лінія — на 5).
        assert!((seam - plain).abs() < 3.0, "шов на прозорому видно смугою: R − G {seam:.1} проти {plain:.1}");
    }

    #[test]
    fn photo_frame_shades_material_hides_supports_and_frees_resources() {
        use crate::ToolpathGpuExt as _;
        let Some(mut r) = crate::test_renderer("photo_frame") else {
            return;
        };
        let t = gcode::parse(&block_gcode(40, "Outer wall")).unwrap();
        let built = t.build_photo(r.device());
        r.set_toolpath(&built.gpu);
        let table = MaterialTable::builtin();
        let red = table.resolve(table.default, [0.8, 0.1, 0.1]);
        let settings = PhotoSettings {
            materials: vec![red],
            stage: Stage::Floor,
            ..Default::default()
        };
        r.set_photo(Some(settings.clone()));
        assert!(r.photo_active());
        let bytes = r.photo_bytes().unwrap();
        assert!(bytes > 16 << 20 && bytes < 64 << 20, "{bytes} байт");
        let (lo, hi) = t.bounds().unwrap();
        let mut camera = Camera::default();
        camera.frame_tight(lo, hi);
        let (w, h) = (160u32, 160u32);
        let pixel = |px: &[u8], x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [px[i + 2], px[i + 1], px[i]]
        };
        let px = r.render(w, h, &camera);
        let center = pixel(&px, w / 2, h / 2);
        assert!(center[0] > 60 && center[0] > center[1] * 2 && center[0] > center[2] * 2, "{center:?}");
        // Кут кадру — фон студії: нейтрально-сірий.
        let corner = pixel(&px, 2, 2);
        assert!(corner[0].abs_diff(corner[2]) < 16 && corner[0] > 20, "{corner:?}");

        // Той самий блок як підтримка: сховані — у центрі лише підлога.
        let t = gcode::parse(&block_gcode(40, "Support")).unwrap();
        let built = t.build_photo(r.device());
        r.set_toolpath(&built.gpu);
        r.set_photo(Some(PhotoSettings { supports: SupportView::Hidden, ..settings.clone() }));
        let px = r.render(w, h, &camera);
        let floor = pixel(&px, w / 2, h / 2);
        assert!(floor[0].abs_diff(floor[2]) < 16, "підтримка не схована: {floor:?}");

        // Прозорий синій блок: колір синій, а тінь на підлозі кольорова (синя), а не сіра, і
        // світліша за тінь непрозорого.
        let t = gcode::parse(&block_gcode(40, "Outer wall")).unwrap();
        let built = t.build_photo(r.device());
        r.set_toolpath(&built.gpu);
        let mut camera = camera.clone();
        camera.distance *= 3.0;
        let blue = [0.38, 0.69, 1.0];
        r.set_photo(Some(PhotoSettings { materials: vec![table.resolve(table.default, blue)], ..settings.clone() }));
        let opaque = r.render(w, h, &camera);
        let clear = table.resolve(table.index_of("translucent").unwrap(), blue);
        r.set_photo(Some(PhotoSettings { materials: vec![clear], ..settings.clone() }));
        let px = r.render(w, h, &camera);
        let c = pixel(&px, w / 2, h / 2);
        assert!(c[2] > c[0] + 30 && c[2] > 60, "прозорий синій: {c:?}");
        // Тінь — нейтральні (сірі) пікселі підлоги непрозорого кадру, темніші за її медіану.
        let sum = |p: [u8; 3]| p.iter().map(|&c| u32::from(c)).sum::<u32>();
        let floor: Vec<(u32, u32)> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let p = pixel(&opaque, x, y);
                p[0].abs_diff(p[2]) < 6
            })
            .collect();
        let mut sums: Vec<u32> = floor.iter().map(|&(x, y)| sum(pixel(&opaque, x, y))).collect();
        sums.sort_unstable();
        let median = sums[sums.len() / 2];
        let shade: Vec<_> = floor.into_iter().filter(|&(x, y)| sum(pixel(&opaque, x, y)) * 20 < median * 17).collect();
        assert!(shade.len() > 50, "тінь блока не знайдена");
        let mean = |img: &[u8], ch: usize| shade.iter().map(|&(x, y)| f64::from(pixel(img, x, y)[ch])).sum::<f64>() / shade.len() as f64;
        let (clear_rb, opaque_rb) = (mean(&px, 2) - mean(&px, 0), mean(&opaque, 2) - mean(&opaque, 0));
        assert!(clear_rb > opaque_rb + 3.0, "тінь прозорого кольорова: B−R {clear_rb:.1} vs {opaque_rb:.1}");
        let light = |img: &[u8]| (0..3).map(|ch| mean(img, ch)).sum::<f64>();
        assert!(light(&px) > light(&opaque), "тінь прозорого світліша");
        assert!(r.photo_bytes().unwrap() > bytes, "ціль товщини врахована");
        r.set_photo(Some(settings.clone()));

        // PNG у довільному розмірі; вихід із режиму звільняє ресурси, звичайний кадр працює.
        let png = r.render_photo_png(320, 200, &camera).unwrap();
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!((img.width(), img.height()), (320, 200));
        // Відкладена студія після зміни траєкторії дає той самий кадр, що й нова.
        let other = gcode::parse(&block_gcode(12, "Outer wall")).unwrap().build_photo(r.device());
        r.render(w, h, &camera);
        r.park_photo();
        assert!(!r.photo_active());
        r.set_toolpath(&other.gpu);
        r.set_photo(Some(settings.clone()));
        let reused = r.render(w, h, &camera);
        r.set_photo(None);
        r.set_photo(Some(settings.clone()));
        assert!(reused == r.render(w, h, &camera), "студія зберегла щось від попередньої траєкторії");
        // Вихід із режиму після відкладання теж звільняє студію.
        r.park_photo();
        r.set_photo(None);
        assert!(!r.photo_active() && r.photo_bytes().is_none());
        assert_eq!(r.render(32, 32, &camera).len(), 32 * 32 * 4);
    }
}
