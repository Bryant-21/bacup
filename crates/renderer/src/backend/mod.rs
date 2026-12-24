pub mod fo4;
pub mod sf;
pub mod sf_scene;

use crate::error::Result;
use crate::families::GameId;
use crate::gpu::Gpu;
use crate::ibl::{self, EnvCubes, IblTexture};

const SPECULAR_FACE_SIZE: u32 = 256;
const IRRADIANCE_FACE_SIZE: u32 = 32;
const LUT_SIZE: u32 = 512;

/// A game's image-based lighting inputs: the cube pair and its BRDF LUT.
pub(crate) struct GameEnv {
    pub cubes: EnvCubes,
    pub brdf_lut: IblTexture,
}

/// Per-game IBL resources, built once on first use (FO4 uses none).
#[derive(Default)]
pub(crate) struct GameIbl {
    pub starfield: Option<GameEnv>,
    pub fo76: Option<GameEnv>,
}

impl GameIbl {
    pub fn ensure(&mut self, gpu: &Gpu, game: GameId) -> Result<()> {
        match game {
            GameId::Starfield if self.starfield.is_none() => {
                let cubes = match ibl::build_environment_cubes(gpu, ibl::STARFIELD_ENVIRONMENT_EXR) {
                    Ok(cubes) => cubes,
                    Err(err) => {
                        log::warn!("Starfield HDR environment failed ({err}); using the procedural cubes");
                        procedural_cubes(gpu, "starfield")?
                    }
                };
                self.starfield = Some(GameEnv { cubes, brdf_lut: ibl::generate_sf_pbr_lut(gpu, LUT_SIZE)? });
            }
            GameId::Fo76 if self.fo76.is_none() => {
                // The studio environment, normalised in the FO76 shader to the rig's ambient level.
                let cubes = match ibl::build_environment_cubes(gpu, ibl::STARFIELD_ENVIRONMENT_EXR) {
                    Ok(cubes) => cubes,
                    Err(err) => {
                        log::warn!("studio HDR environment failed ({err}); FO76 uses the procedural cubes");
                        procedural_cubes(gpu, "fo76")?
                    }
                };
                self.fo76 = Some(GameEnv { cubes, brdf_lut: ibl::generate_brdf_lut_epic(gpu, LUT_SIZE)? });
            }
            _ => {}
        }
        Ok(())
    }
}

impl GameIbl {
    /// Replaces the Starfield environment with the procedural cubes, which are used whenever the
    /// bundled HDR file cannot be read.
    pub fn use_procedural_starfield(&mut self, gpu: &Gpu) -> Result<()> {
        self.starfield =
            Some(GameEnv { cubes: procedural_cubes(gpu, "starfield")?, brdf_lut: ibl::generate_sf_pbr_lut(gpu, LUT_SIZE)? });
        Ok(())
    }
}

fn procedural_cubes(gpu: &Gpu, game_id: &str) -> Result<EnvCubes> {
    Ok(EnvCubes {
        specular: ibl::create_default_specular_cubemap(gpu, game_id, SPECULAR_FACE_SIZE)?,
        irradiance: ibl::create_default_irradiance_cubemap(gpu, game_id, IRRADIANCE_FACE_SIZE)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_ibl_builds_once_per_game() {
        let Ok(gpu) = Gpu::headless() else { return };
        let mut ibl = GameIbl::default();
        ibl.ensure(&gpu, GameId::Fo4).unwrap();
        assert!(ibl.fo76.is_none() && ibl.starfield.is_none(), "FO4 uses no IBL");
        for game in [GameId::Fo76, GameId::Starfield] {
            ibl.ensure(&gpu, game).unwrap();
        }
        let id = |env: &Option<GameEnv>| env.as_ref().map(|e| e.brdf_lut.texture.clone());
        let (fo76, starfield) = (id(&ibl.fo76), id(&ibl.starfield));
        assert!(fo76.is_some() && starfield.is_some());
        for game in [GameId::Fo76, GameId::Starfield] {
            ibl.ensure(&gpu, game).unwrap();
        }
        assert_eq!((id(&ibl.fo76), id(&ibl.starfield)), (fo76, starfield), "second ensure reuses the cached LUTs");
    }
}
