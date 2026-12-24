use crate::phase::LogLevel;
use crate::game::Game;
use materials_native::convert::{ConvertLogLevel, Game as MaterialGame};

pub(crate) fn material_game(game: Game) -> MaterialGame {
    match game {
        Game::Fo3 => MaterialGame::Fo3,
        Game::Fnv => MaterialGame::Fnv,
        Game::Fo4 => MaterialGame::Fo4,
        Game::Fo76 => MaterialGame::Fo76,
        Game::Skyrim => MaterialGame::Skyrim,
        Game::SkyrimSe => MaterialGame::SkyrimSe,
        Game::Starfield => MaterialGame::Starfield,
        Game::Oblivion => MaterialGame::Oblivion,
    }
}

pub(crate) fn phase_log_level(level: ConvertLogLevel) -> LogLevel {
    match level {
        ConvertLogLevel::Info => LogLevel::Info,
        ConvertLogLevel::Warn => LogLevel::Warn,
        ConvertLogLevel::Error => LogLevel::Error,
    }
}
