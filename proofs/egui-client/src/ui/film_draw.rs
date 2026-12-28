//! Test-only headless egui mesh and atlas writer shared by client and player.
use egui::{ColorImage, Context, Pos2, Rect, TextureId, vec2};
use std::{collections::HashMap, fs, path::Path};
pub fn export(dir: &Path, shot: &str, ctx: &Context, mut draw: impl FnMut(&mut egui::Ui)) {
    let mut textures: HashMap<TextureId, ColorImage> = HashMap::new();
    let path = dir.join("draw").join(shot);
    fs::create_dir_all(&path).unwrap();
    for frame in 0..6 {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 720.))),
            time: Some(frame as f64 * 0.18),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(2.);
        let mut out = ctx.run_ui(input, &mut draw);
        for (id, deltas) in out.textures_delta.set.drain() {
            for delta in deltas {
                let egui::ImageData::Color(data) = delta.image;
                if let Some([x, y]) = delta.pos {
                    let dest = textures.get_mut(&id).unwrap();
                    let width = dest.width();
                    for (j, line) in data.pixels.chunks(data.width()).enumerate() {
                        let a = (y + j) * width + x;
                        dest.pixels[a..a + line.len()].copy_from_slice(line);
                    }
                } else {
                    textures.insert(id, (*data).clone());
                }
            }
        }
        out.textures_delta.clear();
        if frame != 5 {
            continue;
        }
        let mut meshes = Vec::new();
        let mut saved = std::collections::HashSet::new();
        for clipped in ctx.tessellate(out.shapes, out.pixels_per_point) {
            let egui::epaint::Primitive::Mesh(mesh) = clipped.primitive else {
                panic!("unsupported callback")
            };
            let clip = clipped.clip_rect;
            let id = mesh.texture_id;
            let tex = &textures[&id];
            let file = format!("{id:?}.rgba");
            if saved.insert(id) {
                let data: Vec<_> = tex.pixels.iter().flat_map(|p| p.to_array()).collect();
                fs::write(path.join(&file), data).unwrap();
            }
            let vertices: Vec<_> = mesh
                .vertices
                .iter()
                .map(|v| {
                    let [r, g, b, a] = v.color.to_srgba_unmultiplied();
                    [
                        v.pos.x,
                        v.pos.y,
                        v.uv.x,
                        v.uv.y,
                        r.into(),
                        g.into(),
                        b.into(),
                        a.into(),
                    ]
                })
                .collect();
            let rect = [clip.min.x, clip.min.y, clip.max.x, clip.max.y];
            meshes.push(format!(
                r#"["{file}",{:?},{rect:?},{vertices:?},{:?}]"#,
                tex.size, mesh.indices
            ));
        }
        fs::write(path.join("layers.json"), format!("[{}]", meshes.join(","))).unwrap();
    }
}
