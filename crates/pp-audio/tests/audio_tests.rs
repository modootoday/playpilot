use pp_audio::{
    AudioBackend, AudioBus, AudioListener, AudioMixer, AudioOcclusionParams, MAX_SYNTH_VOICES,
    MusicStemState, NullAudioBackend, ProceduralSfxKind, ProceduralSynth, ReverbZone,
    SPEED_OF_SOUND_MPS, SoftLimiter, SoundPlayDesc, SpatialDspState, SpatialParams,
    compute_doppler_ratio, compute_spatial_gains, sample_reverb_mix,
};
use pp_base::{EngineError, Vec3};

fn approx_eq(a: f32, b: f32, eps: f32) {
    assert!(
        (a - b).abs() <= eps,
        "expected {a} to be within {eps} of {b} (diff = {})",
        (a - b).abs()
    );
}

#[test]
fn mixer_bus_hierarchy_mute_and_snapshot_restore() {
    let mut mixer = AudioMixer::new();
    for bus in AudioBus::ALL {
        assert_eq!(mixer.volume(bus), 1.0);
        assert!(!mixer.is_muted(bus));
        assert_eq!(mixer.effective_gain(bus), 1.0);
    }

    mixer.set_volume(AudioBus::Master, 0.5).unwrap();
    mixer.set_volume(AudioBus::Sfx, 0.8).unwrap();
    mixer.set_volume(AudioBus::Music, 0.6).unwrap();
    approx_eq(mixer.effective_gain(AudioBus::Master), 0.5, 1e-6);
    approx_eq(mixer.effective_gain(AudioBus::Sfx), 0.4, 1e-6);
    approx_eq(mixer.effective_gain(AudioBus::Music), 0.3, 1e-6);
    approx_eq(mixer.effective_gain(AudioBus::Ui), 0.5, 1e-6);

    let snap = mixer.snapshot();

    mixer.set_muted(AudioBus::Sfx, true);
    assert!(mixer.is_effectively_muted(AudioBus::Sfx));
    assert!(!mixer.is_effectively_muted(AudioBus::Music));
    assert_eq!(mixer.effective_gain(AudioBus::Sfx), 0.0);
    approx_eq(mixer.effective_gain(AudioBus::Music), 0.3, 1e-6);

    mixer.set_muted(AudioBus::Master, true);
    for bus in AudioBus::ALL {
        assert!(mixer.is_effectively_muted(bus));
        assert_eq!(mixer.effective_gain(bus), 0.0);
        assert_eq!(mixer.mix_stereo(bus, 1.0, -1.0), (0.0, 0.0));
    }

    mixer.restore(&snap).unwrap();
    assert!(!mixer.is_effectively_muted(AudioBus::Master));
    assert!(!mixer.is_effectively_muted(AudioBus::Sfx));
    approx_eq(mixer.effective_gain(AudioBus::Sfx), 0.4, 1e-6);
    approx_eq(mixer.effective_gain(AudioBus::Music), 0.3, 1e-6);

    assert!(matches!(
        mixer.set_volume(AudioBus::Voice, -0.1),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        mixer.set_volume(AudioBus::Ambient, f32::NAN),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        mixer.set_volume(AudioBus::Ui, f32::INFINITY),
        Err(EngineError::InvalidArgument(_))
    ));
}

#[test]
fn soft_limiter_bounds_peaks_smoothly_and_sanitizes_nans() {
    let limiter = SoftLimiter::new(0.7, 0.98).unwrap();

    // Linear passthrough below threshold.
    assert_eq!(limiter.process_sample(0.0), 0.0);
    assert_eq!(limiter.process_sample(0.5), 0.5);
    assert_eq!(limiter.process_sample(-0.7), -0.7);

    // Continuity at knee onset.
    approx_eq(limiter.process_sample(0.7001), 0.7001, 1e-4);

    // Odd symmetry and monotonic soft bounding under severe overdrive.
    let mut prev = 0.7;
    for input in [0.8, 1.0, 2.0, 10.0, 1_000.0, 1e20] {
        let pos = limiter.process_sample(input);
        let neg = limiter.process_sample(-input);
        assert!(pos.is_finite());
        assert!(pos <= limiter.ceiling);
        assert!(pos >= prev - 1e-6);
        approx_eq(pos, -neg, 1e-6);
        prev = pos;
    }

    // NaN and infinities never escape.
    assert_eq!(limiter.process_sample(f32::NAN), 0.0);
    assert_eq!(limiter.process_sample(f32::INFINITY), limiter.ceiling);
    assert_eq!(limiter.process_sample(f32::NEG_INFINITY), -limiter.ceiling);

    // Stereo-linked limiting preserves pan ratio and isolates NaNs per channel.
    let (l, r) = limiter.process_frame(4.0, 2.0);
    assert!(l.is_finite() && r.is_finite());
    assert!(l <= limiter.ceiling && r <= limiter.ceiling);
    approx_eq(l / r, 2.0, 1e-5);

    let (nl, nr) = limiter.process_frame(f32::NAN, 0.5);
    assert_eq!(nl, 0.0);
    approx_eq(nr, 0.5, 1e-6);

    let (il, ir) = limiter.process_frame(f32::INFINITY, 0.5);
    assert_eq!(il, limiter.ceiling);
    approx_eq(ir, 0.5, 1e-6);

    let mut buffer = [0.2, 5.0, -5.0, f32::NAN, f32::NEG_INFINITY];
    limiter.process_buffer(&mut buffer);
    for sample in buffer {
        assert!(sample.is_finite() && sample.abs() <= limiter.ceiling);
    }

    // Invalid configuration is rejected.
    assert!(SoftLimiter::new(1.0, 1.0).is_err());
    assert!(SoftLimiter::new(-0.1, 1.0).is_err());
    assert!(SoftLimiter::new(0.5, 0.0).is_err());
    assert!(SoftLimiter::new(f32::NAN, 1.0).is_err());
}

#[test]
fn spatial_equal_power_pan_symmetry_and_attenuation() {
    let listener = AudioListener::new(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
    let params = SpatialParams::new(2.0, 20.0, 1.0).unwrap();

    // Dead center (straight ahead at ref distance).
    let front = compute_spatial_gains(&listener, Vec3::new(0.0, 0.0, -2.0), &params);
    approx_eq(front.distance_gain, 1.0, 1e-6);
    approx_eq(front.left, front.right, 1e-6);
    approx_eq(
        front.left * front.left + front.right * front.right,
        1.0,
        1e-5,
    );

    // Co-located source plays centered at full gain.
    let origin = compute_spatial_gains(&listener, Vec3::ZERO, &params);
    approx_eq(origin.distance_gain, 1.0, 1e-6);
    approx_eq(origin.left, origin.right, 1e-6);

    // Hard left and hard right symmetry at ref distance.
    let left = compute_spatial_gains(&listener, Vec3::new(-2.0, 0.0, 0.0), &params);
    let right = compute_spatial_gains(&listener, Vec3::new(2.0, 0.0, 0.0), &params);
    approx_eq(left.left, right.right, 1e-6);
    approx_eq(left.right, right.left, 1e-6);
    approx_eq(left.left, 1.0, 1e-6);
    approx_eq(left.right, 0.0, 1e-6);

    // Constant equal-power energy across arbitrary angles at ref distance.
    for deg in (-90..=90).step_by(15) {
        let rad = (deg as f32).to_radians();
        let pos = Vec3::new(rad.sin() * 2.0, 0.0, -rad.cos() * 2.0);
        let g = compute_spatial_gains(&listener, pos, &params);
        let power = g.left * g.left + g.right * g.right;
        approx_eq(power, 1.0, 1e-5);
    }

    // Inverse-distance attenuation: at 2 * ref_distance with rolloff = 1.0 => gain = 0.5.
    let half = compute_spatial_gains(&listener, Vec3::new(0.0, 0.0, -4.0), &params);
    approx_eq(half.distance_gain, 0.5, 1e-6);
    assert!(half.left < front.left && half.right < front.right);

    // Beyond max_distance => completely silent.
    let far = compute_spatial_gains(&listener, Vec3::new(0.0, 0.0, -20.0), &params);
    assert_eq!(far.distance_gain, 0.0);
    assert_eq!(far.left, 0.0);
    assert_eq!(far.right, 0.0);

    // Zero rolloff preserves unity gain inside max_distance.
    let flat_params = SpatialParams::new(1.0, 10.0, 0.0).unwrap();
    let flat = compute_spatial_gains(&listener, Vec3::new(0.0, 0.0, -9.0), &flat_params);
    approx_eq(flat.distance_gain, 1.0, 1e-6);

    // Degenerate listener axes and NaN positions never produce NaNs.
    let degenerate = AudioListener::new(Vec3::ZERO, Vec3::Y, Vec3::Y);
    let deg_gains = compute_spatial_gains(&degenerate, Vec3::new(2.0, 0.0, 0.0), &params);
    assert!(deg_gains.left.is_finite() && deg_gains.right.is_finite());

    let nan_gains = compute_spatial_gains(&listener, Vec3::new(f32::NAN, 0.0, 0.0), &params);
    assert_eq!(nan_gains.left, 0.0);
    assert_eq!(nan_gains.right, 0.0);
    assert_eq!(nan_gains.distance_gain, 0.0);

    assert!(SpatialParams::new(0.0, 10.0, 1.0).is_err());
    assert!(SpatialParams::new(5.0, 4.0, 1.0).is_err());
    assert!(SpatialParams::new(1.0, 10.0, -0.5).is_err());
}

#[test]
fn reverb_zone_smooth_falloff_and_overlap_blending() {
    let cave = ReverbZone::new(Vec3::ZERO, 10.0, 0.8, 2.4).unwrap();
    let hall = ReverbZone::new(Vec3::new(8.0, 0.0, 0.0), 10.0, 0.5, 1.2).unwrap();
    let zones = [cave, hall];

    // Outside all zones.
    let dry = sample_reverb_mix(Vec3::new(50.0, 0.0, 0.0), &zones);
    assert_eq!(dry.wet_mix, 0.0);
    assert_eq!(dry.decay_sec, 0.0);

    // Exact center of a single zone.
    let single = sample_reverb_mix(Vec3::ZERO, &[cave]);
    approx_eq(single.wet_mix, 0.8, 1e-6);
    approx_eq(single.decay_sec, 2.4, 1e-6);

    // Halfway to boundary: smoothstep(0.5) == 0.5.
    let mid = sample_reverb_mix(Vec3::new(5.0, 0.0, 0.0), &[cave]);
    approx_eq(mid.wet_mix, 0.4, 1e-6);
    approx_eq(mid.decay_sec, 2.4, 1e-6);

    // Boundary edge fades cleanly to zero.
    let edge = sample_reverb_mix(Vec3::new(10.0, 0.0, 0.0), &[cave]);
    assert_eq!(edge.wet_mix, 0.0);
    assert_eq!(edge.decay_sec, 0.0);

    // Overlap produces higher wet mix than either zone alone at midpoint, bounded in [0, 1],
    // with decay time strictly between the two zones' decays.
    let overlap = sample_reverb_mix(Vec3::new(4.0, 0.0, 0.0), &zones);
    assert!(overlap.wet_mix > 0.4 && overlap.wet_mix <= 1.0);
    assert!(overlap.decay_sec > 1.2 && overlap.decay_sec < 2.4);

    // NaN position yields dry default.
    let nan_sample = sample_reverb_mix(Vec3::new(f32::NAN, 0.0, 0.0), &zones);
    assert_eq!(nan_sample.wet_mix, 0.0);
    assert_eq!(nan_sample.decay_sec, 0.0);

    // Invalid zone parameters are rejected.
    assert!(ReverbZone::new(Vec3::ZERO, 0.0, 0.5, 1.0).is_err());
    assert!(ReverbZone::new(Vec3::ZERO, 5.0, 1.5, 1.0).is_err());
    assert!(ReverbZone::new(Vec3::ZERO, 5.0, 0.5, -1.0).is_err());
}

#[test]
fn music_stem_crossfade_preserves_equal_power_energy() {
    let calm = MusicStemState::from_tension(0.0);
    approx_eq(calm.calm, 1.0, 1e-6);
    approx_eq(calm.explore, 0.0, 1e-6);
    approx_eq(calm.combat, 0.0, 1e-6);
    approx_eq(calm.boss, 0.0, 1e-6);

    let explore = MusicStemState::from_tension(1.0 / 3.0);
    approx_eq(explore.explore, 1.0, 1e-5);
    approx_eq(explore.calm, 0.0, 1e-5);

    let combat = MusicStemState::from_tension(2.0 / 3.0);
    approx_eq(combat.combat, 1.0, 1e-5);
    approx_eq(combat.explore, 0.0, 1e-5);

    let boss = MusicStemState::from_tension(1.0);
    approx_eq(boss.boss, 1.0, 1e-6);
    approx_eq(boss.combat, 0.0, 1e-6);

    for step in 0..=60 {
        let t = step as f32 / 60.0;
        let state = MusicStemState::from_tension(t);
        approx_eq(state.energy(), 1.0, 1e-5);
    }

    // Out-of-range and NaN values clamp safely.
    assert_eq!(MusicStemState::from_tension(-2.0), calm);
    assert_eq!(MusicStemState::from_tension(2.0), boss);
    assert_eq!(MusicStemState::from_tension(f32::NAN), calm);

    // Smooth transition converges toward target without overshooting.
    let mut current = calm;
    for _ in 0..60 {
        current.move_towards(boss, 1.0 / 30.0, 4.0);
    }
    approx_eq(current.boss, 1.0, 1e-3);
    approx_eq(current.calm, 0.0, 1e-3);
}

#[test]
fn null_audio_backend_voice_lifecycle_spatial_limiter_and_teardown() {
    let mut backend = NullAudioBackend::with_max_voices(3).unwrap();
    let zone = ReverbZone::new(Vec3::new(3.0, 0.0, 0.0), 10.0, 0.6, 1.8).unwrap();
    backend.set_reverb_zones(vec![zone]).unwrap();
    backend.set_music_tension(1.0).unwrap();

    // Spawn 2D looping voice + 3D finite voice + 2D overdrive voice.
    let mut loop_desc = SoundPlayDesc::new_2d(101, AudioBus::Ambient, 0.4);
    loop_desc.looping = true;
    let h_loop = backend.play(&loop_desc).unwrap();

    let mut sfx_desc = SoundPlayDesc::new_3d(
        202,
        AudioBus::Sfx,
        0.8,
        Vec3::new(3.0, 0.0, 0.0),
        SpatialParams::new(1.0, 20.0, 1.0).unwrap(),
    );
    sfx_desc.duration_sec = Some(0.5);
    let h_sfx = backend.play(&sfx_desc).unwrap();

    let mut loud_desc = SoundPlayDesc::new_2d(303, AudioBus::Ui, 4.0);
    loud_desc.looping = true;
    let h_loud = backend.play(&loud_desc).unwrap();

    assert_eq!(backend.active_voice_count(), 3);
    assert!(matches!(
        backend.play(&loop_desc),
        Err(EngineError::OutOfCapacity(_))
    ));

    // Verify 3D voice pans hard right and samples zone center reverb.
    let sfx_state = backend.voice_state(h_sfx).unwrap();
    approx_eq(sfx_state.spatial_gains.right, 1.0 / 3.0, 1e-5);
    approx_eq(sfx_state.spatial_gains.left, 0.0, 1e-5);
    approx_eq(sfx_state.reverb.wet_mix, 0.6, 1e-6);
    approx_eq(sfx_state.reverb.decay_sec, 1.8, 1e-6);

    // Tick drives stem crossfade, limiter peak bounding, and non-looping expiry.
    backend.tick(0.25).unwrap();
    assert_eq!(backend.active_voice_count(), 3);
    let ceiling = backend.mixer().limiter().ceiling;
    let (out_l, out_r) = backend.last_output();
    assert!(out_l.is_finite() && out_r.is_finite());
    assert!(out_l.abs() <= ceiling && out_r.abs() <= ceiling);
    assert!(out_r >= out_l);
    assert!(backend.music_stems().boss > 0.0);

    // Advance past finite duration: h_sfx expires, looping voices remain alive.
    backend.tick(0.3).unwrap();
    assert!(!backend.is_playing(h_sfx));
    assert!(backend.is_playing(h_loop));
    assert!(backend.is_playing(h_loud));
    assert_eq!(backend.active_voice_count(), 2);

    // Double-stop returns NotFound; ABA stale handle stays invalid after reuse.
    assert!(matches!(backend.stop(h_sfx), Err(EngineError::NotFound(_))));
    let h_reused = backend.play(&sfx_desc).unwrap();
    assert_ne!(h_reused, h_sfx);
    assert!(!backend.is_playing(h_sfx));
    assert!(backend.is_playing(h_reused));

    // Master mute silences rendered output.
    backend.mixer_mut().set_muted(AudioBus::Master, true);
    let muted_frame = backend.render_stereo_frame();
    assert_eq!(muted_frame, (0.0, 0.0));

    // Clean teardown invalidates all handles and clears state.
    backend.shutdown();
    assert!(backend.is_shut_down());
    assert_eq!(backend.active_voice_count(), 0);
    assert!(backend.reverb_zones().is_empty());
    assert!(!backend.is_playing(h_loop));
    assert!(!backend.is_playing(h_loud));
    assert!(!backend.is_playing(h_reused));
    assert!(matches!(
        backend.stop(h_loop),
        Err(EngineError::NotFound(_))
    ));
}

fn rms_energy(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

#[test]
fn procedural_synth_renders_bounded_finite_nonzero_stereo_for_every_sfx() {
    let sample_rate = 48_000.0;
    let frames = 4_800; // 100 ms per SFX
    let mut pcm = vec![0.0_f32; frames * 2];

    for kind in ProceduralSfxKind::ALL {
        let mut synth = ProceduralSynth::new(sample_rate);
        synth.trigger_sfx(kind, 0.9, 0.25);
        assert_eq!(synth.active_voice_count(), 1);
        synth.render_interleaved_stereo(&mut pcm);

        let mut max_abs = 0.0_f32;
        for sample in &pcm {
            assert!(
                sample.is_finite(),
                "non-finite sample rendered for {kind:?}"
            );
            assert!(
                sample.abs() <= 1.0,
                "out-of-bounds sample {sample} rendered for {kind:?}"
            );
            max_abs = max_abs.max(sample.abs());
        }
        assert!(
            max_abs > 1e-3,
            "expected non-zero signal for {kind:?}, got max_abs={max_abs}"
        );
    }

    // Determinism check: identical seeds and triggers produce bit-identical PCM.
    let mut a = ProceduralSynth::with_seed(sample_rate, 12345);
    let mut b = ProceduralSynth::with_seed(sample_rate, 12345);
    a.trigger_sfx(ProceduralSfxKind::BossRoar, 0.8, -0.3);
    b.trigger_sfx(ProceduralSfxKind::BossRoar, 0.8, -0.3);
    let mut out_a = vec![0.0_f32; 2048];
    let mut out_b = vec![0.0_f32; 2048];
    a.render_interleaved_stereo(&mut out_a);
    b.render_interleaved_stereo(&mut out_b);
    assert_eq!(out_a, out_b);

    // Polyphony cap steals oldest voices cleanly without overflowing.
    let mut poly = ProceduralSynth::new(sample_rate);
    for _ in 0..(MAX_SYNTH_VOICES + 8) {
        poly.trigger_sfx(ProceduralSfxKind::BeaconHum, 0.5, 0.0);
    }
    assert_eq!(poly.active_voice_count(), MAX_SYNTH_VOICES);
    let mut poly_out = vec![0.0_f32; 1024];
    poly.render_interleaved_stereo(&mut poly_out);
    assert!(poly_out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
}

#[test]
fn procedural_synth_tension_ramp_increases_rms_and_mute_silences_output() {
    let sample_rate = 48_000.0;
    let frames = 48_000; // 1.0 s window covers heartbeat pulses cleanly
    let mut buf = vec![0.0_f32; frames * 2];

    let mut calm = ProceduralSynth::new(sample_rate);
    calm.set_tension(0.0);
    calm.render_interleaved_stereo(&mut buf);
    assert!(buf.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    let rms_calm = rms_energy(&buf);
    assert!(rms_calm > 1e-4, "expected soft drone at tension 0.0");

    let mut intense = ProceduralSynth::new(sample_rate);
    intense.set_tension(1.0);
    // Warm up past the 80 ms tension slew.
    let mut warmup = vec![0.0_f32; 12_000 * 2];
    intense.render_interleaved_stereo(&mut warmup);
    intense.render_interleaved_stereo(&mut buf);
    assert!(buf.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    let rms_intense = rms_energy(&buf);
    assert!(
        rms_intense > rms_calm * 1.5,
        "expected tension=1.0 RMS ({rms_intense}) to exceed tension=0.0 RMS ({rms_calm})"
    );

    // Muting produces exact silence even with active SFX and maximum tension.
    intense.trigger_sfx(ProceduralSfxKind::StaggerBoom, 1.0, 0.0);
    intense.set_muted(true);
    intense.render_interleaved_stereo(&mut buf);
    assert!(buf.iter().all(|s| *s == 0.0));
}

#[test]
fn doppler_occlusion_dsp_and_spatial_synth_work() {
    assert!((SPEED_OF_SOUND_MPS - 343.0).abs() < 1e-4);

    // Approaching source pitches up, receding pitches down, clamped to [0.5, 2.0].
    let approach = compute_doppler_ratio(
        Vec3::ZERO,
        Vec3::ZERO,
        Vec3::new(10.0, 0.0, 0.0),
        Vec3::new(-30.0, 0.0, 0.0),
        1.0,
    );
    let recede = compute_doppler_ratio(
        Vec3::ZERO,
        Vec3::ZERO,
        Vec3::new(10.0, 0.0, 0.0),
        Vec3::new(30.0, 0.0, 0.0),
        1.0,
    );
    assert!(approach > 1.0 && approach <= 2.0);
    assert!((0.5..1.0).contains(&recede));
    assert_eq!(
        compute_doppler_ratio(Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, Vec3::X, 1.0),
        1.0
    );
    assert_eq!(
        compute_doppler_ratio(
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::ZERO,
            Vec3::X,
            Vec3::ZERO,
            1.0
        ),
        1.0
    );

    let clear = AudioOcclusionParams::new(0.0, 0.3).unwrap();
    let blocked = AudioOcclusionParams::new(1.0, 0.8).unwrap();
    assert!(AudioOcclusionParams::new(1.5, 0.0).is_err());
    let hz_clear = clear.cutoff_hz(5.0, 50.0);
    let hz_blocked = blocked.cutoff_hz(25.0, 50.0);
    assert!(hz_clear > hz_blocked);
    assert!((400.0..=18_000.0).contains(&hz_blocked));

    // Low-pass filter attenuates rapid alternating signal and sanitizes NaNs.
    let mut dsp = SpatialDspState::new();
    let mut peak = 0.0_f32;
    for i in 0..64 {
        let s = if i % 2 == 0 { 1.0 } else { -1.0 };
        let (l, r) = dsp.process_stereo(s, s, 500.0, 48_000.0);
        assert!(l.is_finite() && r.is_finite());
        peak = peak.max(l.abs());
    }
    assert!(peak < 0.25, "expected LPF attenuation, peak={peak}");
    let (nl, nr) = dsp.process_stereo(f32::NAN, f32::INFINITY, 500.0, 48_000.0);
    assert!(nl.is_finite() && nr.is_finite());
    dsp.reset();

    let mut synth = ProceduralSynth::new(48_000.0);
    let listener = AudioListener::default();
    let params = SpatialParams::new(1.0, 20.0, 1.0).unwrap();
    assert!(synth.trigger_spatial_sfx(
        ProceduralSfxKind::ParryChime,
        &listener,
        Vec3::new(3.0, 0.0, 0.0),
        &params,
        1.0
    ));
    assert!(!synth.trigger_spatial_sfx(
        ProceduralSfxKind::ParryChime,
        &listener,
        Vec3::new(100.0, 0.0, 0.0),
        &params,
        1.0
    ));
    assert_eq!(synth.active_voice_count(), 1);
}

fn neutral_cue_pcm(trigger: impl FnOnce(&mut ProceduralSynth)) -> Vec<f32> {
    let mut synth = ProceduralSynth::with_seed(48_000.0, 0x1234_5678);
    synth.set_master_volume(0.1);
    trigger(&mut synth);
    let mut pcm = vec![0.0; 9_601];
    synth.render_interleaved_stereo(&mut pcm);
    assert_eq!(pcm[9_600].to_bits(), 0.0_f32.to_bits());
    assert!(pcm.iter().all(|x| x.is_finite() && x.abs() < 0.75));
    pcm
}

fn cue_energy(pcm: &[f32], baseline: &[f32]) -> [f64; 2] {
    let mut energy = [0.0; 2];
    for (i, (&x, &b)) in pcm.iter().zip(baseline).enumerate() {
        let v = f64::from(x) - f64::from(b);
        energy[i % 2] += v * v;
    }
    energy
}

#[test]
fn spatial_cue_pcm_uses_single_equal_power_mapping() {
    let baseline = neutral_cue_pcm(|_| {});
    let reference = neutral_cue_pcm(|s| s.trigger_sfx(ProceduralSfxKind::Footstep, 0.5, 0.0));
    let reference_energy: f64 = cue_energy(&reference, &baseline).iter().sum();
    assert!(reference_energy > 1e-4);
    let listener = AudioListener::default();
    let params = SpatialParams::new(1.0, 40.0, 1.0).unwrap();
    let mut worst_share = 0.0_f64;
    let mut worst_energy = 0.0_f64;
    let mut peak = reference
        .iter()
        .chain(&baseline)
        .fold(0.0_f32, |a, x| a.max(x.abs()));
    for distance in [1.0_f32, 2.0, 8.0] {
        for pan in [-1.0_f32, -0.75, -0.5, -0.25, 0.0, 0.25, 0.5, 0.75, 1.0] {
            let source = Vec3::new(pan * distance, 0.0, -(1.0 - pan * pan).sqrt() * distance);
            let pcm = neutral_cue_pcm(|s| {
                assert!(s.trigger_spatial_sfx(
                    ProceduralSfxKind::Footstep,
                    &listener,
                    source,
                    &params,
                    0.5
                ));
            });
            peak = pcm.iter().fold(peak, |a, x| a.max(x.abs()));
            let [left, right] = cue_energy(&pcm, &baseline);
            let total = left + right;
            assert!(total > 0.0);
            let share = right / total;
            let expected_share = ((f64::from(pan) + 1.0) * std::f64::consts::FRAC_PI_4)
                .sin()
                .powi(2);
            let relative_energy = total / reference_energy;
            let expected_energy = 1.0 / f64::from(distance).powi(2);
            worst_share = worst_share.max((share - expected_share).abs());
            worst_energy = worst_energy.max((relative_energy / expected_energy - 1.0).abs());
            println!(
                "distance={distance} pan={pan} right_share={share:.9} expected={expected_share:.9} energy={relative_energy:.9} expected_energy={expected_energy:.9}"
            );
        }
    }
    // Even very small distance gain can be audible at a larger base gain.
    let tiny = SpatialParams::new(1.0, 100_000.0, 1.0).unwrap();
    let pcm = neutral_cue_pcm(|s| {
        assert!(s.trigger_spatial_sfx(
            ProceduralSfxKind::Footstep,
            &listener,
            Vec3::new(10_000.0, 0.0, -17_320.508),
            &tiny,
            10_000.0
        ));
    });
    peak = pcm.iter().fold(peak, |a, x| a.max(x.abs()));
    let [left, right] = cue_energy(&pcm, &baseline);
    let share = right / (left + right);
    let expected = (0.75 * std::f64::consts::FRAC_PI_2).sin().powi(2);
    worst_share = worst_share.max((share - expected).abs());
    worst_energy = worst_energy.max(((left + right) / reference_energy - 1.0).abs());
    println!("tiny distance gain right_share={share:.9} expected={expected:.9}");
    println!(
        "worst_share_error={worst_share:.9} worst_relative_energy_error={worst_energy:.9} observed_peak={peak:.9}"
    );
    assert!(
        worst_energy < 2e-4,
        "distance energy mismatch: {worst_energy}"
    );
    assert!(
        worst_share < 2e-4,
        "equal-power right share mismatch: {worst_share}"
    );
}

#[test]
fn direct_neutral_cue_pcm_controls() {
    let pcm = neutral_cue_pcm(|s| {
        s.trigger_sfx(ProceduralSfxKind::Footstep, 0.5, -0.25);
        s.trigger_sfx(ProceduralSfxKind::Footstep, 1.0, 0.75);
    });
    let digest = pcm.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, x| {
        (h ^ u64::from(x.to_bits())).wrapping_mul(0x100_0000_01b3)
    });
    println!("direct neutral cue PCM bit digest={digest:016x}");
    assert_eq!(
        pcm,
        neutral_cue_pcm(|s| {
            s.trigger_sfx(ProceduralSfxKind::Footstep, 0.5, -0.25);
            s.trigger_sfx(ProceduralSfxKind::Footstep, 1.0, 0.75);
        })
    );
    assert_eq!(
        neutral_cue_pcm(|s| s.trigger_sfx(ProceduralSfxKind::Footstep, 10.0, 5.0)),
        neutral_cue_pcm(|s| s.trigger_sfx(ProceduralSfxKind::Footstep, 4.0, 1.0))
    );
    assert_eq!(
        neutral_cue_pcm(|s| s.trigger_sfx(ProceduralSfxKind::Footstep, 0.5, f32::NAN)),
        neutral_cue_pcm(|s| s.trigger_sfx(ProceduralSfxKind::Footstep, 0.5, 0.0))
    );
    assert_eq!(
        neutral_cue_pcm(|s| {
            for gain in [0.0, -1.0, f32::NAN, f32::INFINITY] {
                s.trigger_sfx(ProceduralSfxKind::Footstep, gain, 0.0);
            }
            assert_eq!(s.active_voice_count(), 0);
        }),
        neutral_cue_pcm(|_| {})
    );
}

#[test]
fn spatial_cue_pcm_control_policies() {
    let listener = AudioListener::new(Vec3::new(10.0, 0.0, 20.0), Vec3::X, Vec3::Y);
    let params = SpatialParams::new(1.0, 40.0, 1.0).unwrap();
    let baseline = neutral_cue_pcm(|_| {});
    let direct_center = neutral_cue_pcm(|s| s.trigger_sfx(ProceduralSfxKind::Footstep, 4.0, 0.0));
    let cap = neutral_cue_pcm(|s| {
        assert!(s.trigger_spatial_sfx(
            ProceduralSfxKind::Footstep,
            &listener,
            listener.position,
            &params,
            10.0
        ));
    });
    assert_eq!(cap, direct_center);
    let yawed = neutral_cue_pcm(|s| {
        assert!(s.trigger_spatial_sfx(
            ProceduralSfxKind::Footstep,
            &listener,
            listener.position + Vec3::new(1.732_050_8, 0.0, 1.0),
            &params,
            1.0
        ));
    });
    let [l, r] = cue_energy(&yawed, &baseline);
    assert!((r / (l + r) - (0.75 * std::f64::consts::FRAC_PI_2).sin().powi(2)).abs() < 2e-4);
    let flat = SpatialParams::new(1.0, 40.0, 0.0).unwrap();
    let no_rolloff = neutral_cue_pcm(|s| {
        assert!(s.trigger_spatial_sfx(
            ProceduralSfxKind::Footstep,
            &listener,
            listener.position + Vec3::X * 10.0,
            &flat,
            0.5
        ));
    });
    assert_eq!(
        no_rolloff,
        neutral_cue_pcm(|s| s.trigger_sfx(ProceduralSfxKind::Footstep, 0.5, 0.0))
    );

    let mut expected = ProceduralSynth::with_seed(48_000.0, 12345);
    let mut actual = ProceduralSynth::with_seed(48_000.0, 12345);
    for s in [&mut expected, &mut actual] {
        s.set_master_volume(0.01);
    }
    // Intended replacement is slot zero. Construct its exact final ordering
    // independently and compare actual full-polyphony PCM.
    expected.trigger_sfx(ProceduralSfxKind::Footstep, 0.5, 0.0);
    actual.trigger_sfx(ProceduralSfxKind::Footstep, 0.25, -1.0);
    for _ in 1..MAX_SYNTH_VOICES {
        expected.trigger_sfx(ProceduralSfxKind::Footstep, 0.1, 0.25);
        actual.trigger_sfx(ProceduralSfxKind::Footstep, 0.1, 0.25);
    }
    for (pos, gain) in [
        (listener.position + Vec3::X * 40.0, 1.0),
        (Vec3::splat(f32::NAN), 1.0),
        (listener.position, f32::INFINITY),
        (listener.position, -1.0),
        (listener.position, 0.0),
        (listener.position, 1e-4),
    ] {
        assert!(!actual.trigger_spatial_sfx(
            ProceduralSfxKind::Footstep,
            &listener,
            pos,
            &params,
            gain
        ));
        assert_eq!(actual.active_voice_count(), MAX_SYNTH_VOICES);
    }
    assert!(actual.trigger_spatial_sfx(
        ProceduralSfxKind::Footstep,
        &listener,
        listener.position,
        &params,
        0.5
    ));
    assert_eq!(actual.active_voice_count(), MAX_SYNTH_VOICES);
    let mut a = [0.0_f32; 2049];
    let mut b = [0.0_f32; 2049];
    actual.render_interleaved_stereo(&mut a);
    expected.render_interleaved_stereo(&mut b);
    assert!(a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits()));
    actual.set_muted(true);
    actual.render_interleaved_stereo(&mut a);
    assert!(a.iter().all(|x| *x == 0.0));
    println!(
        "yaw/cap/no rolloff/cutoff/threshold/invalid full slots/oldest exact/mute controls passed"
    );
}
