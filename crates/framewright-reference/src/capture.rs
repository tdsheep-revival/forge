//! Headless rendering of one authored pose through Ruffle's player stack.
//!
//! The recipe follows Ruffle's own headless harness at the pinned revision:
//! build the wgpu descriptors once, pair an offscreen texture target with the
//! wgpu render backend, hand that backend to a player built from the harness
//! movie, preload it, run it forward to the requested frame, and read the target
//! back. Nothing opens a window and nothing draws an overlay, so the capture is
//! exactly the render target's contents.

use std::sync::{Arc, Mutex};

use ruffle_core::backend::locale::DeterministicLocaleBackend;
use ruffle_core::config::Letterbox;
use ruffle_core::limits::ExecutionLimit;
use ruffle_core::{Color, Player, PlayerBuilder, StageAlign, StageScaleMode};
use ruffle_render_wgpu::backend::{
    WgpuRenderBackend, create_wgpu_instance, request_adapter_and_device,
};
use ruffle_render_wgpu::descriptors::Descriptors;
use ruffle_render_wgpu::target::TextureTarget;
use ruffle_render_wgpu::wgpu;

/// Renders one pose of a harness movie and returns its straight-alpha pixels.
///
/// `frame` is one-based, `background` is the backdrop in little-endian RGBA
/// byte order, and `transparent` clears the target instead of painting that
/// backdrop.
pub fn render(
    movie: Vec<u8>,
    size: (u32, u32),
    frame: u32,
    background: [u8; 4],
    transparent: bool,
) -> Result<Vec<u8>, String> {
    if frame == 0 {
        return Err("frame numbers are one-based".to_string());
    }

    let instance =
        create_wgpu_instance(wgpu::Backends::all(), wgpu::BackendOptions::default(), None);
    let device = futures::executor::block_on(request_adapter_and_device(
        wgpu::Backends::all(),
        &instance,
        None,
        wgpu::PowerPreference::HighPerformance,
    ));
    let Ok((adapter, device, queue)) = device else {
        return Err(
            "no wgpu adapter and device are available; the oracle needs a GPU backend".to_string(),
        );
    };
    let descriptors = Arc::new(Descriptors::new(instance, adapter, device, queue));

    let target = TextureTarget::new(&descriptors.device, size)
        .map_err(|error| format!("could not create a {}x{} target: {error}", size.0, size.1))?;
    let renderer = WgpuRenderBackend::new(descriptors.clone(), target)
        .map_err(|error| format!("could not create the wgpu backend: {error}"))?;

    let movie = ruffle_core::tag_utils::SwfMovieData::from_data(
        &movie,
        "file:///oracle.swf".to_string(),
        None,
        None,
    )
    .map_err(|error| format!("the player rejected the harness movie: {error}"))?;

    let player = PlayerBuilder::new()
        .with_renderer(renderer)
        .with_movie(movie)
        .with_locale(DeterministicLocaleBackend::default())
        // One pose is drawn at 1:1, so the stage is never scaled. Pinning it to
        // the viewport's top-left corner is what makes the size a pure window
        // onto the same device pixels: the default (centered) alignment would
        // shift the artwork as soon as the viewport differs from the stage.
        .with_scale_mode(StageScaleMode::NoScale, true)
        .with_align(StageAlign::LEFT | StageAlign::TOP, true)
        .with_letterbox(Letterbox::Off)
        .with_viewport_dimensions(size.0, size.1, 1.0)
        .build();

    preload(&player)?;
    for _ in 0..frame {
        player
            .lock()
            .expect("the player mutex is never poisoned")
            .run_frame();
    }

    let mut player = player.lock().expect("the player mutex is never poisoned");
    if transparent {
        // The player clears with a zero color exactly when the window mode is
        // transparent, so this is what "no backdrop" means.
        player.set_window_mode("transparent");
    }
    let color = Color::from_rgba(u32::from_le_bytes(background));
    player.set_background_color(Some(color));
    player.render();
    let image = {
        let renderer = <dyn std::any::Any>::downcast_mut::<WgpuRenderBackend<TextureTarget>>(
            player.renderer_mut(),
        )
        .expect("the player was built with the offscreen wgpu backend");
        renderer
            .capture_frame()
            .ok_or_else(|| "the wgpu backend produced no capture buffer".to_string())?
    };
    drop(player);

    let (width, height) = image.dimensions();
    if (width, height) != size {
        return Err(format!(
            "captured {width}x{height} but the viewport was {}x{}",
            size.0, size.1
        ));
    }
    // Finish pending submissions while the device is still alive.
    let _ = descriptors.device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(std::time::Duration::from_secs(10)),
    });
    Ok(image.into_raw())
}

/// Waits until the tag stream has been parsed, as a frame cannot run before it.
fn preload(player: &Arc<Mutex<Player>>) -> Result<(), String> {
    while !player
        .lock()
        .expect("the player mutex is never poisoned")
        .preload(&mut ExecutionLimit::none())
    {}
    Ok(())
}
