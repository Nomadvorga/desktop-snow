//! Draws the snow with the graphics card: a Direct2D picture in a swap chain
//! that DirectComposition lays over the desktop. Nothing is copied from main
//! memory each frame except the flakes' positions, and Windows is told which
//! small areas changed so it only blends those again.

use std::ffi::c_void;

use windows::core::{Interface, Result};
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_RECT_U, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1DeviceContext, ID2D1DeviceContext3, ID2D1Factory1,
    ID2D1SpriteBatch, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_SPRITE_OPTIONS_NONE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_PRESENT_PARAMETERS, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use crate::sim::{Picture, Rect, Snow, Sprites};

/// How a frame is handed to Windows.
#[derive(Clone, Copy, PartialEq)]
pub enum Show {
    /// With the list of areas that changed, when that is worth it.
    Parts,
    /// As one whole picture.
    Whole,
    /// Load test only: drawn in full, but handed over as if only a corner
    /// had changed, which leaves the cost of the drawing alone.
    Corner,
    /// Load test only: nothing drawn and a corner handed over, which leaves
    /// the cost of showing any frame at all.
    CornerOnly,
}

const CORNER: [Rect; 1] = [Rect { left: 0, top: 0, right: 16, bottom: 16 }];

/// Most changed areas handed to Windows with one frame. Windows copies each
/// one between the swap chain's two buffers, so past this many the copying
/// costs more than blending the whole screen once.
const MOST_CHANGED_AREAS: usize = 700;

/// One pile's strip on the graphics card.
struct StripBitmap {
    id: usize,
    width: i32,
    bitmap: ID2D1Bitmap1,
    seen: bool,
}

pub struct Gpu {
    swap_chain: IDXGISwapChain1,
    context: ID2D1DeviceContext,
    /// Draws all flakes in one call. Missing before Windows 10 1607.
    batch: Option<(ID2D1DeviceContext3, ID2D1SpriteBatch)>,
    sheet: ID2D1Bitmap1,
    /// Where each sprite is on the sheet.
    sources: Vec<D2D_RECT_U>,
    strips: Vec<StripBitmap>,
    paint: Vec<u32>,
    places: Vec<D2D_RECT_F>,
    cut_outs: Vec<D2D_RECT_U>,
    /// Whether Windows takes a list of changed areas with a frame.
    partial: bool,
    /// Whether the last frame was shown that way.
    pub in_parts: bool,
    /// The first frame of a swap chain has to be a whole one.
    shown_once: bool,
    // Kept alive for as long as the picture is on screen.
    _composition: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

fn bitmap_properties(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        // 96 makes Direct2D's units equal to pixels.
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        ..Default::default()
    }
}

unsafe fn create_device(driver: D3D_DRIVER_TYPE) -> Result<ID3D11Device> {
    let mut device = None;
    D3D11CreateDevice(
        None,
        driver,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        None,
    )?;
    device.ok_or_else(|| windows::core::Error::from_win32())
}

impl Gpu {
    /// Sets up drawing into `hwnd`, a window made with
    /// `WS_EX_NOREDIRECTIONBITMAP` on the calling thread.
    pub unsafe fn new(hwnd: HWND, width: i32, height: i32, sprites: &Sprites) -> Result<Gpu> {
        // Without a usable graphics card, Windows' own software one still
        // draws the snow, only slower.
        let device = match create_device(D3D_DRIVER_TYPE_HARDWARE) {
            Ok(device) => device,
            Err(_) => create_device(D3D_DRIVER_TYPE_WARP)?,
        };
        let dxgi_device: IDXGIDevice = device.cast()?;
        let factory: IDXGIFactory2 = dxgi_device.GetAdapter()?.GetParent()?;
        let description = DXGI_SWAP_CHAIN_DESC1 {
            Width: width as u32,
            Height: height as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        let swap_chain = factory.CreateSwapChainForComposition(&device, &description, None)?;

        let direct2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let context = direct2d
            .CreateDevice(&dxgi_device)?
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        // With a flip swap chain, buffer 0 is always the one to draw next.
        let surface: IDXGISurface = swap_chain.GetBuffer(0)?;
        let target = context.CreateBitmapFromDxgiSurface(
            &surface,
            Some(&bitmap_properties(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW)),
        )?;
        context.SetTarget(&target);
        // Sprite batches refuse to draw with antialiasing on; the sprites
        // carry their own soft edges.
        context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);

        let sheet = context.CreateBitmap(
            D2D_SIZE_U { width: sprites.width as u32, height: sprites.height as u32 },
            Some(sprites.pixels.as_ptr().cast()),
            sprites.width as u32 * 4,
            &bitmap_properties(D2D1_BITMAP_OPTIONS_NONE),
        )?;
        let sources = (0..Sprites::COUNT)
            .map(|sprite| {
                let source = sprites.source(sprite as u16);
                D2D_RECT_U {
                    left: source.left as u32,
                    top: source.top as u32,
                    right: source.right as u32,
                    bottom: source.bottom as u32,
                }
            })
            .collect();
        let batch = context
            .cast::<ID2D1DeviceContext3>()
            .and_then(|context| Ok((context.clone(), context.CreateSpriteBatch()?)))
            .ok();

        let composition: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
        let target = composition.CreateTargetForHwnd(hwnd, true)?;
        let visual = composition.CreateVisual()?;
        visual.SetContent(&swap_chain)?;
        target.SetRoot(&visual)?;
        composition.Commit()?;

        Ok(Gpu {
            swap_chain,
            context,
            batch,
            sheet,
            sources,
            strips: Vec::new(),
            paint: Vec::new(),
            places: Vec::new(),
            cut_outs: Vec::new(),
            partial: true,
            in_parts: false,
            shown_once: false,
            _composition: composition,
            _target: target,
            _visual: visual,
        })
    }

    /// Brings the strips on the graphics card up to date with the piles.
    unsafe fn update_strips(&mut self, snow: &mut Snow) -> Result<()> {
        let rows = snow.strip_rows();
        for strip in &mut self.strips {
            strip.seen = false;
        }
        for index in 0..snow.strip_count() {
            let (id, width) = {
                let strip = snow.strip(index);
                (strip.id, strip.width)
            };
            let known = self.strips.iter().position(|strip| strip.id == id && strip.width == width);
            let known = match known {
                Some(known) => known,
                None => {
                    self.strips.retain(|strip| strip.id != id);
                    // A new bitmap holds rubbish, so start it clear.
                    self.paint.clear();
                    self.paint.resize((width * rows) as usize, 0);
                    let bitmap = self.context.CreateBitmap(
                        D2D_SIZE_U { width: width as u32, height: rows as u32 },
                        Some(self.paint.as_ptr().cast()),
                        width as u32 * 4,
                        &bitmap_properties(D2D1_BITMAP_OPTIONS_NONE),
                    )?;
                    self.strips.push(StripBitmap { id, width, bitmap, seen: false });
                    self.strips.len() - 1
                }
            };
            self.strips[known].seen = true;
            if let Some((first, columns)) = snow.paint_strip(index, &mut self.paint) {
                let area = D2D_RECT_U {
                    left: first as u32,
                    top: 0,
                    right: (first + columns) as u32,
                    bottom: rows as u32,
                };
                self.strips[known].bitmap.CopyFromMemory(
                    Some(&area),
                    self.paint.as_ptr().cast::<c_void>(),
                    columns as u32 * 4,
                )?;
            }
        }
        self.strips.retain(|strip| strip.seen);
        Ok(())
    }

    /// Draws the snow as it is now and shows it. An error means the graphics
    /// card went away (driver update, sleep): drop this and make a new one.
    pub unsafe fn draw(
        &mut self,
        snow: &mut Snow,
        picture: &mut Picture,
        show: Show,
    ) -> Result<()> {
        if show == Show::CornerOnly && self.shown_once {
            return self.present(&CORNER);
        }
        self.update_strips(snow)?;
        snow.picture(picture);
        if !picture.all_changed && picture.changed.is_empty() {
            return Ok(());
        }

        self.context.BeginDraw();
        self.context.Clear(None);
        let rows = snow.strip_rows();
        for index in 0..snow.strip_count() {
            let strip = snow.strip(index);
            let Some(known) = self.strips.iter().find(|known| known.id == strip.id) else {
                continue;
            };
            for &(start, end) in strip.spans {
                let place = D2D_RECT_F {
                    left: start as f32,
                    top: strip.top as f32,
                    right: end as f32,
                    bottom: (strip.top + rows) as f32,
                };
                let cut_out = D2D_RECT_F {
                    left: (start - strip.left) as f32,
                    top: 0.0,
                    right: (end - strip.left) as f32,
                    bottom: rows as f32,
                };
                self.context.DrawBitmap(
                    &known.bitmap,
                    Some(&place),
                    1.0,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    Some(&cut_out),
                    None,
                );
            }
        }

        self.places.clear();
        self.cut_outs.clear();
        for dot in &picture.dots {
            self.places.push(D2D_RECT_F {
                left: dot.x - dot.half,
                top: dot.y - dot.half,
                right: dot.x + dot.half,
                bottom: dot.y + dot.half,
            });
            self.cut_outs.push(self.sources[dot.sprite as usize]);
        }
        if !self.places.is_empty() {
            if let Some((context, batch)) = &self.batch {
                batch.Clear();
                batch.AddSprites(
                    self.places.len() as u32,
                    self.places.as_ptr(),
                    Some(self.cut_outs.as_ptr()),
                    None,
                    None,
                    size_of::<D2D_RECT_F>() as u32,
                    size_of::<D2D_RECT_U>() as u32,
                    0,
                    0,
                )?;
                context.DrawSpriteBatch(
                    batch,
                    0,
                    self.places.len() as u32,
                    &self.sheet,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    D2D1_SPRITE_OPTIONS_NONE,
                );
            } else {
                for (place, cut_out) in self.places.iter().zip(&self.cut_outs) {
                    let cut_out = D2D_RECT_F {
                        left: cut_out.left as f32,
                        top: cut_out.top as f32,
                        right: cut_out.right as f32,
                        bottom: cut_out.bottom as f32,
                    };
                    self.context.DrawBitmap(
                        &self.sheet,
                        Some(place),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        Some(&cut_out),
                        None,
                    );
                }
            }
        }
        self.context.EndDraw(None, None)?;

        // The whole frame is drawn every time, so both buffers are always
        // complete; the list of changed areas only tells Windows how little
        // of the desktop it has to blend again.
        let areas: &[Rect] = match show {
            _ if picture.all_changed || !self.shown_once => &[],
            Show::Parts if picture.changed.len() <= MOST_CHANGED_AREAS => &picture.changed,
            Show::Parts | Show::Whole => &[],
            Show::Corner | Show::CornerOnly => &CORNER,
        };
        self.present(areas)
    }

    /// Shows the frame, telling Windows that only `areas` differ from the
    /// frame before; no areas means the whole frame may.
    unsafe fn present(&mut self, areas: &[Rect]) -> Result<()> {
        if self.partial && !areas.is_empty() {
            let changed = DXGI_PRESENT_PARAMETERS {
                DirtyRectsCount: areas.len() as u32,
                // `sim::Rect` is laid out like RECT.
                pDirtyRects: areas.as_ptr() as *mut RECT,
                ..Default::default()
            };
            let shown = self.swap_chain.Present1(1, DXGI_PRESENT(0), &changed);
            if shown.is_ok() {
                self.in_parts = true;
                return Ok(());
            }
            if shown == DXGI_ERROR_DEVICE_REMOVED || shown == DXGI_ERROR_DEVICE_RESET {
                return shown.ok();
            }
            self.partial = false;
        }
        self.in_parts = false;
        self.shown_once = true;
        self.swap_chain.Present1(1, DXGI_PRESENT(0), &DXGI_PRESENT_PARAMETERS::default()).ok()
    }
}
