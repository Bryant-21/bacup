//! Clip slicing and repetition shared by legacy weapon staging and FNV creature automatic attacks.

use conv_core::error::ConversionError;
pub fn repeat_fire_clip(
    clip: &super::AnimationClip,
    repeats: usize,
    interval: f64,
) -> Result<super::AnimationClip, ConversionError> {
    if repeats == 0
        || !interval.is_finite()
        || interval <= 0.0
        || !clip.duration.is_finite()
        || clip.duration <= 0.0
    {
        return Err(ConversionError::InvalidData("invalid automatic clip cadence".into()));
    }
    let mut result = clip.clone();
    let original_duration = clip.duration * repeats as f64;
    let count = (original_duration / interval).round().max(1.0) as usize;
    // Close on a shot boundary so the final-to-first interval preserves WEAP cadence.
    result.duration = count as f64 * interval;
    let time_scale = result.duration / original_duration;
    for channel in &mut result.channels {
        for keys in [
            &mut channel.rotations,
            &mut channel.translations,
            &mut channel.scales,
        ] {
            let original = keys.clone();
            keys.clear();
            for cycle in 0..repeats {
                for key in &original {
                    if cycle + 1 < repeats && key.time >= clip.duration - 1e-6 {
                        continue;
                    }
                    let mut key = key.clone();
                    key.time = (key.time + cycle as f64 * clip.duration) * time_scale;
                    keys.push(key);
                }
            }
        }
    }
    for channel in &mut result.float_channels {
        let original = channel.keyframes.clone();
        channel.keyframes.clear();
        for cycle in 0..repeats {
            channel.keyframes.extend(original.iter().filter(|key| {
                cycle + 1 == repeats || key.time < clip.duration - 1e-6
            }).map(|key| {
                let mut key = key.clone();
                key.time = (key.time + cycle as f64 * clip.duration) * time_scale;
                key
            }));
        }
    }
    result.events.clear();
    for cycle in 0..repeats {
        result.events.extend(
            clip.events
                .iter()
                .filter(|event| event.text != "weaponFire")
                .map(|event| super::AnimationEvent {
                    time: (event.time + cycle as f64 * clip.duration) * time_scale,
                    source_time: event.source_time,
                    text: event.text.clone(),
                }),
        );
    }
    for index in 0..count {
        result.events.push(super::AnimationEvent {
            time: (index as f64 * interval).max(0.00001),
            source_time: index as f64 * interval,
            text: "weaponFire".into(),
        });
    }
    result
        .events
        .sort_by(|left, right| left.time.total_cmp(&right.time));
    Ok(result)
}

pub fn slice_clip(
    clip: &super::AnimationClip,
    start: f64,
    end: f64,
    drop_start_events: bool,
) -> Result<super::AnimationClip, ConversionError> {
    if !start.is_finite()
        || !end.is_finite()
        || start < 0.0
        || end <= start
        || end > clip.duration + 1.0e-5
    {
        return Err(ConversionError::InvalidData("invalid source weapon clip slice".into()));
    }
    let mut result = clip.clone();
    result.duration = end - start;
    for channel in &mut result.channels {
        for keys in [
            &mut channel.rotations,
            &mut channel.translations,
            &mut channel.scales,
        ] {
            let mut times = vec![start, end];
            times.extend(
                keys.iter()
                    .map(|key| key.time)
                    .filter(|time| *time > start && *time < end),
            );
            times.sort_by(f64::total_cmp);
            let original = keys.clone();
            *keys = times
                .into_iter()
                .map(|time| super::AnimationKeyframe {
                    time: time - start,
                    value: super::interp_keyframes(&original, time),
                    interpolation: super::Interpolation::Linear,
                })
                .collect();
        }
    }
    for channel in &mut result.float_channels {
        let original = channel.keyframes.clone();
        let mut times = vec![start, end];
        times.extend(original.iter().map(|key| key.time).filter(|time| *time > start && *time < end));
        times.sort_by(f64::total_cmp);
        channel.keyframes = times.into_iter().map(|time| super::AnimationKeyframe {
            time: time - start,
            value: super::interp_keyframes(&original, time),
            interpolation: super::Interpolation::Linear,
        }).collect();
    }
    result.events.retain(|event| {
        event.time >= start
            && event.time <= end
            && (!drop_start_events || event.time > start + 1.0e-5)
    });
    for event in &mut result.events {
        event.time -= start;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_fire_loop_closes_on_whole_shots_and_rejects_invalid_duration() {
        let clip = crate::AnimationClip {
            duration: 1.0 / 9.0,
            channels: vec![crate::BoneChannel {
                bone_name: "Barrel".into(),
                translations: [0.0, 1.0 / 9.0]
                    .map(|time| crate::AnimationKeyframe {
                        time,
                        value: vec![time, 0.0, 0.0],
                        interpolation: crate::Interpolation::Linear,
                    })
                    .to_vec(),
                rotations: Vec::new(),
                scales: Vec::new(),
            }],
            ..Default::default()
        };
        let interval = f64::from(6.67f32).recip();
        let repeated = repeat_fire_clip(&clip, 27, interval).unwrap();
        assert_eq!(repeated.duration, 20.0 * interval);
        assert_eq!(
            repeated.channels[0].translations.last().unwrap().time,
            repeated.duration
        );
        assert_eq!(repeated.events.len(), 20);
        for (index, event) in repeated.events.iter().enumerate() {
            assert!((event.time - (index as f64 * interval).max(0.00001)).abs() < 1e-9);
        }
        assert!((repeated.duration - repeated.events.last().unwrap().time - interval).abs() < 1e-9);
        {
            for duration in [0.0, -1.0, f64::NAN, f64::INFINITY] {
                let clip = crate::AnimationClip {
                    duration,
                    ..Default::default()
                };
                assert!(repeat_fire_clip(&clip, 1, 0.1).is_err());
            }
        }
    }
}
