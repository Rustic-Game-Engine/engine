pub fn embedded(path: &str) -> Option<&'static [u8]> {
    match path {
        "builtin/terrain/19_emit.png" => {
            Some(include_bytes!("../../../assets/terrain/19_emit.png"))
        }
        "builtin/terrain/0_diff.jpg" => Some(include_bytes!("../../../assets/terrain/0_diff.jpg")),
        "builtin/terrain/0_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/0_nor_gl.jpg"))
        }
        "builtin/terrain/0_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/0_rough.jpg"))
        }
        "builtin/terrain/1_diff.jpg" => Some(include_bytes!("../../../assets/terrain/1_diff.jpg")),
        "builtin/terrain/1_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/1_nor_gl.jpg"))
        }
        "builtin/terrain/1_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/1_rough.jpg"))
        }
        "builtin/terrain/2_diff.jpg" => Some(include_bytes!("../../../assets/terrain/2_diff.jpg")),
        "builtin/terrain/2_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/2_nor_gl.jpg"))
        }
        "builtin/terrain/2_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/2_rough.jpg"))
        }
        "builtin/terrain/3_diff.jpg" => Some(include_bytes!("../../../assets/terrain/3_diff.jpg")),
        "builtin/terrain/3_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/3_nor_gl.jpg"))
        }
        "builtin/terrain/3_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/3_rough.jpg"))
        }
        "builtin/terrain/5_diff.jpg" => Some(include_bytes!("../../../assets/terrain/5_diff.jpg")),
        "builtin/terrain/5_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/5_nor_gl.jpg"))
        }
        "builtin/terrain/5_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/5_rough.jpg"))
        }
        "builtin/terrain/6_diff.jpg" => Some(include_bytes!("../../../assets/terrain/6_diff.jpg")),
        "builtin/terrain/6_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/6_nor_gl.jpg"))
        }
        "builtin/terrain/6_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/6_rough.jpg"))
        }
        "builtin/terrain/7_diff.jpg" => Some(include_bytes!("../../../assets/terrain/7_diff.jpg")),
        "builtin/terrain/7_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/7_nor_gl.jpg"))
        }
        "builtin/terrain/7_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/7_rough.jpg"))
        }
        "builtin/terrain/8_diff.jpg" => Some(include_bytes!("../../../assets/terrain/8_diff.jpg")),
        "builtin/terrain/8_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/8_nor_gl.jpg"))
        }
        "builtin/terrain/8_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/8_rough.jpg"))
        }
        "builtin/terrain/9_diff.jpg" => Some(include_bytes!("../../../assets/terrain/9_diff.jpg")),
        "builtin/terrain/9_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/9_nor_gl.jpg"))
        }
        "builtin/terrain/9_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/9_rough.jpg"))
        }
        "builtin/terrain/10_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/10_diff.jpg"))
        }
        "builtin/terrain/10_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/10_nor_gl.jpg"))
        }
        "builtin/terrain/10_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/10_rough.jpg"))
        }
        "builtin/terrain/11_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/11_diff.jpg"))
        }
        "builtin/terrain/11_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/11_nor_gl.jpg"))
        }
        "builtin/terrain/11_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/11_rough.jpg"))
        }
        "builtin/terrain/12_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/12_diff.jpg"))
        }
        "builtin/terrain/12_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/12_nor_gl.jpg"))
        }
        "builtin/terrain/12_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/12_rough.jpg"))
        }
        "builtin/terrain/13_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/13_diff.jpg"))
        }
        "builtin/terrain/13_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/13_nor_gl.jpg"))
        }
        "builtin/terrain/13_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/13_rough.jpg"))
        }
        "builtin/terrain/14_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/14_diff.jpg"))
        }
        "builtin/terrain/14_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/14_nor_gl.jpg"))
        }
        "builtin/terrain/14_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/14_rough.jpg"))
        }
        "builtin/terrain/15_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/15_diff.jpg"))
        }
        "builtin/terrain/15_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/15_nor_gl.jpg"))
        }
        "builtin/terrain/15_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/15_rough.jpg"))
        }
        "builtin/terrain/16_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/16_diff.jpg"))
        }
        "builtin/terrain/16_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/16_nor_gl.jpg"))
        }
        "builtin/terrain/16_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/16_rough.jpg"))
        }
        "builtin/terrain/17_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/17_diff.jpg"))
        }
        "builtin/terrain/17_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/17_nor_gl.jpg"))
        }
        "builtin/terrain/17_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/17_rough.jpg"))
        }
        "builtin/terrain/18_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/18_diff.jpg"))
        }
        "builtin/terrain/18_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/18_nor_gl.jpg"))
        }
        "builtin/terrain/18_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/18_rough.jpg"))
        }
        "builtin/terrain/19_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/19_diff.jpg"))
        }
        "builtin/terrain/19_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/19_nor_gl.jpg"))
        }
        "builtin/terrain/19_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/19_rough.jpg"))
        }
        "builtin/terrain/20_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/20_diff.jpg"))
        }
        "builtin/terrain/20_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/20_nor_gl.jpg"))
        }
        "builtin/terrain/20_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/20_rough.jpg"))
        }
        "builtin/terrain/21_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/21_diff.jpg"))
        }
        "builtin/terrain/21_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/21_nor_gl.jpg"))
        }
        "builtin/terrain/21_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/21_rough.jpg"))
        }
        "builtin/terrain/22_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/22_diff.jpg"))
        }
        "builtin/terrain/22_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/22_nor_gl.jpg"))
        }
        "builtin/terrain/22_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/22_rough.jpg"))
        }
        "builtin/terrain/23_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/23_diff.jpg"))
        }
        "builtin/terrain/23_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/23_nor_gl.jpg"))
        }
        "builtin/terrain/23_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/23_rough.jpg"))
        }
        "builtin/terrain/24_diff.jpg" => {
            Some(include_bytes!("../../../assets/terrain/24_diff.jpg"))
        }
        "builtin/terrain/24_nor_gl.jpg" => {
            Some(include_bytes!("../../../assets/terrain/24_nor_gl.jpg"))
        }
        "builtin/terrain/24_rough.jpg" => {
            Some(include_bytes!("../../../assets/terrain/24_rough.jpg"))
        }
        _ => None,
    }
}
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
            assert!(g.surface.maps.len() >= 3);
            for path in g.surface.maps.values() {
                let data = super::embedded(path).unwrap();
                assert!(maps.insert(data));
                let img = image::load_from_memory(data).unwrap();
                assert_eq!((img.width(), img.height()), (512, 512));
            }
        }
    }
}
