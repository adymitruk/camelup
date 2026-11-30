//! Pure-Rust WebAudio procedural tabletop sound FX synthesizer (zero JS libraries).

use std::cell::{Cell, RefCell};

use web_sys::{
    AudioBufferSourceNode, AudioContext, BiquadFilterType, GainNode, OscillatorNode,
    OscillatorType,
};

thread_local! {
    static CTX: RefCell<Option<AudioContext>> = const { RefCell::new(None) };
    static ENABLED: Cell<bool> = const { Cell::new(true) };
}

pub fn is_enabled() -> bool {
    ENABLED.with(|e| e.get())
}

pub fn set_enabled(on: bool) {
    ENABLED.with(|e| e.set(on));
}

pub fn toggle() -> bool {
    let next = !is_enabled();
    set_enabled(next);
    if next {
        unlock();
        play_coin();
    }
    next
}

pub fn unlock() {
    CTX.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            if let Ok(ctx) = AudioContext::new() {
                *guard = Some(ctx);
            }
        }
        if let Some(ref ctx) = *guard {
            let _ = ctx.resume();
        }
    });
}

fn with_ctx(f: impl FnOnce(&AudioContext)) {
    if !is_enabled() {
        return;
    }
    CTX.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            if let Ok(ctx) = AudioContext::new() {
                *guard = Some(ctx);
            }
        }
        if let Some(ref ctx) = *guard {
            let _ = ctx.resume();
            f(ctx);
        }
    });
}

fn tone(
    ctx: &AudioContext,
    osc_type: OscillatorType,
    freq_start: f32,
    freq_end: f32,
    delay: f64,
    dur: f64,
    vol: f32,
) {
    let Ok(osc) = ctx.create_oscillator() else {
        return;
    };
    let Ok(gain) = ctx.create_gain() else {
        return;
    };
    osc.set_type(osc_type);
    let t0 = ctx.current_time() + delay;
    let t1 = t0 + dur;
    let _ = osc.frequency().set_value_at_time(freq_start, t0);
    if (freq_end - freq_start).abs() > 0.5 {
        let _ = osc
            .frequency()
            .exponential_ramp_to_value_at_time(freq_end.max(20.0), t1);
    }
    let _ = gain.gain().set_value_at_time(0.0001, t0);
    let _ = gain
        .gain()
        .linear_ramp_to_value_at_time(vol, t0 + (dur * 0.15).min(0.02));
    let _ = gain.gain().exponential_ramp_to_value_at_time(0.0001, t1);
    let _ = osc.connect_with_audio_node(&gain);
    let _ = gain.connect_with_audio_node(&ctx.destination());
    let _ = osc.start_with_when(t0);
    let _ = osc.stop_with_when(t1 + 0.02);
}

fn noise_burst(ctx: &AudioContext, delay: f64, dur: f64, freq: f32, q: f32, vol: f32) {
    let sample_rate = ctx.sample_rate();
    let len = ((sample_rate as f64) * dur).max(64.0) as u32;
    let Ok(buf) = ctx.create_buffer(1, len, sample_rate) else {
        return;
    };
    let mut data = vec![0.0f32; len as usize];
    let mut seed: u32 = 0x1234_5678 ^ ((ctx.current_time() * 10000.0) as u32);
    for sample in &mut data {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *sample = ((seed >> 16) as f32 / 32768.0) - 1.0;
    }
    let _ = buf.copy_to_channel(&data, 0);

    let Ok(src): Result<AudioBufferSourceNode, _> = ctx.create_buffer_source() else {
        return;
    };
    src.set_buffer(Some(&buf));

    let Ok(filter) = ctx.create_biquad_filter() else {
        return;
    };
    filter.set_type(BiquadFilterType::Bandpass);
    let t0 = ctx.current_time() + delay;
    let t1 = t0 + dur;
    let _ = filter.frequency().set_value_at_time(freq, t0);
    let _ = filter.q().set_value_at_time(q, t0);

    let Ok(gain): Result<GainNode, _> = ctx.create_gain() else {
        return;
    };
    let _ = gain.gain().set_value_at_time(vol, t0);
    let _ = gain.gain().exponential_ramp_to_value_at_time(0.0001, t1);

    let _ = src.connect_with_audio_node(&filter);
    let _ = filter.connect_with_audio_node(&gain);
    let _ = gain.connect_with_audio_node(&ctx.destination());
    let _ = src.start_with_when(t0);
}

pub fn play_dice() {
    with_ctx(|ctx| {
        noise_burst(ctx, 0.0, 0.07, 1400.0, 1.8, 0.14);
        noise_burst(ctx, 0.09, 0.08, 1750.0, 2.0, 0.16);
        tone(ctx, OscillatorType::Sine, 150.0, 68.0, 0.14, 0.10, 0.18);
        tone(ctx, OscillatorType::Triangle, 587.0, 659.0, 0.17, 0.12, 0.10);
    });
}

pub fn play_hop() {
    with_ctx(|ctx| {
        let notes = [130.81f32, 146.83, 164.81];
        let idx = ((ctx.current_time() * 100.0) as usize) % notes.len();
        tone(ctx, OscillatorType::Sine, notes[idx], notes[idx] * 0.65, 0.0, 0.09, 0.15);
    });
}

pub fn play_card() {
    with_ctx(|ctx| {
        noise_burst(ctx, 0.0, 0.055, 2200.0, 1.5, 0.10);
        tone(ctx, OscillatorType::Sine, 440.0, 520.0, 0.02, 0.08, 0.09);
    });
}

pub fn play_tile(is_oasis: bool, hit: bool) {
    with_ctx(|ctx| {
        if is_oasis {
            noise_burst(ctx, 0.0, 0.18, 1300.0, 1.2, if hit { 0.14 } else { 0.08 });
            tone(ctx, OscillatorType::Triangle, 420.0, 780.0, 0.0, 0.18, 0.11);
            for (i, &freq) in [523.25f32, 659.25, 783.99, 1046.5].iter().enumerate() {
                if !hit && i == 3 {
                    break;
                }
                tone(ctx, OscillatorType::Triangle, freq, freq, 0.06 + (i as f64) * 0.06, 0.14, 0.09);
            }
        } else {
            for &det in &[-6.0f32, 0.0, 6.0] {
                tone(
                    ctx,
                    OscillatorType::Sawtooth,
                    311.13 + det,
                    220.0 + det,
                    0.0,
                    if hit { 0.34 } else { 0.22 },
                    0.04,
                );
            }
            tone(ctx, OscillatorType::Triangle, 311.13, 277.18, 0.08, 0.18, 0.08);
        }
    });
}

pub fn play_coin() {
    with_ctx(|ctx| {
        tone(ctx, OscillatorType::Sine, 987.77, 987.77, 0.0, 0.09, 0.11);
        tone(ctx, OscillatorType::Sine, 1318.51, 1318.51, 0.07, 0.16, 0.12);
    });
}

pub fn play_confetti() {
    with_ctx(|ctx| {
        noise_burst(ctx, 0.0, 0.08, 2400.0, 1.0, 0.16);
        for (i, &f) in [523.25f32, 659.25, 783.99, 1046.5].iter().enumerate() {
            tone(ctx, OscillatorType::Triangle, f, f, 0.04 + (i as f64) * 0.06, 0.18, 0.11);
        }
    });
}

pub fn play_crumble() {
    with_ctx(|ctx| {
        noise_burst(ctx, 0.0, 0.06, 950.0, 2.2, 0.14);
        noise_burst(ctx, 0.08, 0.06, 820.0, 2.0, 0.12);
        noise_burst(ctx, 0.16, 0.08, 700.0, 1.8, 0.10);
        tone(ctx, OscillatorType::Triangle, 311.13, 261.63, 0.05, 0.28, 0.08);
    });
}

pub fn play_your_turn() {
    with_ctx(|ctx| {
        tone(ctx, OscillatorType::Sine, 783.99, 783.99, 0.0, 0.10, 0.10);
        tone(ctx, OscillatorType::Sine, 1046.5, 1046.5, 0.10, 0.18, 0.12);
    });
}

pub fn play_fanfare() {
    with_ctx(|ctx| {
        let chords: &[(f64, &[f32])] = &[
            (0.0, &[261.63, 329.63, 392.0]),
            (0.18, &[349.23, 440.0, 523.25]),
            (0.36, &[392.0, 493.88, 587.33]),
            (0.56, &[523.25, 659.25, 783.99, 1046.5]),
        ];
        for (delay, notes) in chords {
            for &f in *notes {
                tone(ctx, OscillatorType::Triangle, f, f, *delay, 0.32, 0.08);
            }
        }
    });
}

#[allow(dead_code)]
fn _keep_osc(_: OscillatorNode) {}
