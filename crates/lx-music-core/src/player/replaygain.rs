//! Tag-only ReplayGain: no scans or network activity, missing tags mean unity.
use super::diagnostics::ReplayGainMode;
use lofty::{
    prelude::TaggedFileExt,
    tag::{ItemKey, Tag},
};

fn number(value: Option<&str>) -> Option<f32> {
    let value = value?
        .trim()
        .trim_end_matches(['d', 'D', 'b', 'B'])
        .trim()
        .parse::<f32>()
        .ok()?;
    value.is_finite().then_some(value)
}

pub fn from_tag(tag: &Tag, mode: ReplayGainMode) -> f32 {
    let (gain, peak) = match mode {
        ReplayGainMode::Off => return 1.0,
        ReplayGainMode::Track => (ItemKey::ReplayGainTrackGain, ItemKey::ReplayGainTrackPeak),
        ReplayGainMode::Album => (ItemKey::ReplayGainAlbumGain, ItemKey::ReplayGainAlbumPeak),
    };
    let Some(gain) = number(tag.get_string(&gain)) else {
        return if mode == ReplayGainMode::Album {
            from_tag(tag, ReplayGainMode::Track)
        } else {
            1.0
        };
    };
    let multiplier = 10f32.powf(gain.clamp(-30.0, 20.0) / 20.0);
    // Without a trustworthy peak, never boost above unity.
    let ceiling = number(tag.get_string(&peak))
        .filter(|peak| *peak > 0.0)
        .map(|peak| 1.0 / peak)
        .unwrap_or(1.0);
    multiplier.min(ceiling)
}

pub(super) fn read_playback_info(
    path: &std::path::Path,
    mode: ReplayGainMode,
) -> (f32, Option<String>) {
    let options = lofty::config::ParseOptions::new()
        .read_tags(mode != ReplayGainMode::Off)
        .read_cover_art(false);
    let Some(file) = lofty::probe::Probe::open(path)
        .ok()
        .and_then(|probe| probe.guess_file_type().ok())
        .and_then(|probe| probe.options(options).read().ok())
    else {
        return (1.0, None);
    };
    let gain = file
        .primary_tag()
        .or_else(|| file.first_tag())
        .map(|tag| from_tag(tag, mode))
        .unwrap_or(1.0);
    (gain, Some(super::local::quality_label(&file)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gain_honors_mode_peak_missing_and_invalid_tags() {
        let mut tag = Tag::new(lofty::tag::TagType::VorbisComments);
        assert_eq!(from_tag(&tag, ReplayGainMode::Track), 1.0);
        tag.insert_text(ItemKey::ReplayGainTrackGain, "-6.0206 dB".into());
        assert!((from_tag(&tag, ReplayGainMode::Track) - 0.5).abs() < 0.0001);
        assert!((from_tag(&tag, ReplayGainMode::Album) - 0.5).abs() < 0.0001);
        tag.insert_text(ItemKey::ReplayGainAlbumGain, "6 dB".into());
        tag.insert_text(ItemKey::ReplayGainAlbumPeak, "0.8".into());
        assert_eq!(from_tag(&tag, ReplayGainMode::Album), 1.25);
        assert_eq!(from_tag(&tag, ReplayGainMode::Off), 1.0);
        for invalid in ["NaN", "inf", "broken"] {
            tag.insert_text(ItemKey::ReplayGainTrackGain, invalid.into());
            assert_eq!(from_tag(&tag, ReplayGainMode::Track), 1.0);
        }
    }
}
