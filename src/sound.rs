// SPDX-License-Identifier: GPL-2.0-or-later
//! Sound alerts. The default sounds are synthesized (wooden "tok" for moves,
//! a heavier one for captures, a chime for notifications) and written as WAV
//! files; they are played with an external player (pw-play, paplay, aplay...).

use std::collections::HashMap;
use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::SoundConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sound {
    Move,
    Capture,
    Notify,
    LowTime,
}

pub struct SoundPlayer {
    cfg: SoundConfig,
    files: HashMap<Sound, PathBuf>,
    command: Option<String>,
}

const RATE: u32 = 44_100;

impl SoundPlayer {
    pub fn new(cfg: &SoundConfig) -> SoundPlayer {
        let mut files = HashMap::new();
        let dir = crate::ipc::runtime_dir().join("chesswm-sounds");
        let _ = std::fs::create_dir_all(&dir);
        let volume = cfg.volume.clamp(0.0, 1.0);
        let custom = [
            (Sound::Move, &cfg.move_file),
            (Sound::Capture, &cfg.capture_file),
            (Sound::Notify, &cfg.notify_file),
            (Sound::LowTime, &cfg.low_time_file),
        ];
        for (sound, file) in custom {
            let path = match file {
                Some(p) => expand_home(p),
                None => {
                    let path = dir.join(format!("{sound:?}.wav").to_lowercase());
                    let samples = synth(sound, volume);
                    if let Err(e) = std::fs::write(&path, wav_bytes(&samples)) {
                        crate::log!("não foi possível gravar {}: {e}", path.display());
                    }
                    path
                }
            };
            files.insert(sound, path);
        }
        let command = cfg.command.clone().filter(|c| !c.trim().is_empty()).or_else(detect_player);
        if cfg.enabled && command.is_none() {
            crate::log!("nenhum player de áudio encontrado (pw-play, paplay, aplay, ffplay); configure sound.command");
        }
        SoundPlayer { cfg: cfg.clone(), files, command }
    }

    pub fn config(&self) -> &SoundConfig {
        &self.cfg
    }

    pub fn play(&self, sound: Sound) {
        if !self.cfg.enabled {
            return;
        }
        let (Some(cmd), Some(file)) = (&self.command, self.files.get(&sound)) else { return };
        let quoted = format!("'{}'", file.display().to_string().replace('\'', "'\\''"));
        let line = if cmd.contains("{file}") { cmd.replace("{file}", &quoted) } else { format!("{cmd} {quoted}") };
        match Command::new("sh")
            .arg("-c")
            .arg(&line)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(e) => crate::log!("falha ao tocar som ({line}): {e}"),
        }
    }
}

fn expand_home(p: &Path) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => crate::config::home_dir().join(rest),
        Err(_) => p.to_path_buf(),
    }
}

fn detect_player() -> Option<String> {
    let candidates = [
        ("pw-play", "pw-play {file}"),
        ("paplay", "paplay {file}"),
        ("aplay", "aplay -q {file}"),
        ("ffplay", "ffplay -nodisp -autoexit -loglevel quiet {file}"),
    ];
    let path = std::env::var_os("PATH")?;
    for (bin, cmd) in candidates {
        if std::env::split_paths(&path).any(|d| d.join(bin).is_file()) {
            return Some(cmd.to_string());
        }
    }
    None
}

/// Damped sinusoid "modes", a cheap model of a wooden piece hitting the board.
struct Mode {
    freq: f32,
    amp: f32,
    decay_ms: f32,
}

fn render_modes(out: &mut [f32], start: usize, modes: &[Mode], click: f32, seed: &mut u32) {
    for (i, s) in out.iter_mut().enumerate().skip(start) {
        let t = (i - start) as f32 / RATE as f32;
        let tms = t * 1000.0;
        let attack = (tms / 1.2).min(1.0);
        let mut v = 0.0;
        for m in modes {
            v += m.amp * (-tms / m.decay_ms).exp() * (2.0 * PI * m.freq * t).sin();
        }
        // Short noise burst for the attack transient.
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (*seed >> 9) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0;
        v += click * noise * (-tms / 1.5).exp();
        *s += v * attack;
    }
}

fn synth(sound: Sound, volume: f32) -> Vec<f32> {
    let mut seed = 0x1234_5678u32;
    let ms = |n: f32| (n / 1000.0 * RATE as f32) as usize;
    let mut out;
    match sound {
        Sound::Move => {
            out = vec![0.0; ms(140.0)];
            let modes = [
                Mode { freq: 180.0, amp: 0.55, decay_ms: 16.0 },
                Mode { freq: 760.0, amp: 1.0, decay_ms: 20.0 },
                Mode { freq: 1210.0, amp: 0.55, decay_ms: 13.0 },
                Mode { freq: 1980.0, amp: 0.3, decay_ms: 8.0 },
                Mode { freq: 3010.0, amp: 0.15, decay_ms: 5.0 },
            ];
            render_modes(&mut out, 0, &modes, 0.35, &mut seed);
        }
        Sound::Capture => {
            out = vec![0.0; ms(190.0)];
            let modes = [
                Mode { freq: 150.0, amp: 0.7, decay_ms: 22.0 },
                Mode { freq: 590.0, amp: 1.0, decay_ms: 26.0 },
                Mode { freq: 980.0, amp: 0.7, decay_ms: 18.0 },
                Mode { freq: 1620.0, amp: 0.45, decay_ms: 11.0 },
                Mode { freq: 2650.0, amp: 0.25, decay_ms: 6.0 },
            ];
            render_modes(&mut out, 0, &modes, 0.5, &mut seed);
            let echo = [
                Mode { freq: 820.0, amp: 0.45, decay_ms: 14.0 },
                Mode { freq: 1450.0, amp: 0.25, decay_ms: 8.0 },
            ];
            render_modes(&mut out, ms(28.0), &echo, 0.2, &mut seed);
        }
        Sound::Notify => {
            out = vec![0.0; ms(650.0)];
            for (start, freq) in [(0.0, 880.0), (130.0, 1318.5)] {
                let modes = [
                    Mode { freq, amp: 0.6, decay_ms: 260.0 },
                    Mode { freq: freq * 2.0, amp: 0.15, decay_ms: 120.0 },
                    Mode { freq: freq * 3.0, amp: 0.06, decay_ms: 70.0 },
                ];
                render_modes(&mut out, ms(start), &modes, 0.0, &mut seed);
            }
        }
        Sound::LowTime => {
            out = vec![0.0; ms(420.0)];
            for start in [0.0, 200.0] {
                let modes = [
                    Mode { freq: 1046.5, amp: 0.6, decay_ms: 60.0 },
                    Mode { freq: 2093.0, amp: 0.2, decay_ms: 30.0 },
                ];
                render_modes(&mut out, ms(start), &modes, 0.05, &mut seed);
            }
        }
    }
    // Normalize and fade out the tail.
    let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-6);
    let gain = 0.85 * volume / peak;
    let len = out.len();
    let fade = ms(15.0).min(len);
    for (i, s) in out.iter_mut().enumerate() {
        *s *= gain;
        if i >= len - fade {
            *s *= (len - i) as f32 / fade as f32;
        }
    }
    out
}

fn wav_bytes(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synth_is_normalized() {
        for s in [Sound::Move, Sound::Capture, Sound::Notify, Sound::LowTime] {
            let v = synth(s, 1.0);
            let peak = v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.5 && peak <= 0.86, "{s:?} peak {peak}");
            assert_eq!(wav_bytes(&v).len(), 44 + v.len() * 2);
        }
    }
}
