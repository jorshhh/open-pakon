//! The face roll driver (task F6), as fdia/face/own_faces.detect_roll without its on-disk records cache and process pool:
//! per frame make_img8 (img8.rs) and detect (search.rs), then the class stage twice (face_path::analyse_roll with the records,
//! and with none) -> records, DENSITY on / off and the delta per frame.
//!
//! Python's _class_job runs pipeline_cls.analyse_roll twice, and each of those first runs the face-free pipeline.analyse_roll
//! for the FILM_END tables. Here the tables are computed once (face_path::analyse_roll with tabs None, the faces-on pass) and
//! handed to the faces-off pass. A frame whose records the caller already has (the cache) is not detected again (`known`).
//! The cascade is cascade.rs (frames in parallel, `workers` threads) or a caller's dispatcher (frames one after another).

use crate::cascade::Program;
use crate::face_path::{self, ClsData, Rect};
use crate::search::{self, Ctx, Dispatch, PoseBox, RustCascade};
use crate::uo_comp::Post;
use crate::{img8, verify};

type R<T> = Result<T, String>;

/// The detector's data: cascade program + table image (or None when a caller's dispatcher is used), verifier tables, corner table.
pub struct Faces<'a> { pub prog: Option<(&'a Program, &'a [u8])>, pub vt: &'a verify::Tables, pub pb: &'a PoseBox }

/// own_faces.detect_roll's result (without cached / seconds): per frame the records, DENSITY with and without them, on - off,
/// whether the frame was detected here (false = the caller's known records), and the detection time per frame.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceRoll {
    pub records: Vec<Vec<Rect>>,
    pub on: Vec<f64>,
    pub off: Vec<f64>,
    pub delta: Vec<f64>,
    pub detected: Vec<bool>,
    pub seconds: Vec<f64>,
}

/// own_faces.detect_frame(make_img8(post)): the face records of one post image (h, w, 3) u16
pub fn detect_frame(cx: &mut Ctx, post: Post, lut: &[u8]) -> R<Vec<Rect>> {
    let im = img8::make_img8(post, lut)?;
    search::detect(cx, &im, post.w, post.h, &search::ORDER)
}

/// own_faces.detect_roll(posts): records of every frame (known[j] Some = take those, as from the cache), then the class stage
/// with (on) and without (off) the records at the identity front end. `disp` None = cascade.rs from `f.prog`, `workers` frames at
/// a time; Some = that dispatcher, sequentially.
pub fn detect_roll(d: &ClsData, lut: &[u8], f: &Faces, disp: Option<&mut dyn Dispatch>, posts: &[Post], known: Option<&[Option<Vec<Rect>>]>, workers: usize) -> R<FaceRoll> {
    let n = posts.len();
    if n == 0 { return Err("empty roll".into()); }
    if known.is_some_and(|k| k.len() != n) { return Err("known: one entry per frame".into()); }
    let kn = |j: usize| known.and_then(|k| k[j].clone());
    let one = |cx: &mut Ctx, j: usize| -> R<(Vec<Rect>, bool, f64)> {
        if let Some(r) = kn(j) { return Ok((r, false, 0.0)); }
        let t = std::time::Instant::now();
        let r = detect_frame(cx, posts[j], lut)?;
        Ok((r, true, t.elapsed().as_secs_f64()))
    };
    let det: Vec<(Vec<Rect>, bool, f64)> = match disp {
        Some(dp) => {
            let mut cx = Ctx { d: dp, vt: f.vt, pb: f.pb };
            (0..n).map(|j| one(&mut cx, j)).collect::<R<_>>()?
        }
        None => {
            let (p, image) = f.prog.ok_or("no cascade program and no dispatcher")?;
            let bs: Vec<(usize, usize)> = (0..n).map(|j| (j, j + 1)).collect();
            crate::render8::par_map(&bs, workers, |j, _| {
                let mut rc = RustCascade { p, image };
                one(&mut Ctx { d: &mut rc, vt: f.vt, pb: f.pb }, j)
            })?
        }
    };
    let records: Vec<Vec<Rect>> = det.iter().map(|x| x.0.clone()).collect();
    let on = face_path::analyse_roll(d, posts, Some(&records), None, 1.0, 0.0, 3, workers)?;
    let off = face_path::analyse_roll(d, posts, None, Some(&on.tabs), 1.0, 0.0, 3, workers)?;
    let on: Vec<f64> = on.frames.iter().map(|x| x.off).collect();
    let off: Vec<f64> = off.frames.iter().map(|x| x.off).collect();
    let delta = on.iter().zip(&off).map(|(a, b)| a - b).collect();
    Ok(FaceRoll { records, on, off, delta, detected: det.iter().map(|x| x.1).collect(), seconds: det.iter().map(|x| x.2).collect() })
}
