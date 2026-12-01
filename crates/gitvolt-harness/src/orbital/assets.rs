//! Every binary file in Orbital's history, by path and version, drawn, synthesized or typeset
//! by our own code (`media`, `orbital::art`, `scenes`, `glyphs`, `design_doc`).

use super::{art, data, design_doc, glyphs, scenes};
use crate::media::canvas::{Canvas, Dither, tone};
use crate::media::palette::{TEAL, VIOLET};
use crate::media::{audio, encoded, gif, ico, svg};

pub fn bytes(path: &str, version: u16) -> Vec<u8> {
    let named =
        |prefix: &str, ext: &str| path.strip_prefix(prefix).and_then(|p| p.strip_suffix(ext));
    if let Some(n) = named("assets/sprites/ships/", ".png") {
        return art::ship(
            match n {
                "prospector" => "miner",
                "tanker" => "freighter",
                n => n,
            },
            version,
        )
        .to_png();
    }
    if let Some(n) = named("assets/sprites/stations/", ".png") {
        return art::station(n, version).to_png();
    }
    if let Some(n) = named("assets/sprites/planets/", ".png") {
        return art::planet(n, version).to_png();
    }
    if let Some(n) = named("assets/ui/icons/", ".png") {
        return art::icon(n, version).to_png();
    }
    if let Some(n) = named("assets/ui/icons/", ".svg") {
        return svg::from_canvas(&art::icon(n, version), 2).into_bytes();
    }
    if let Some(kind) = named("press/img/screenshot-", ".png") {
        return scenes::screenshot(kind, version).scaled(2).to_png();
    }
    if let Some(n) = named("assets/audio/sfx/", ".wav") {
        let samples = match n {
            "engine_hum" => audio::engine_hum(version),
            "laser" => audio::laser(version),
            "docking_chime" => audio::docking_chime(version),
            "explosion" => audio::explosion(),
            "ui_click" => audio::ui_click(),
            "cargo_clank" => audio::cargo_clank(),
            other => panic!("no sound effect {other}"),
        };
        return audio::wav(&samples);
    }
    match path {
        "assets/sprites/asteroids.png" => art::asteroids(version).to_png(),
        "assets/sprites/fx/explosion.png" => art::explosion(version).to_png(),
        "assets/sprites/fx/thruster.png" => art::thruster(version).to_png(),
        "assets/title/title.png" => scenes::title(version).to_png(),
        "press/img/title.png" => scenes::title(version).scaled(2).to_png(),
        "assets/fonts/OrbitalHud.ttf" => glyphs::hud_font(version),
        "assets/audio/music/menu-loop.ogg" => encoded::MENU_LOOP.to_vec(),
        "docs/design/orbital-design.pdf" => design_doc::pdf(version),
        "press/trailer.webm" => if version >= 2 {
            encoded::TRAILER_V2
        } else {
            encoded::TRAILER_V1
        }
        .to_vec(),
        "docs/devlog/img/thruster.gif" => thruster_gif(version),
        "docs/devlog/img/orbit-map.png" => scenes::screenshot("orbit", 1).to_png(),
        "crates/orbital-game/assets/orbital.ico" => {
            ico::ico(&[16, 32, 48, 256].map(|s| app_icon(version, s)))
        }
        "saves/sample.orbsave" => data::orbsave(version),
        _ => panic!("no asset {path} v{version}"),
    }
}

/// The scout with its flame flickering, 4× (the devlog's animation).
fn thruster_gif(version: u16) -> Vec<u8> {
    let ship = art::ship("scout", 1);
    let frames: Vec<Canvas> = art::thruster_frames(version)
        .iter()
        .map(|flame| {
            let mut c = Canvas::new(ship.w.max(flame.w) + 2, ship.h + flame.h);
            c.blit(flame, (c.w as i32 - flame.w as i32) / 2, ship.h as i32 - 2);
            c.blit(&ship, (c.w as i32 - ship.w as i32) / 2, 0);
            c.scaled(4)
        })
        .collect();
    gif::animated(&frames, 8)
}

/// The game's icon: the scout on a disc (teal, then violet from v2).
pub fn app_icon(version: u16, size: u32) -> Canvas {
    let ramp = if version >= 2 { VIOLET } else { TEAL };
    let mut c = Canvas::new(size, size);
    let r = size as f32 / 2.0;
    for y in 0..size as i32 {
        for x in 0..size as i32 {
            let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
            if dx.hypot(dy) <= r - 0.5 {
                c.set(
                    x,
                    y,
                    tone(
                        ramp,
                        0.25 + 0.5 * (1.0 - y as f32 / size as f32),
                        x,
                        y,
                        Dither::Bayer,
                    ),
                );
            }
        }
    }
    let ship = art::ship("scout", version.min(2));
    let k = (size * 2 / 3 / ship.h).max(1);
    let s = ship.scaled(k);
    c.blit(
        &s,
        (size as i32 - s.w as i32) / 2,
        (size as i32 - s.h as i32) / 2,
    );
    c
}

#[cfg(test)]
mod tests;
