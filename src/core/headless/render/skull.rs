//! The geometry of a player head: the 8 px head cube and its slightly larger hat layer, laid out on the skin the way the
//! game's skull model is.

use super::entity::{Data, Entity, Pose, Profile};

const HEAD: u32 = 12802;
const WALL_HEAD: u32 = 12834;
const WALL_HEAD_END: u32 = 12842;
const FACINGS: [(f32, [f32; 2]); 4] = [(180.0, [0.0, -1.0]), (0.0, [0.0, 1.0]), (90.0, [-1.0, 0.0]), (270.0, [1.0, 0.0])];

/// The yaw (Minecraft degrees, 0 faces south) of a player head block state and how far its centre sits from the block's
/// centre; `None` for any other state.
pub fn placed(state: u32) -> Option<(f32, [f32; 2])> {
    match state {
        HEAD..WALL_HEAD => Some((((state - HEAD) % 16) as f32 * 22.5, [0.0; 2])),
        WALL_HEAD..WALL_HEAD_END => {
            let (yaw, dir) = FACINGS[((state - WALL_HEAD) / 2 % 4) as usize];
            Some((yaw, [-dir[0] * 0.25, -dir[1] * 0.25]))
        }
        _ => None,
    }
}

/// The skull blocks among `skulls` that still stand, as entities standing on the base of their head.
pub fn entities(skulls: &[([i32; 3], Profile)], state: impl Fn(i32, i32, i32) -> u32) -> Vec<Entity> {
    skulls
        .iter()
        .enumerate()
        .filter_map(|(i, ([x, y, z], profile))| {
            let (yaw, shift) = placed(state(*x, *y, *z))?;
            let wall = shift != [0.0; 2];
            let pos = [f64::from(*x) + 0.5 + f64::from(shift[0]), f64::from(*y) + if wall { 0.25 } else { 0.0 }, f64::from(*z) + 0.5 + f64::from(shift[1])];
            Some(Entity { id: i32::MIN + i as i32, kind: "skull", pos, yaw, pitch: 0.0, head_yaw: yaw, baby: false, pose: Pose::Standing, flags: 0, name: None, equipment: Default::default(), data: Data::Skull { profile: profile.clone() } })
        })
        .collect()
}

/// One face: corners as seen from outside (top left, bottom left, bottom right, top right) and their skin coordinates, 0..1.
pub struct Face {
    pub pos: [[f32; 3]; 4],
    pub uv: [[f32; 2]; 4],
}

/// The six faces of a head cube grown by `grow` pixels on every side, with its skin region starting at pixel `u0` on the
/// top row (0 for the head, 32 for the hat layer). Blocks: the cube stands on the origin, centred, its face towards +Z.
pub fn faces(grow: f32, u0: f32) -> [Face; 6] {
    let (h, lo, hi) = ((4.0 + grow) / 16.0, -grow / 16.0, (8.0 + grow) / 16.0);
    let uv = |u: f32, v: f32| {
        let (a, b) = ([u / 64.0, v / 64.0], [(u + 8.0) / 64.0, (v + 8.0) / 64.0]);
        [[a[0], a[1]], [a[0], b[1]], [b[0], b[1]], [b[0], a[1]]]
    };
    [
        Face { pos: [[-h, hi, h], [-h, lo, h], [h, lo, h], [h, hi, h]], uv: uv(u0 + 8.0, 8.0) },
        Face { pos: [[h, hi, -h], [h, lo, -h], [-h, lo, -h], [-h, hi, -h]], uv: uv(u0 + 24.0, 8.0) },
        Face { pos: [[-h, hi, -h], [-h, lo, -h], [-h, lo, h], [-h, hi, h]], uv: uv(u0, 8.0) },
        Face { pos: [[h, hi, h], [h, lo, h], [h, lo, -h], [h, hi, -h]], uv: uv(u0 + 16.0, 8.0) },
        Face { pos: [[-h, hi, -h], [-h, hi, h], [h, hi, h], [h, hi, -h]], uv: uv(u0 + 8.0, 0.0) },
        Face { pos: [[-h, lo, h], [-h, lo, -h], [h, lo, -h], [h, lo, h]], uv: uv(u0 + 16.0, 0.0) },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_face_is_the_skins_face_and_looks_towards_plus_z() {
        let head = faces(0.0, 0.0);
        assert!(head[0].pos.iter().all(|p| p[2] == 0.25));
        assert_eq!(head[0].uv[0], [8.0 / 64.0, 8.0 / 64.0]);
        assert_eq!(head[0].uv[2], [16.0 / 64.0, 16.0 / 64.0]);
        assert!(head[4].pos.iter().all(|p| p[1] == 0.5));
    }

    #[test]
    fn head_blocks_turn_in_sixteenths_and_wall_heads_sit_against_their_wall() {
        assert_eq!(placed(HEAD + 3), Some((67.5, [0.0; 2])));
        assert_eq!(placed(HEAD + 16 + 4), Some((90.0, [0.0; 2])));
        assert_eq!(placed(WALL_HEAD), Some((180.0, [0.0, 0.25])));
        assert_eq!(placed(WALL_HEAD + 5), Some((90.0, [0.25, 0.0])));
        assert_eq!(placed(HEAD - 1), None);
        assert_eq!(placed(WALL_HEAD_END), None);
    }

    #[test]
    fn only_skulls_that_still_stand_become_entities() {
        let at = [([1, 64, 2], Profile::default()), ([5, 64, 5], Profile::default())];
        let found = entities(&at, |x, _, _| if x == 1 { HEAD + 4 } else { 1 });
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].pos, found[0].yaw), ([1.5, 64.0, 2.5], 90.0));
    }

    #[test]
    fn the_hat_layer_is_larger_and_reads_the_second_skin_region() {
        let hat = faces(0.25, 32.0);
        assert_eq!(hat[0].uv[0], [40.0 / 64.0, 8.0 / 64.0]);
        assert!(hat[0].pos[2][2] > 0.25);
        assert!(hat.iter().flat_map(|f| f.uv).all(|[u, v]| (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v)));
    }
}
