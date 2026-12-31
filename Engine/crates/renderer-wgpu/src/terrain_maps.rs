//! Resolve bundled maps identically in the editor and standalone renderer.
macro_rules! terrain_maps {
    ($($id:literal),*) => {
        pub fn embedded(path:&str)->Option<&'static [u8]>{
            match path.strip_prefix("builtin/terrain/")? {
                "19_emit.png"=>Some(include_bytes!("../../../assets/terrain/19_emit.png")),
                $(
                    concat!("",$id,"_ao.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/",$id,"_ao.jpg"))),
                    concat!("",$id,"_diff.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/",$id,"_diff.jpg"))),
                    concat!("",$id,"_disp.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/",$id,"_disp.jpg"))),
                    concat!("",$id,"_nor_gl.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/",$id,"_nor_gl.jpg"))),
                    concat!("",$id,"_rough.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/",$id,"_rough.jpg"))),
                )*
                "high/19_emit.png"=>Some(include_bytes!("../../../assets/terrain/high/19_emit.jpg")),
                $(
                    concat!("high/",$id,"_ao.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/high/",$id,"_ao.jpg"))),
                    concat!("high/",$id,"_diff.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/high/",$id,"_diff.jpg"))),
                    concat!("high/",$id,"_disp.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/high/",$id,"_disp.jpg"))),
                    concat!("high/",$id,"_nor_gl.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/high/",$id,"_nor_gl.jpg"))),
                    concat!("high/",$id,"_rough.jpg")=>Some(include_bytes!(concat!("../../../assets/terrain/high/",$id,"_rough.jpg"))),
                )*
                _=>None
            }
        }
    };
}
// Index 4 is water, which uses the wave shader.
terrain_maps!(
    0, 1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24
);

#[cfg(test)]
mod tests {
    #[test]
    fn terrain_presets_have_distinct_decodable_maps() {
        let t = engine_world::terrain::Terrain::default();
        assert_eq!(t.palette.len(), 25);
        let mut names = std::collections::BTreeSet::new();
        let mut maps = std::collections::BTreeSet::new();
        for g in t.palette {
            assert!(names.insert(g.name.clone()));
            if g.name == "Water" {
                continue;
            }
            assert!(g.surface.maps.len() >= 5);
            for path in g.surface.maps.values() {
                let data = super::embedded(path).unwrap();
                assert!(maps.insert(data));
                let high = super::embedded(&path.replace("terrain/", "terrain/high/")).unwrap();
                assert!(maps.insert(high));
                let reader = image::ImageReader::new(std::io::Cursor::new(high))
                    .with_guessed_format()
                    .unwrap();
                assert_eq!(reader.into_dimensions().unwrap(), (2048, 2048));
                let img = image::load_from_memory(data).unwrap();
                assert_eq!((img.width(), img.height()), (512, 512));
            }
        }
    }
}
