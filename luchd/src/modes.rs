//! What a show to a TV without Luch leans to (SetMirrorMode): the least delay, a balance, or the best picture. "auto"
//! is the balance. Saved per TV (its row id), with "*" the one for every TV without its own.
//!
//! - Miracast: the biggest picture the sink offers is 4K only with "quality", or with "balance" when the screen here
//!   has more than Full HD's pixels (a 1920x1200 laptop's picture sent as 4K is the same picture, four times the
//!   bytes, decoded and scaled slower by the TV); "latency" keeps to Full HD.
//! - Cast Streaming: the playout delay the TV is asked for (`cast_delay_ms`), and the frame rate: a TV that drops many
//!   frames at 60 (a TCL's Cast on Android 9 dropped 18% and lagged 0.7 s; at 30 it dropped 2% and lagged 0.5 s) is
//!   noted and gets 30 from then on, but with "quality".

use crate::tv::cast_stream::DEFAULT_DELAY_MS;

/// The choices SetMirrorMode takes.
pub const CHOICES: [&str; 4] = ["auto", "latency", "balance", "quality"];
/// The saved choices (`row=choice` lines in luchd's config directory), and the key of the one for all.
const FILE: &str = "mirror-mode";
pub const ALL: &str = "*";
/// TVs noted as dropping frames at the full rate (`row=30`).
const FPS_FILE: &str = "mirror-fps";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Latency,
    Balance,
    Quality,
}

impl Mode {
    /// A choice's mode; "auto" is the balance.
    pub fn of(choice: &str) -> Option<Mode> {
        match choice {
            "auto" | "balance" => Some(Mode::Balance),
            "latency" => Some(Mode::Latency),
            "quality" => Some(Mode::Quality),
            _ => None,
        }
    }

    /// The biggest Miracast picture to take, given whether this computer encodes H.265 (only R2 sinks take 4K, in
    /// H.265) and the size of the screen shown here.
    pub fn wfd_max(self, hevc: bool, shown: Option<(u32, u32)>) -> (u32, u32) {
        let big_screen = shown.is_some_and(|(w, h)| w as u64 * h as u64 > 1920 * 1200);
        let four_k = hevc
            && match self {
                Mode::Quality => true,
                Mode::Balance => big_screen,
                Mode::Latency => false,
            };
        if four_k {
            (3840, 2160)
        } else {
            (1920, 1080)
        }
    }

    /// The playout delay a Cast Streaming TV is asked for (ms). The TV adds its own buffer to it.
    pub fn cast_delay_ms(self) -> u16 {
        match self {
            Mode::Latency => 40,
            Mode::Balance => DEFAULT_DELAY_MS,
            Mode::Quality => 250,
        }
    }

    /// The frame rate for a TV, `full` (60) unless it was noted dropping frames at it (`capped`), which "quality"
    /// does not heed.
    pub fn fps(self, full: u32, capped: Option<u32>) -> u32 {
        match (self, capped) {
            (Mode::Quality, _) | (_, None) => full,
            (_, Some(c)) => c.min(full),
        }
    }
}

/// The choice saved for a TV: its own, else the one for all, else "auto".
pub fn choice(row: &str) -> String {
    let all = crate::saved_choices(FILE);
    all.get(row)
        .or_else(|| all.get(ALL))
        .cloned()
        .unwrap_or_else(|| "auto".into())
}

/// The mode for a TV's next show.
pub fn mode(row: &str) -> Mode {
    Mode::of(&choice(row)).unwrap_or(Mode::Balance)
}

/// Saves a choice for a TV ("" or "*": for all).
pub fn set(row: &str, choice: &str) -> Result<(), String> {
    if !CHOICES.contains(&choice) {
        return Err(format!(
            "the mode is auto|latency|balance|quality, not {choice}"
        ));
    }
    let row = if row.is_empty() { ALL } else { row };
    crate::save_choice(FILE, row, choice);
    Ok(())
}

/// The frame rate a TV was noted taking, if any.
pub fn capped(row: &str) -> Option<u32> {
    crate::saved_choices(FPS_FILE)
        .get(row)
        .and_then(|v| v.parse().ok())
}

/// Takes back what was noted about a TV (ForgetKnown).
pub fn forget(row: &str) {
    let mut all = crate::saved_choices(FPS_FILE);
    if all.remove(row).is_some() {
        if let Ok(d) = crate::config_dir() {
            let text: String = all.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
            let _ = std::fs::write(d.join(FPS_FILE), text);
        }
    }
}

/// Notes a TV as taking `fps` from now on.
pub fn cap(row: &str, fps: u32) {
    crate::save_choice(FPS_FILE, row, &fps.to_string());
}

/// The rate to note for a TV from its Cast Streaming numbers so far, when it drops too many frames at `fps`: half
/// of it, once enough frames went (`frames`, `dropped`: the sender's counts) to judge. A TV that keeps up gives None.
pub fn judge(fps: u32, frames: u64, dropped: u64) -> Option<u32> {
    const ENOUGH: u64 = 300;
    (fps > 30 && frames >= ENOUGH && dropped * 100 > frames * 5).then_some(30)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_is_the_balance_and_each_mode_leans_its_way() {
        assert_eq!(Mode::of("auto"), Some(Mode::Balance));
        assert_eq!(Mode::of("fast"), None);
        let laptop = Some((1920, 1200));
        let monitor = Some((3840, 2160));
        assert_eq!(Mode::Balance.wfd_max(true, laptop), (1920, 1080));
        assert_eq!(Mode::Balance.wfd_max(true, monitor), (3840, 2160));
        assert_eq!(Mode::Quality.wfd_max(true, laptop), (3840, 2160));
        assert_eq!(
            Mode::Quality.wfd_max(false, monitor),
            (1920, 1080),
            "4K is H.265's"
        );
        assert_eq!(Mode::Latency.wfd_max(true, monitor), (1920, 1080));
        assert!(Mode::Latency.cast_delay_ms() < Mode::Balance.cast_delay_ms());
        assert!(Mode::Quality.cast_delay_ms() > Mode::Balance.cast_delay_ms());
        assert_eq!(Mode::Balance.fps(60, Some(30)), 30);
        assert_eq!(Mode::Latency.fps(60, Some(30)), 30);
        assert_eq!(Mode::Quality.fps(60, Some(30)), 60);
        assert_eq!(Mode::Balance.fps(60, None), 60);
    }

    /// The TCL's numbers: 18% dropped at 60 is noted; 2.5% at 30, or too few frames yet, is not.
    #[test]
    fn a_tv_dropping_many_frames_is_noted_for_thirty() {
        assert_eq!(judge(60, 5753, 1033), Some(30));
        assert_eq!(judge(60, 3059, 77), None);
        assert_eq!(judge(60, 200, 100), None, "too few to judge");
        assert_eq!(judge(30, 3059, 1000), None, "30 already");
    }
}
