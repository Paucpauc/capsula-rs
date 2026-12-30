use super::*;
use std::process::Command;

#[test]
fn original_frames() {
    let output = Command::new("python3")
        .args(["-B", "tests/reference.py"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut count = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let mut fields = line.split_whitespace();
        let name = fields.next().unwrap();
        let value = fields.next().unwrap();
        let hex = fields.next().unwrap();
        let expected: Vec<_> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let mut ui = Ui::default();
        let mut clock = Clock::default();
        match name {
            "time" => {
                let t: u16 = value.parse().unwrap();
                clock.hour = (t / 60) as u8;
                clock.minute = (t % 60) as u8;
            }
            "face" => ui.apply(&format!("face {value}"), 0, clock).unwrap(),
            "volume" => ui
                .apply(&format!("overlay volume {value}"), 0, clock)
                .unwrap(),
            _ => {
                let mode = Mode::ALL.into_iter().find(|m| m.name() == name).unwrap();
                let phase: u64 = value.parse().unwrap();
                let bands =
                    (phase >= 256).then(|| std::array::from_fn(|i| (phase + 17 * i as u64) as u8));
                let frame = ring::frame(ring::colors(mode, phase, bands), 100, None);
                assert_eq!(frame.as_slice(), expected, "{name} {phase}");
                count += 1;
                continue;
            }
        }
        assert_eq!(
            Display::default().frame(&ui, clock, 0).as_slice(),
            expected,
            "{line}"
        );
        count += 1;
    }
    assert_eq!(count, 7704);
}

#[test]
fn sync_preserves_phase_and_deadlines() {
    let mut ui = Ui::default();
    for (t, cmd) in [
        (0, "mode bt_mode"),
        (10, "mode wake 200"),
        (20, "overlay date 300"),
    ] {
        ui.apply(cmd, t, Clock::default()).unwrap();
    }
    ui.phase = 17;
    ui.apply("sync wake", 100, Clock::default()).unwrap();
    assert_eq!(ui.phase, 17);
    ui.expire(210);
    assert_eq!(ui.mode, Mode::Bt);
    assert!(ui.overlay.is_some());
    ui.expire(320);
    assert!(ui.overlay.is_none());
}

#[test]
fn invalid_commands_are_atomic() {
    let mut ui = Ui::default();
    let initial = ui.status();
    for cmd in [
        "mode other",
        "timer 86401",
        "overlay volume -1",
        "face toy",
        "face calm 0",
        "mode wake 2 extra",
        "auto true",
        "bright 50 101",
        "global 300",
        "overlay date 0",
        "dither yes",
    ] {
        assert!(ui.apply(cmd, 0, Clock::default()).is_none(), "{cmd}");
        assert_eq!(ui.status(), initial);
    }
}

#[test]
fn brightness_and_timer() {
    let mut ui = Ui::default();
    let clock = Clock {
        hour: 15,
        minute: 43,
        ..Default::default()
    };
    ui.apply("global 40", 0, clock).unwrap();
    ui.apply("auto on", 0, clock).unwrap();
    ui.sample(0, || Some(50.));
    assert_eq!(ui.level(), 73);
    ui.sample(1000, || Some(6000.));
    assert_eq!(ui.level(), 73);
    ui.apply("auto off", 1100, clock).unwrap();
    assert_eq!(ui.level(), 48);
    let mut display = Display::default();
    let normal = display.frame(&ui, clock, 1100);
    ui.apply("timer 3601", 1200, clock).unwrap();
    let expected = Display::default().frame(
        &Ui::default(),
        Clock {
            hour: 1,
            minute: 1,
            ..clock
        },
        0,
    );
    assert_eq!(
        display.frame(&ui, clock, 1200),
        expected.map(|v| if v > 0 { 48 } else { 0 })
    );
    ui.expire(4200);
    assert_eq!(display.frame(&ui, clock, 4200), normal);
}

#[test]
fn face_fade_and_colon() {
    let mut ui = Ui::default();
    let mut display = Display::default();
    let clock = Clock::default();
    let full = display.frame(&ui, clock, 0);
    let half = display.frame(&ui, clock, 500);
    assert_eq!(full[15], 122);
    assert_eq!(half[16], 61);
    ui.apply("mode wake", 500, clock).unwrap();
    let old = display.frame(&ui, clock, 500);
    ui.apply("mode think", 600, clock).unwrap();
    assert_eq!(display.frame(&ui, clock, 600), old);
    let middle = display.frame(&ui, clock, 680);
    let new = display.frame(&ui, clock, 800);
    assert_ne!(new, old);
    for i in 0..30 {
        assert_eq!(
            middle[i] as u16,
            (old[i] as u16 * 3 + new[i] as u16 * 2) / 5
        );
    }
}

#[test]
fn dithering_preserves_average() {
    let mut residual = [0; 36];
    let mut total = [0u32; 36];
    for _ in 0..255 {
        let values = ring::frame([[10, 20, 30]; 12], 7, Some(&mut residual));
        for (sum, v) in total.iter_mut().zip(values) {
            *sum += v as u32;
        }
    }
    assert_eq!(&total[..3], &[340, 170, 510]);
    assert_eq!(residual, [0; 36]);
}

#[test]
fn pin_not_in_status() {
    let mut ui = Ui::default();
    ui.apply("overlay pin 0412", 1, Clock::default()).unwrap();
    assert!(!ui.status().contains("0412"));
    assert!(ui.apply("overlay pin 10000", 1, Clock::default()).is_none());
    assert!(ui.overlay.is_some());
    ui.apply("overlay pin-clear", 2, Clock::default()).unwrap();
    assert!(ui.overlay.is_none());
}
