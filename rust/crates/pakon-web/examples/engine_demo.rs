//! `engine_demo`: pakon_web with a toy colour engine registered, to show how a program outside this
//! workspace offers its own engine (`pakon_roll::engine`) and how the Adjust page shows its controls.
//!
//!     cargo run --release -p pakon-web --example engine_demo -- [--port 8010]
//!
//! The engine is a plain negative inversion: each channel divided by the roll's brightest frame level,
//! then a gamma. Its controls are one slider per frame (Gamma) and one choice for the roll (Channels).

use std::sync::Arc;

use ndarray::{Array3, ArrayView3, Axis, Zip};
use pakon_image::colour::Adjust;
use pakon_roll::engine::{self, Control, ControlKind, EngineCtx, EngineFactory, RollEngine};
use pakon_web::{paths, App};

struct Demo;

/// One roll: the film base taken as the brightest frame mean, per channel.
struct DemoRoll {
    base: [f32; 3],
}

impl EngineFactory for Demo {
    fn id(&self) -> &'static str {
        "demo"
    }
    fn name(&self) -> &'static str {
        "Demo inversion"
    }
    fn available(&self) -> bool {
        true
    }
    fn controls(&self) -> Vec<Control> {
        vec![
            Control {
                id: "gamma",
                name: "Gamma",
                about: "The inversion's gamma, 0.01 per unit.",
                kind: ControlKind::Slider { max: 20, unit: 5, less: "Flatter", more: "Steeper" },
            },
            Control {
                id: "channels",
                name: "Channels",
                about: "Each channel balanced on its own, or all on green.",
                kind: ControlKind::Choice { options: &[(0, "Each"), (1, "Green")] },
            },
        ]
    }
    fn open(&self, ctx: &EngineCtx, frames: &[ArrayView3<u16>]) -> Result<Box<dyn RollEngine>, String> {
        let mut base = ctx.leader.map_or([1.0f32; 3], |b| b.map(|v| v as f32));
        if ctx.leader.is_none() {
            for f in frames {
                for (c, b) in base.iter_mut().enumerate() {
                    let ch = f.index_axis(Axis(2), c);
                    *b = b.max(ch.iter().map(|&v| v as f64).sum::<f64>() as f32 / ch.len().max(1) as f32);
                }
            }
        }
        Ok(Box::new(DemoRoll { base }))
    }
}

impl RollEngine for DemoRoll {
    fn render(&self, _i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>, _shrink: usize) -> Result<(Array3<u16>, Array3<u8>), String> {
        let extra = adj.map_or([0; engine::EXTRA], |a| a.extra);
        let gamma = 0.6 + extra[0] as f32 * 0.01;
        let base = if extra[1] == 1 { [self.base[1]; 3] } else { self.base };
        let mut p16 = Array3::<u16>::zeros(part.dim());
        for (c, b) in base.iter().enumerate() {
            Zip::from(p16.index_axis_mut(Axis(2), c)).and(part.index_axis(Axis(2), c)).for_each(|o, &v| {
                let t = (v as f32 / b.max(1.0)).clamp(1e-4, 1.0);
                *o = ((1.0 - t.powf(gamma)) * 65535.0) as u16;
            });
        }
        let p8 = p16.mapv(|v| (v >> 8) as u8);
        Ok((p16, p8))
    }
}

#[tokio::main]
async fn main() {
    engine::register(Arc::new(Demo));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = match args.as_slice() {
        [] => 8010,
        [k, v] if k == "--port" => v.parse().expect("--port N"),
        _ => panic!("usage: engine_demo [--port N]"),
    };
    let root = paths::find_root().expect("web/static/index.html not found; build the page or set PAKON_ROOT");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("listen");
    println!("Pakon with the demo engine on http://127.0.0.1:{port}/");
    let stop = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    pakon_web::serve(listener, App::new(root), stop).await.expect("serve");
}
