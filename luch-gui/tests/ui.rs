//! The window driven through its accessibility tree, as a screen reader sees it: no window opens, no GPU is needed.
//! egui_kittest also fails any control that has no accessible name.

use std::time::Instant;

use eframe::egui::{accesskit::Role, Ui};
use egui_kittest::{
    kittest::{NodeT, Queryable},
    Harness,
};
use luch_gui::{
    desktop::Desktop,
    direct::{Offers, Status},
    i18n::{Texts, LANGUAGES},
    known::{Info, Known},
    media::{Playback, Volume},
    messages::{Command, Event, GroupRequest, Pick, ReceiverSettings, Request, SenderSettings},
    model::{GroupError, Model},
    pairing::Step,
    prefs::Look,
    receivers::Receiver,
    report::Written,
    stats::Stats,
    theme,
    ui::{draw, View},
    update::Update,
    web::Browser,
};

struct Rig {
    model: Model,
    view: View,
    texts: Texts,
    sent: Vec<Command>,
    ready: bool,
}

fn receiver(id: &str, name: &str) -> Receiver {
    Receiver {
        id: id.into(),
        name: name.into(),
        model: "Android TV".into(),
        ..Receiver::default()
    }
}

/// A model with luchd up and two receivers.
fn model() -> Model {
    let mut m = Model::default();
    let t = Instant::now();
    for event in [
        Event::Service(true),
        Event::Sources(
            ["fast", "virtual", "monitor", "window"]
                .map(String::from)
                .into(),
        ),
        Event::Receivers(vec![receiver("a", "Living room"), receiver("b", "Bedroom")]),
        Event::Sender(SenderSettings {
            local_audio: true,
            local_in_step: Some(true),
            watch_device: false,
            update_check: true,
        }),
        Event::Update(Update::parse(r#"{"current":"0.5.2","latest":"0.5.2"}"#)),
    ] {
        m.apply(event, t);
    }
    m
}

fn draw_rig(ui: &mut Ui, rig: &mut Rig) {
    if !rig.ready {
        // The fonts take effect from the next frame.
        theme::install(ui.ctx());
        rig.ready = true;
        return;
    }
    let sent = draw(ui, &mut rig.model, &mut rig.view, &rig.texts, None);
    rig.sent.extend(sent);
}

fn window(model: Model, language: &str) -> Harness<'static, Rig> {
    window_sized(model, language, 720.0)
}

/// A window tall enough for the whole settings page in view.
fn window_sized(model: Model, language: &str, height: f32) -> Harness<'static, Rig> {
    let rig = Rig {
        model,
        view: View::default(),
        texts: Texts::new(language),
        sent: Vec::new(),
        ready: false,
    };
    let mut harness = Harness::builder()
        .with_size([460.0, height])
        .build_ui_state(draw_rig, rig);
    harness.run_steps(3);
    harness
}

fn press(h: &mut Harness<'static, Rig>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn request(id: &str, source: &str) -> Request {
    Request {
        id: id.into(),
        source: source.into(),
        size: None,
    }
}

fn picture(m: &mut Model, id: &str) {
    let (t, stats) = (Instant::now(), Stats::parse(r#"{"sender":{"fps":60}}"#));
    m.start(request(id, "fast"));
    m.apply(Event::Mirrored(id.into(), Ok(())), t);
    m.apply(Event::Stats(id.into(), stats), t);
}

#[test]
fn show_and_cancel() {
    let mut h = window(model(), "en");
    press(&mut h, "Show: Living room");
    assert_eq!(h.state().sent, [Command::Mirror(request("a", "fast"))]);
    h.get_by_label("Starting…");
    press(&mut h, "Cancel: Living room");
    assert_eq!(h.state().sent[1..], [Command::Stop("a".into())]);
}

#[test]
fn a_change_of_sound_during_a_show_waits_for_the_next_one() {
    let mut m = model();
    let settings = ReceiverSettings {
        audio: "auto".into(),
        codec: "auto".into(),
        sizes: Vec::new(),
        in_step: None,
    };
    m.apply(Event::Receiver("a".into(), settings), Instant::now());
    picture(&mut m, "a");
    let mut h = window(m, "en");
    press(&mut h, "Other ways and settings: Living room");
    let asked = h.state().sent.len();
    press(&mut h, "Off");
    h.get_by_label("Takes effect with the next show.");
    assert_eq!(
        h.state().sent[asked..],
        [Command::SetAudio("a".into(), "off".into())]
    );
}

#[test]
fn other_ways_open_under_the_arrow_with_the_receivers_settings() {
    let mut m = model();
    m.apply(
        Event::Receiver(
            "a".into(),
            ReceiverSettings {
                audio: "auto".into(),
                codec: "auto".into(),
                sizes: vec![(1280, 720)],
                in_step: None,
            },
        ),
        Instant::now(),
    );
    let mut h = window(m, "en");
    assert!(h.query_by_label("One Window: Living room").is_none());
    press(&mut h, "Other ways and settings: Living room");
    assert_eq!(
        h.state().sent,
        [
            Command::Load("a".into()),
            Command::LoadInfo("a".into()),
            Command::LoadVolume("a".into())
        ]
    );
    press(&mut h, "Off");
    assert_eq!(
        h.state().sent[3..],
        [Command::SetAudio("a".into(), "off".into())]
    );
    press(&mut h, "One Window: Living room");
    assert_eq!(
        h.state().sent[4..],
        [Command::Mirror(request("a", "window"))]
    );
}

#[test]
fn a_second_show_asks_first() {
    for (answer, expected) in [
        (
            "Switch",
            vec![
                Command::Stop("a".into()),
                Command::Mirror(request("b", "fast")),
            ],
        ),
        ("Show on Both", vec![Command::Mirror(request("b", "fast"))]),
        ("Cancel", Vec::new()),
    ] {
        let mut m = model();
        picture(&mut m, "a");
        let mut h = window(m, "en");
        press(&mut h, "Show: Bedroom");
        h.get_by_label("A show is already running");
        assert!(h.state().sent.is_empty(), "nothing before the answer");
        press(&mut h, answer);
        assert_eq!(h.state().sent, expected, "{answer}");
        assert!(h.query_by_label("A show is already running").is_none());
    }
}

#[test]
fn the_code_goes_to_luchd() {
    let mut m = model();
    m.start(request("a", "fast"));
    let refused = "TV asks for pairing: enter the code it shows (`luchctl pair a`)";
    m.apply(
        Event::Mirrored("a".into(), Err(refused.into())),
        Instant::now(),
    );
    let mut h = window(m, "en");
    let field = h.get_by_role(Role::TextInput);
    field.focus();
    h.run_steps(2);
    // As pasted from a message: only the digits count.
    h.get_by_role(Role::TextInput).type_text("123 456");
    h.run_steps(3);
    press(&mut h, "Connect");
    assert_eq!(
        h.state().sent,
        [Command::Pair {
            id: "a".into(),
            code: "123456".into()
        }]
    );
}

/// An AirPlay TV's code is as long as the TV makes it: an LG's 4 digits (GlitchTip 196) and 6 both go to luchd, and
/// the window says "the code on the TV", no number of digits.
#[test]
fn an_airplay_code_of_four_or_six_digits_goes_to_luchd() {
    for typed in ["12 34", "123-456"] {
        let mut m = model();
        m.start(request("airplay:a0b1c2d3e4f5", "fast"));
        let refused =
            "LG TV asks for pairing: type the code it shows (`luchctl pair airplay:a0b1c2d3e4f5`)";
        m.apply(
            Event::Mirrored("airplay:a0b1c2d3e4f5".into(), Err(refused.into())),
            Instant::now(),
        );
        let mut h = window(m, "en");
        assert!(h.query_by_label_contains("six digits").is_none());
        h.get_by_label_contains("Type the code on the TV");
        let field = h.get_by_role(Role::TextInput);
        field.focus();
        h.run_steps(2);
        h.get_by_role(Role::TextInput).type_text(typed);
        h.run_steps(3);
        // Never sent by itself at some length: a TV locks out after wrong tries (GlitchTip 179).
        assert!(h.state().sent.is_empty(), "{typed}: sent before Connect");
        press(&mut h, "Connect");
        assert_eq!(
            h.state().sent,
            [Command::Pair {
                id: "airplay:a0b1c2d3e4f5".into(),
                code: typed.replace([' ', '-'], ""),
            }],
            "{typed}"
        );
    }
}

/// The field hints at 4 digits where luchd knows the TV shows 4 (an LG, an Apple TV), else at "the code from the TV";
/// 3 digits are not sent, nor 9.
#[test]
fn an_airplay_code_field_hints_and_keeps_to_four_to_eight() {
    let id = "airplay:a0b1c2d3e4f5";
    let asked = |hint: Option<usize>| {
        let mut m = model();
        m.apply(Event::CodeHint(id.into(), hint), Instant::now());
        m.start(request(id, "fast"));
        let refused =
            format!("LG TV asks for pairing: type the code it shows (`luchctl pair {id}`)");
        m.apply(Event::Mirrored(id.into(), Err(refused)), Instant::now());
        window(m, "en")
    };
    for (hint, says) in [(Some(4), "4 digits"), (None, "Code from the TV")] {
        let h = asked(hint);
        assert_eq!(
            h.get_by_role(Role::TextInput)
                .accesskit_node()
                .placeholder(),
            Some(says)
        );
    }
    for (typed, sent) in [
        ("123", None),
        ("123456789", None),
        ("1234 5678", Some("12345678")),
    ] {
        let mut h = asked(Some(4));
        h.get_by_role(Role::TextInput).focus();
        h.run_steps(2);
        h.get_by_role(Role::TextInput).type_text(typed);
        h.run_steps(3);
        press(&mut h, "Connect");
        let want: Vec<Command> = sent
            .map(|code| Command::Pair {
                id: id.into(),
                code: code.into(),
            })
            .into_iter()
            .collect();
        assert_eq!(h.state().sent, want, "{typed}");
    }
}

/// An AirPlay device that asks for its password: a hidden field, not the code's, and what is typed goes to luchd as
/// it is (letters and spaces too), on Connect only.
#[test]
fn an_airplay_password_is_typed_in_a_hidden_field() {
    let id = "airplay:a0b1c2d3e4f5";
    let mut m = model();
    m.start(request(id, "fast"));
    let refused = format!("Den asks for its AirPlay password: `luchctl pair {id} <password>`");
    m.apply(Event::Mirrored(id.into(), Err(refused)), Instant::now());
    let mut h = window(m, "en");
    h.get_by_label_contains("asks for its AirPlay password");
    assert!(h.query_by_label_contains("Type the code").is_none());
    let field = h.get_by_role(Role::PasswordInput);
    field.focus();
    h.run_steps(2);
    h.get_by_role(Role::PasswordInput)
        .type_text("open sesame 1");
    h.run_steps(3);
    assert!(h.state().sent.is_empty(), "sent before Connect");
    press(&mut h, "Connect");
    assert_eq!(
        h.state().sent,
        [Command::Pair {
            id: id.into(),
            code: "open sesame 1".into(),
        }]
    );
}

/// A device that showed a code and then asks for its password instead (luchd drops the code): the digits typed for
/// the code are not sent hidden in front of the password.
#[test]
fn a_code_typed_before_the_password_is_asked_for_is_not_part_of_it() {
    let id = "airplay:a0b1c2d3e4f5";
    let mut m = model();
    m.start(request(id, "fast"));
    let refused = format!("Den asks for pairing: type the code it shows (`luchctl pair {id}`)");
    m.apply(Event::Mirrored(id.into(), Err(refused)), Instant::now());
    let mut h = window(m, "en");
    h.get_by_role(Role::TextInput).focus();
    h.run_steps(2);
    h.get_by_role(Role::TextInput).type_text("12");
    h.run_steps(3);
    h.state_mut().model.apply(
        Event::PairingChanged(id.into(), Step::Password),
        Instant::now(),
    );
    h.run_steps(3);
    h.get_by_role(Role::PasswordInput).focus();
    h.run_steps(2);
    h.get_by_role(Role::PasswordInput).type_text("pw");
    h.run_steps(3);
    press(&mut h, "Connect");
    assert_eq!(
        h.state().sent,
        [Command::Pair {
            id: id.into(),
            code: "pw".into(),
        }]
    );
}

/// A Luch receiver's code stays six digits: four are not enough to send.
#[test]
fn a_luch_code_of_four_digits_is_not_sent() {
    let mut m = model();
    m.start(request("a", "fast"));
    let refused = "TV asks for pairing: enter the code it shows (`luchctl pair a`)";
    m.apply(
        Event::Mirrored("a".into(), Err(refused.into())),
        Instant::now(),
    );
    let mut h = window(m, "en");
    h.get_by_label_contains("six digits");
    let field = h.get_by_role(Role::TextInput);
    field.focus();
    h.run_steps(2);
    h.get_by_role(Role::TextInput).type_text("1234");
    h.run_steps(3);
    press(&mut h, "Connect");
    assert!(h.state().sent.is_empty());
}

#[test]
fn settings_change_the_window_and_luchd() {
    let mut h = window(model(), "en");
    press(&mut h, "Settings");
    assert_eq!(
        h.state().sent,
        [Command::LoadReceiving, Command::LoadDesktop]
    );
    h.state_mut().sent.clear();
    press(&mut h, "Light");
    assert_eq!(h.state().view.prefs.look, Look::Light);
    press(&mut h, "Detailed");
    assert!(!h.state().view.prefs.compact);
    h.get_by_role_and_label(Role::CheckBox, "Sound on this computer too")
        .click();
    h.run_steps(3);
    assert_eq!(h.state().sent, [Command::SetLocalAudio(false)]);
    press(&mut h, "Check");
    assert_eq!(h.state().sent[1..], [Command::CheckUpdate]);
    press(&mut h, "Back");
    // Detailed cards have every way in view.
    h.get_by_label("One Window: Living room");
    h.get_by_label("One Window: Bedroom");
}

#[test]
fn without_the_service_it_can_be_started() {
    let mut m = model();
    m.apply(Event::Service(false), Instant::now());
    let mut h = window(m, "en");
    press(&mut h, "Start the Service");
    assert_eq!(h.state().sent, [Command::StartService]);
    h.get_by_label("Starting the service…");
}

/// Every state in every language draws, with a name on every control.
#[test]
fn every_state_draws_in_every_language() {
    let t = Instant::now();
    let states: [fn(&mut Model, Instant); 10] = [
        |_, _| {},
        |m, t| {
            m.start(request("a", "monitor"));
            m.apply(Event::Mirrored("a".into(), Ok(())), t);
            m.apply(
                Event::Stats("a".into(), Stats::parse(r#"{"state":"asking"}"#)),
                t,
            );
        },
        |m, _| picture(m, "a"),
        |m, t| {
            m.apply(
                Event::MirrorFailed("a".into(), "receiver went away".into()),
                t,
            );
            m.apply(Event::Error("no reply".into()), t);
        },
        |m, t| {
            m.apply(Event::Receivers(vec![receiver("cast:1", "Chromecast")]), t);
        },
        |m, t| {
            m.apply(Event::Receivers(Vec::new()), t);
        },
        |m, _| {
            m.cast("a", vec!["/tmp/a.mkv".into()]);
        },
        |m, t| {
            let film = r#"{"state":"playing","pos":5,"dur":60}"#;
            m.apply(Event::Media("a".into(), Playback::parse(film)), t);
        },
        |m, t| {
            m.cast("a", vec!["/tmp/a.jpg".into()]);
            m.apply(Event::Cast("a".into(), Ok("photo".into())), t);
        },
        |m, t| {
            m.cast("a", vec!["/tmp/a.mkv".into()]);
            m.apply(Event::Cast("a".into(), Err("media_failed".into())), t);
        },
    ];
    for (language, _) in LANGUAGES {
        for state in states {
            let mut m = model();
            state(&mut m, t);
            let mut h = window(m, language);
            h.state_mut().view.open.insert("a".into());
            h.state_mut().view.more.insert("a".into());
            h.run_steps(3);
            h.state_mut().view.settings = true;
            h.run_steps(3);
        }
    }
}

#[test]
fn the_language_is_chosen_in_settings() {
    let mut h = window(model(), "en");
    press(&mut h, "Settings");
    h.get_by_role(Role::ComboBox).click();
    h.run_steps(3);
    press(&mut h, "Українська");
    assert_eq!(h.state().view.prefs.language, Some("uk"));
}

#[test]
fn a_browser_asking_waits_until_the_open_question_is_answered() {
    let mut m = model();
    let t = Instant::now();
    m.start(request("a", "fast"));
    let refused = "TV asks for pairing: enter the code it shows (`luchctl pair a`)";
    m.apply(Event::Mirrored("a".into(), Err(refused.into())), t);
    m.apply(Event::PairingChanged("a".into(), Step::Code), t);
    let waiting = Browser {
        id: "r1".into(),
        name: "TV browser".into(),
        address: "192.0.2.9".into(),
        code: Some("4821".into()),
    };
    m.apply(Event::Web(None, vec![waiting]), t);
    let h = window(m, "en");
    h.get_by_label("Code on the screen");
    assert!(
        h.query_by_label("Allow").is_none(),
        "one question at a time"
    );
}

#[test]
fn a_failed_pairing_says_why_and_offers_another_try() {
    let mut m = model();
    m.start(request("a", "fast"));
    let refused =
        "TV asks for pairing: allow it on the TV, then enter the code it shows (`luchctl pair a`)";
    let t = Instant::now();
    m.apply(Event::Mirrored("a".into(), Err(refused.into())), t);
    m.apply(
        Event::PairingChanged("a".into(), Step::Failed("the TV refused".into())),
        t,
    );
    let mut h = window(m, "en");
    h.get_by_label("Could not connect to Living room.");
    h.get_by_label("Details: the TV refused");
    press(&mut h, "Try Again");
    assert_eq!(h.state().sent, [Command::Connect("a".into())]);
}

#[test]
fn after_an_update_the_fast_mode_is_asked_for_and_not_used() {
    let mut m = model();
    let kms = "/usr/local/libexec/luch/luch-kms";
    // The user's copy luchd names, a plain file that is there.
    let copy = std::env::temp_dir().join(format!("luch-gui-copy-{}", std::process::id()));
    std::fs::write(&copy, b"kms").unwrap();
    let from = copy.to_str().unwrap();
    let update = Update::parse(&format!(
        r#"{{"current":"0.5.2","setcap":"{kms}","setcap_from":"{from}"}}"#
    ));
    m.apply(Event::Update(update), Instant::now());
    let mut h = window(m, "en");
    press(&mut h, "Show: Living room");
    assert_eq!(h.state().sent, [Command::Mirror(request("a", "monitor"))]);
    press(&mut h, "Allow (asks for the password)");
    assert_eq!(
        h.state().sent[1..],
        [Command::AllowFastMode(kms.into(), from.into())]
    );
    let _ = std::fs::remove_file(&copy);
}

/// An older luchd kept only `setcap` after an install.sh that could not ask for the password: root's file was never
/// made and luchd names no copy. With no luch-kms beside this program either, setcap is not run on a file that is not
/// there: the window says to install again.
#[test]
fn the_fast_mode_is_not_asked_for_on_a_file_that_is_not_there() {
    let kms = "/var/lib/luch-kms/luch-kms";
    if std::path::Path::new(kms).exists() {
        eprintln!("{kms} is there: this test needs a computer without it");
        return;
    }
    for (lang, allow, says) in [
        ("en", "Allow (asks for the password)", "Install Luch again"),
        ("ru", "Разрешить (спросит пароль)", "Установите Луч заново"),
        ("uk", "Дозволити (спитає пароль)", "Встановіть Luch знову"),
    ] {
        let mut m = model();
        let update = Update::parse(&format!(r#"{{"current":"0.7.0","setcap":"{kms}"}}"#));
        m.apply(Event::Update(update), Instant::now());
        let mut h = window(m, lang);
        press(&mut h, allow);
        assert!(
            !h.state()
                .sent
                .iter()
                .any(|c| matches!(c, Command::AllowFastMode(..))),
            "{lang}"
        );
        let error = h.state().model.error.clone().unwrap_or_default();
        assert!(error.contains(says), "{lang}: {error}");
        assert!(error.contains("install.sh"), "{lang}: {error}");
    }
}

/// The field's laptop: Wi-Fi Direct is not ready while wpa_supplicant restarts. luchd says so in a sentence, and the
/// card says it in the window's language, with Try Again, never NetworkManager's D-Bus words.
#[test]
fn wifi_direct_not_ready_is_said_in_the_window_s_language() {
    let said = "Wi-Fi Direct on this computer isn't ready (its Wi-Fi is reconnecting). Try again in a moment.";
    for (lang, title, text) in [
        (
            "ru",
            "Wi-Fi Direct на этом компьютере ещё не готов",
            "Его Wi-Fi переподключается. Повторите чуть позже.",
        ),
        (
            "uk",
            "Wi-Fi Direct на цьому комп’ютері ще не готовий",
            "Його Wi-Fi перепідключається. Повторіть трохи згодом.",
        ),
        (
            "en",
            "Wi-Fi Direct on this computer isn't ready",
            "Its Wi-Fi is reconnecting. Try again in a moment.",
        ),
    ] {
        let mut m = model();
        m.apply(Event::MirrorFailed("a".into(), said.into()), Instant::now());
        let h = window(m, lang);
        h.get_by_label(title);
        h.get_by_label(text);
        assert!(
            h.query_by_label_contains("isn't ready (its").is_none(),
            "{lang}"
        );
    }
}

#[test]
fn another_way_is_in_reach_after_a_failure() {
    let mut m = model();
    m.apply(
        Event::MirrorFailed("a".into(), "luch-kms: permission denied".into()),
        Instant::now(),
    );
    let mut h = window(m, "en");
    press(&mut h, "Other ways and settings: Living room");
    press(&mut h, "Pick a Screen: Living room");
    assert_eq!(
        h.state().sent[3..],
        [Command::Mirror(request("a", "monitor"))]
    );
}

#[test]
fn a_film_is_steered_from_its_card() {
    let mut m = model();
    let film = r#"{"state":"playing","pos":5,"dur":60}"#;
    m.apply(
        Event::Media("a".into(), Playback::parse(film)),
        Instant::now(),
    );
    let mut h = window(m, "en");
    h.get_by_label("0:05");
    press(&mut h, "Pause: Living room");
    press(&mut h, "Forward 10 Seconds: Living room");
    press(&mut h, "Stop Showing: Living room");
    let command = |c: &str| Command::MediaCommand("a".into(), c.into());
    assert_eq!(
        h.state().sent,
        [
            command(r#"{"do":"toggle"}"#),
            command(r#"{"do":"skip","by":10}"#),
            Command::StopCast("a".into())
        ]
    );
}

#[test]
fn a_tv_without_luch_takes_files_only() {
    let mut m = model();
    let tv = Receiver {
        id: "cast:1".into(),
        name: "Chromecast".into(),
        can: vec!["media".into(), "photo".into()],
        ..Receiver::default()
    };
    m.apply(Event::Receivers(vec![tv]), Instant::now());
    let mut h = window(m, "en");
    assert!(h.query_by_label("Show: Chromecast").is_none());
    press(&mut h, "Show a File…: Chromecast");
    let title = "What to show on Chromecast".to_string();
    assert_eq!(
        h.state().sent,
        [Command::PickFiles("cast:1".into(), Pick::Files, title)]
    );
}

#[test]
fn the_volume_of_a_playing_film() {
    let mut m = model();
    let t = Instant::now();
    let film = r#"{"state":"playing","pos":5,"dur":60}"#;
    m.apply(Event::Media("a".into(), Playback::parse(film)), t);
    let volume = Volume {
        level: 40,
        muted: false,
    };
    m.apply(Event::Volume("a".into(), Some(volume)), t);
    let mut h = window(m, "en");
    h.get_by_label("40%");
    press(&mut h, "Mute: Living room");
    assert_eq!(
        h.state().sent,
        [Command::SetVolume("a".into(), "mute".into())]
    );
}

/// A film this computer plays on one TV offers the others under "Move to"; one that cannot take it is greyed out.
#[test]
fn a_playing_film_moves_to_another_tv() {
    use luch_gui::receivers::Move;
    let mut m = model();
    let t = Instant::now();
    let mut living = receiver("a", "Living room");
    living.moves = vec![
        Move {
            id: "b".into(),
            name: "Bedroom".into(),
            enabled: true,
            reason: None,
        },
        Move {
            id: "dlna:5".into(),
            name: "Kitchen".into(),
            enabled: false,
            reason: Some("cannot play this sound".into()),
        },
    ];
    m.apply(Event::Receivers(vec![living, receiver("b", "Bedroom")]), t);
    let film = r#"{"state":"playing","pos":5,"dur":60}"#;
    m.apply(Event::Media("a".into(), Playback::parse(film)), t);
    let mut h = window(m, "en");
    h.get_by_label("Move to");
    press(
        &mut h,
        "Move to Kitchen (cannot play this sound): Living room",
    );
    assert!(h.state().sent.is_empty(), "a greyed-out TV takes nothing");
    press(&mut h, "Move to Bedroom: Living room");
    assert_eq!(h.state().sent, [Command::MoveShow("a".into(), "b".into())]);
    // Until luchd says how it ended, the card says it moves, even with the TV it goes to left out of the entries.
    h.get_by_label("Moving…");
    let moves = std::mem::take(&mut h.state_mut().model.receivers[0].moves);
    h.run_steps(3);
    h.get_by_label("Moving…");
    h.state_mut().model.receivers[0].moves = moves;
    h.state_mut()
        .model
        .apply(Event::Moved("a".into()), Instant::now());
    h.run_steps(3);
    h.get_by_label("Move to");
}

#[test]
fn a_presentation_turns_pages() {
    let mut m = model();
    let t = Instant::now();
    m.present("a", "/home/a/talk.odp".into());
    let view = "http://127.0.0.1:1234/t/";
    m.apply(Event::Presented("a".into(), Ok(view.into())), t);
    m.apply(Event::Page("a".into(), "2/9".into()), t);
    let mut h = window(m, "en");
    h.get_by_label("Page 2 of 9");
    press(&mut h, "Next: Living room");
    press(&mut h, "Open the Presenter View: Living room");
    assert_eq!(
        h.state().sent,
        [
            Command::DocPage("a".into(), "next".into()),
            Command::Open(view.into())
        ]
    );
}

#[test]
fn a_link_is_sent_once_it_looks_like_one() {
    let mut h = window(model(), "en");
    press(&mut h, "Other ways and settings: Living room");
    press(&mut h, "Show a Link…: Living room");
    h.get_by_role(Role::TextInput).focus();
    h.run_steps(2);
    h.get_by_role(Role::TextInput)
        .type_text("https://example.org/a.mp4");
    h.run_steps(3);
    press(&mut h, "Show");
    let sent = &h.state().sent;
    assert_eq!(
        sent.last(),
        Some(&Command::Cast(
            "a".into(),
            vec!["https://example.org/a.mp4".into()]
        ))
    );
}

#[derive(Debug)]
struct Dropped(std::path::PathBuf);

impl eframe::egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }
}

#[test]
fn dropped_files_ask_which_receiver_then_go_there() {
    let mut h = window(model(), "en");
    let file = std::sync::Arc::new(Dropped("/home/a/photo.jpg".into()));
    h.input_mut().dropped_files.push(file);
    h.run_steps(3);
    h.get_by_label("Where to show the files?");
    h.get_by_role_and_label(Role::Button, "Bedroom").click();
    h.run_steps(3);
    assert_eq!(
        h.state().sent,
        [Command::Cast("b".into(), vec!["/home/a/photo.jpg".into()])]
    );
}

#[test]
fn a_tv_is_turned_off_and_forgotten_after_asking() {
    let mut m = model();
    let info = Info {
        paired: true,
        ..Info::default()
    };
    m.apply(Event::Info("a".into(), info, "ask".into()), Instant::now());
    m.apply(
        Event::Receiver(
            "a".into(),
            ReceiverSettings {
                audio: "auto".into(),
                codec: "auto".into(),
                sizes: Vec::new(),
                in_step: None,
            },
        ),
        Instant::now(),
    );
    let mut h = window(m, "en");
    // Tall enough for the whole card: what is scrolled out of view cannot be clicked.
    h.set_size(eframe::egui::vec2(460.0, 1600.0));
    h.state_mut().view.open.insert("a".into());
    h.run_steps(3);
    assert!(h.query_by_label("Turn Off the TV: Living room").is_none());
    press(&mut h, "More Settings: Living room");
    press(&mut h, "Always allow");
    press(&mut h, "Turn Off the TV: Living room");
    press(&mut h, "Forget Pairing…: Living room");
    press(&mut h, "Forget");
    assert_eq!(
        h.state().sent,
        [
            Command::SetInputChoice("a".into(), "always".into()),
            Command::Sleep("a".into()),
            Command::Forget("a".into()),
            Command::LoadInfo("a".into())
        ]
    );
}

#[test]
fn a_tv_that_is_off_here_is_turned_on_from_turn_on_below_the_list() {
    let mut m = model();
    let off = Known {
        id: "c".into(),
        name: "Kitchen".into(),
        here: true,
        wake: vec!["wol".into()],
        ..Known::default()
    };
    let away = Known {
        id: "d".into(),
        name: "Office".into(),
        here: false,
        ..off.clone()
    };
    m.apply(Event::Known(vec![off, away]), Instant::now());
    let mut h = window(m, "en");
    assert!(h.query_by_label("Turn On: Kitchen").is_none(), "folded");
    press(&mut h, "Turn On…");
    assert!(h.query_by_label("Turn On: Office").is_none(), "not here");
    press(&mut h, "Turn On: Kitchen");
    h.get_by_label("Turning on…");
    assert_eq!(h.state().sent, [Command::Wake("c".into())]);
}

#[test]
fn a_tv_not_listed_is_searched_for_or_added() {
    let mut h = window(model(), "en");
    press(&mut h, "TV not listed?");
    press(&mut h, "Search Harder");
    press(&mut h, "Add by Address…");
    h.get_by_role(Role::TextInput).focus();
    h.run_steps(2);
    h.get_by_role(Role::TextInput).type_text("192.0.2.5");
    h.run_steps(3);
    press(&mut h, "Add");
    assert_eq!(
        h.state().sent,
        [Command::Find, Command::AddReceiver("192.0.2.5".into())]
    );
    let failed = Event::Added(Err("no answer".into()));
    h.state_mut().model.apply(failed, Instant::now());
    h.run_steps(3);
    h.get_by_label("Could not add it: no answer");
}

#[test]
fn a_direct_connection_says_what_it_leaves_and_can_be_left() {
    let mut h = window(model(), "en");
    press(&mut h, "TV not listed?");
    h.set_size(eframe::egui::vec2(460.0, 1400.0));
    h.run_steps(2);
    press(&mut h, "Connect Directly (Wi-Fi Direct)…");
    let offers = Offers {
        tvs: vec![("0b6f1c2a".into(), "Projector".into())],
        leaves: Some("Home".into()),
    };
    let t = Instant::now();
    h.state_mut().model.apply(Event::DirectOffers(offers), t);
    h.run_steps(3);
    h.get_by_label("This computer leaves \"Home\" while it is on the TV's network.");
    press(&mut h, "Projector");
    let on = Status::parse(r#"{"step":"on","name":"Projector","ssid":"DIRECT-ab"}"#);
    h.state_mut().model.apply(Event::Direct(on), t);
    h.run_steps(3);
    press(&mut h, "Leave the TV's Network");
    assert_eq!(
        h.state().sent,
        [
            Command::LoadDirect,
            Command::Direct("0b6f1c2a".into()),
            Command::DirectOff
        ]
    );
}

#[test]
fn a_browser_is_let_in_after_its_code() {
    let mut m = model();
    let waiting = Browser {
        id: "r1".into(),
        name: "TV browser".into(),
        address: "192.0.2.9".into(),
        code: Some("4821".into()),
    };
    let url = Some("https://192.0.2.1:47801/".to_string());
    m.apply(Event::Web(url, vec![waiting]), Instant::now());
    let mut h = window(m, "en");
    h.get_by_label("4821");
    press(&mut h, "Allow");
    assert_eq!(
        h.state().sent,
        [Command::ApproveBrowser("r1".into(), true), Command::LoadWeb]
    );
}

#[test]
fn receiving_on_this_computer_is_switched() {
    let mut m = model();
    m.apply(Event::Receiving(Some(false)), Instant::now());
    let mut h = window(m, "en");
    press(&mut h, "Settings");
    h.get_by_role_and_label(Role::CheckBox, "Receive on this computer")
        .click();
    h.run_steps(3);
    assert_eq!(
        h.state().sent,
        [
            Command::LoadReceiving,
            Command::LoadDesktop,
            Command::SetReceiving(true)
        ]
    );
}

/// luch-parity spec/report_send.json (copied as report_send_cases.json): the words of the form's Send and of the
/// thank-you, in every language the window has.
#[test]
fn the_reports_words_are_the_specs() {
    let spec: serde_json::Value =
        serde_json::from_str(include_str!("report_send_cases.json")).unwrap();
    let s = &spec["strings"];
    for (code, _) in luch_gui::i18n::LANGUAGES {
        let t = luch_gui::i18n::Texts::new(code);
        let want = |k: &str| s[k][*code].as_str().unwrap().to_string();
        assert_eq!(t.t("report-send"), want("send"), "{code}");
        assert_eq!(t.t("report-thanks"), want("thanks"), "{code}");
        assert_eq!(
            t.tf("report-thanks-number", &[("number", "LUCH-1A2B3C4D")]),
            want("thanks_number").replace("{number}", "LUCH-1A2B3C4D"),
            "{code}"
        );
        assert_eq!(t.t("report-thanks-later"), want("thanks_later"), "{code}");
        assert_eq!(t.t("report-cannot-send"), want("cannot_send"), "{code}");
        assert_eq!(t.t("close"), want("close"), "{code}");
    }
}

#[test]
fn send_makes_the_report_and_sends_it_at_once_then_thanks_with_its_number() {
    let mut h = window(model(), "en");
    press(&mut h, "Settings");
    h.set_size(eframe::egui::vec2(460.0, 1400.0));
    h.run_steps(2);
    press(&mut h, "Report a Problem…");
    assert!(
        h.query_by_label("Make the File").is_none(),
        "no file in the way"
    );
    assert!(
        h.query_by_label_contains("LUCH-").is_none(),
        "no number before it is sent"
    );
    press(&mut h, "Send");
    assert_eq!(
        h.state().sent[2..],
        [Command::Report(
            1,
            String::new(),
            r#"{"files":[],"send":true}"#.into()
        )]
    );
    let written = Written {
        path: "/home/a/.cache/luch/reports/r.zip".into(),
        can_send: true,
    };
    let t = Instant::now();
    let next = h
        .state_mut()
        .model
        .apply(Event::Reported(1, Ok(written)), t);
    assert_eq!(
        next,
        [Command::SendReport(
            1,
            "/home/a/.cache/luch/reports/r.zip".into()
        )]
    );
    h.run_steps(2);
    h.get_by_label("Sending…");
    h.state_mut().model.apply(
        Event::ReportSent(
            1,
            Ok(luch_gui::report::Report::Sent(
                "LUCH-1A2B3C4D".into(),
                Vec::new(),
            )),
        ),
        t,
    );
    h.run_steps(2);
    h.get_by_label("Thanks for the feedback!");
    h.get_by_label("Report number: LUCH-1A2B3C4D");
    press(&mut h, "Close");
    assert!(h.query_by_label("Thanks for the feedback!").is_none());
}

#[test]
fn a_report_that_waits_thanks_without_a_number_and_a_build_that_sends_nothing_says_so() {
    let mut h = window(model(), "en");
    press(&mut h, "Settings");
    h.set_size(eframe::egui::vec2(460.0, 1400.0));
    h.run_steps(2);
    press(&mut h, "Report a Problem…");
    press(&mut h, "Send");
    let t = Instant::now();
    h.state_mut().model.apply(
        Event::ReportSent(1, Ok(luch_gui::report::Report::Queued)),
        t,
    );
    h.run_steps(2);
    h.get_by_label("Thanks for the feedback!");
    h.get_by_label("It will be sent by itself as soon as the server can be reached.");
    assert!(h.query_by_label_contains("LUCH-").is_none());
    press(&mut h, "Close");

    press(&mut h, "Report a Problem…");
    press(&mut h, "Send");
    let written = Written {
        path: "/home/a/Downloads/r.zip".into(),
        can_send: false,
    };
    let next = h
        .state_mut()
        .model
        .apply(Event::Reported(2, Ok(written)), t);
    assert!(next.is_empty(), "nothing to send to");
    h.run_steps(2);
    h.get_by_label("This build can't send reports. Save the file and send it to us yourself.");
    h.get_by_label("The file is in /home/a/Downloads/r.zip.");
    h.get_by_label("Open the Folder");
}

#[test]
fn what_comes_for_an_earlier_form_does_not_land_on_a_newer_one() {
    let mut h = window(model(), "en");
    press(&mut h, "Settings");
    h.set_size(eframe::egui::vec2(460.0, 1400.0));
    h.run_steps(2);
    press(&mut h, "Report a Problem…");
    press(&mut h, "Send");
    press(&mut h, "Close");
    press(&mut h, "Report a Problem…");
    let t = Instant::now();
    let w = |path: &str| Written {
        path: path.into(),
        can_send: true,
    };
    // The first form's report: still sent, as its person pressed Send, but the new form stays as it is.
    let next = h
        .state_mut()
        .model
        .apply(Event::Reported(1, Ok(w("/c/a.zip"))), t);
    assert_eq!(next, [Command::SendReport(1, "/c/a.zip".into())]);
    assert_eq!(h.state().model.report, None);
    h.state_mut().model.apply(
        Event::ReportSent(
            1,
            Ok(luch_gui::report::Report::Sent("LUCH-1".into(), Vec::new())),
        ),
        t,
    );
    assert_eq!(h.state().model.report, None);
    h.run_steps(2);
    assert!(h.query_by_label("Thanks for the feedback!").is_none());
}

#[test]
fn a_tvs_report_opens_the_form_joined_to_it_with_the_files_picked() {
    let mut h = window(model(), "en");
    h.set_size(eframe::egui::vec2(460.0, 1400.0));
    let t = Instant::now();
    let id = "0123456789abcdef0123456789abcdef";
    h.state_mut()
        .model
        .apply(Event::OpenReport(id.into(), "Living room TV".into()), t);
    h.run_steps(2);
    h.get_by_label("The TV Living room TV is reporting a problem: describe it here");
    press(&mut h, "Attach Files…");
    assert_eq!(
        h.state().sent.last(),
        Some(&Command::PickFiles(
            String::new(),
            Pick::Report,
            "Attach Files…".into()
        ))
    );
    h.state_mut().model.apply(
        Event::Picked(String::new(), Pick::Report, vec!["/home/a/v.mp4".into()]),
        t,
    );
    h.run_steps(2);
    h.get_by_label("Attached: v.mp4");
    press(&mut h, "Send");
    assert_eq!(
        h.state().sent.last(),
        Some(&Command::Report(
            1,
            String::new(),
            format!(r#"{{"files":["/home/a/v.mp4"],"report":"{id}","send":true}}"#)
        ))
    );
}

#[test]
fn a_tvs_report_leaves_a_form_being_written_alone_and_late_files_are_dropped() {
    let mut h = window(model(), "en");
    press(&mut h, "Settings");
    h.set_size(eframe::egui::vec2(460.0, 1400.0));
    h.run_steps(2);
    press(&mut h, "Report a Problem…");
    let t = Instant::now();
    h.state_mut().model.apply(
        Event::Picked(String::new(), Pick::Report, vec!["/home/a/a.png".into()]),
        t,
    );
    h.state_mut().model.apply(
        Event::OpenReport(
            "0123456789abcdef0123456789abcdef".into(),
            "Living room TV".into(),
        ),
        t,
    );
    h.run_steps(2);
    h.get_by_label("Report a Problem");
    h.get_by_label("Attached: a.png");
    assert_eq!(h.state().model.report_join, None);
    press(&mut h, "Close");
    h.state_mut().model.apply(
        Event::Picked(String::new(), Pick::Report, vec!["/home/a/late.png".into()]),
        t,
    );
    assert!(
        h.state().model.report_files.is_empty(),
        "picked after the form closed"
    );
}

/// `a` (Living room) and `b` (Bedroom) playing as a group, as luchd lists them and tells their numbers.
fn group(m: &mut Model) {
    let t = Instant::now();
    let mirroring = |id, name| Receiver {
        mirroring: true,
        ..receiver(id, name)
    };
    m.apply(
        Event::Receivers(vec![
            mirroring("a", "Living room"),
            mirroring("b", "Bedroom"),
        ]),
        t,
    );
    let stats = Stats::parse(
        r#"{"sender":{"fps":60},"group":{"id":"g","mode":"watch","d_video_ms":150,"d_audio_ms":150,
            "members":[{"id":"a","name":"Living room","role":"both","offset_ms":0},
                       {"id":"b","name":"Bedroom","role":"audio","offset_ms":40}],
            "local":{"in_step":true,"playing":true,"offset_ms":-15,"late":true}}}"#,
    );
    for id in ["a", "b"] {
        m.apply(Event::Stats(id.into(), stats.clone()), t);
    }
}

#[test]
fn several_receivers_are_picked_and_shown_together() {
    let mut h = window(model(), "en");
    press(&mut h, "Show on Several…");
    assert_eq!(
        h.state().sent,
        [Command::Load("a".into()), Command::Load("b".into())]
    );
    h.get_by_label("Pick at least two receivers.");
    for name in ["Living room", "Bedroom"] {
        h.get_by_role_and_label(Role::CheckBox, name).click();
        h.run_steps(3);
    }
    // The second card's roles; the picture goes first whatever the order of the list.
    h.get_all_by_label("Sound").nth(1).unwrap().click();
    h.run_steps(3);
    h.get_all_by_label("Picture").next().unwrap().click();
    h.run_steps(3);
    press(&mut h, "All in step");
    h.get_by_label("The same small delay everywhere. For several rooms.");
    press(&mut h, "Show on Selected (2)");
    assert_eq!(
        h.state().sent[2..],
        [Command::MirrorGroup(GroupRequest {
            ids: vec!["a".into(), "b".into()],
            roles: vec!["video".into(), "audio".into()],
            source: "fast".into(),
            mode: "watch".into(),
        })]
    );
    h.get_by_label("Starting…");
    press(&mut h, "Cancel");
    assert_eq!(h.state().sent[3..], [Command::Stop("a".into())]);
}

#[test]
fn this_computer_plays_in_step_when_its_sound_is_on() {
    let mut h = window(model(), "en");
    press(&mut h, "Show on Several…");
    h.get_by_role_and_label(Role::CheckBox, "Sound from this computer too, in step")
        .click();
    h.run_steps(3);
    assert_eq!(h.state().sent[2..], [Command::SetLocalInStep(false)]);

    let mut m = model();
    m.apply(
        Event::Sender(SenderSettings {
            local_audio: false,
            local_in_step: Some(true),
            watch_device: false,
            update_check: true,
        }),
        Instant::now(),
    );
    let mut h = window(m, "en");
    press(&mut h, "Show on Several…");
    h.get_by_label("Sound on this computer is off in Settings.");
}

#[test]
fn a_receiver_that_cannot_play_in_step_is_not_offered() {
    let mut m = model();
    m.apply(
        Event::Receiver(
            "b".into(),
            ReceiverSettings {
                audio: "auto".into(),
                codec: "auto".into(),
                sizes: Vec::new(),
                in_step: Some(false),
            },
        ),
        Instant::now(),
    );
    let mut h = window(m, "en");
    press(&mut h, "Show on Several…");
    h.get_by_label("Needs a newer Luch to play together with others");
    h.get_by_role_and_label(Role::CheckBox, "Bedroom").click();
    h.run_steps(3);
    assert!(h.state().view.choice.roles.is_empty());
}

#[test]
fn a_members_card_speaks_for_the_whole_group() {
    let mut m = model();
    group(&mut m);
    let mut h = window(m, "en");
    h.get_by_label("Together with Bedroom");
    press(&mut h, "Stop on All: Living room");
    assert_eq!(h.state().sent, [Command::Stop("a".into())]);
    assert_eq!(h.get_all_by_label("Stopping…").count(), 2, "both cards");
}

#[test]
fn a_running_group_is_changed_from_its_page() {
    let mut m = model();
    group(&mut m);
    let t = Instant::now();
    let mut receivers = m.receivers.clone();
    receivers.push(receiver("c", "Kitchen"));
    m.apply(Event::Receivers(receivers), t);
    let mut h = window(m, "en");
    press(&mut h, "Manage the Show: Living room");
    h.get_by_label("Delay for all ≈150 ms");
    h.get_by_label("+40 ms");
    h.get_by_label("This computer");
    h.get_by_label("This computer's sound output is slow, so its sound comes a little late.");
    h.get_by_label("Sound correction: This computer");
    press(&mut h, "Add a Receiver");
    h.get_all_by_label("Sound").last().unwrap().click();
    h.run_steps(3);
    press(&mut h, "Add a Receiver: Kitchen");
    h.get_by_label("Adding Kitchen…");
    press(&mut h, "Remove: Bedroom");
    assert!(h.query_by_label("Remove: Bedroom").is_none());
    press(&mut h, "Stop Showing");
    let sent = h.state().sent.clone();
    assert_eq!(
        sent[sent.len() - 3..],
        [
            Command::AddToGroup {
                member: "a".into(),
                id: "c".into(),
                role: "audio".into()
            },
            Command::RemoveFromGroup("b".into()),
            Command::Stop("a".into())
        ]
    );
}

#[test]
fn a_refusal_and_a_member_that_left_are_told_in_words() {
    let mut m = model();
    m.group_error = Some(GroupError::Start(
        "Bedroom cannot play in step yet: update it".into(),
    ));
    let mut h = window(m, "en");
    press(&mut h, "Show on Several…");
    h.get_by_label("Bedroom cannot play together with others yet. Update Luch on it.");
    press(
        &mut h,
        "Close: Bedroom cannot play together with others yet. Update Luch on it.",
    );
    assert_eq!(h.state().model.group_error, None);

    let mut m = model();
    group(&mut m);
    let t = Instant::now();
    let mut receivers = m.receivers.clone();
    receivers[1].mirroring = false;
    m.apply(Event::Receivers(receivers), t);
    let mut h = window(m, "en");
    press(&mut h, "Show on Several…");
    h.get_by_label("No longer in the show: Bedroom");
    h.get_by_label("The other receivers go on.");
}

/// The group's page in each of its states, in every language.
#[test]
fn every_group_state_draws_in_every_language() {
    let t = Instant::now();
    let states: [fn(&mut Model, Instant); 5] = [
        |_, _| {},
        |m, _| {
            m.start_group(GroupRequest {
                ids: vec!["a".into(), "b".into()],
                roles: vec!["both".into(), "both".into()],
                source: "monitor".into(),
                mode: "interactive".into(),
            });
        },
        |m, _| group(m),
        |m, _| {
            group(m);
            m.add_to_group("a", "c", "both");
            m.group_error = Some(GroupError::Add("c did not answer".into()));
        },
        |m, t| {
            m.apply(Event::Error("no reply".into()), t);
            m.group_error = Some(GroupError::Start(
                "Bedroom is playing already: stop it first".into(),
            ));
        },
    ];
    for (language, _) in LANGUAGES {
        for state in states {
            let mut m = model();
            state(&mut m, t);
            let mut h = window(m, language);
            h.state_mut().view.group = true;
            h.state_mut()
                .view
                .choice
                .roles
                .insert("a".into(), Default::default());
            h.run_steps(3);
            h.state_mut().view.group = false;
            h.run_steps(3);
        }
    }
}

#[test]
fn miracast_screens_are_searched_for_beside_a_list_and_maybe_screens_come_under_the_search() {
    let mut m = model();
    let maybe = Receiver {
        possible: true,
        can: vec!["mirror".into()],
        ..receiver("miracast:02:00:00:00:00:88", "Strict TV")
    };
    m.apply(
        Event::Receivers(vec![receiver("a", "Living room"), maybe]),
        Instant::now(),
    );
    let mut h = window(m, "en");
    h.set_size(eframe::egui::vec2(460.0, 1400.0));
    h.run_steps(2);
    h.get_by_label("Open Screen Mirroring (Miracast) on the TV.");
    h.get_by_label("Maybe screens (no Miracast answer yet)");
    h.get_by_label("Show: Strict TV");
    press(&mut h, "Search Miracast Screens");
    assert_eq!(h.state().sent, [Command::FindMiracast]);
}

/// Luch in a KDE desktop with GNOME Files: the tray switch, the widget installed from the copy Luch ships, what to do
/// next, and Phosh's tile asked of the system's packages.
#[test]
fn desktop_integrations_are_installed_from_the_settings() {
    let mut m = model();
    let json = r#"{"tray": {"choice": "auto", "shown": true, "gnome_shell": false, "flatpak": false},
      "items": [
        {"id": "gnome-shell", "here": false, "installed": "none", "can_install": true},
        {"id": "plasma", "here": true, "installed": "none", "user_copy": false, "enabled": null,
         "version": "", "shipped": "1.2", "can_install": true, "package": "plasma-applet-luch"},
        {"id": "phosh", "here": true, "installed": "none", "can_install": false, "package": "luch-phosh"},
        {"id": "nautilus", "here": true, "installed": "user", "user_copy": true, "update": true,
         "shipped": "", "can_install": true, "package": "luch-nautilus"}
      ]}"#;
    m.apply(Event::Desktop(Desktop::parse(json)), Instant::now());
    let mut h = window_sized(m, "en", 2400.0);
    press(&mut h, "Settings");
    h.state_mut().sent.clear();
    assert!(h
        .query_by_label("GNOME Shell: Luch in the top bar's menu")
        .is_none());

    h.get_by_role_and_label(Role::CheckBox, "Show tray icon")
        .click();
    h.run_steps(3);
    assert_eq!(h.state().sent, [Command::SetTrayIcon("off".into())]);
    h.state_mut().sent.clear();

    // KDE's widget, then GNOME Files' menu brought up to date, then the Phosh tile's package.
    let installs: Vec<_> = h.query_all_by_label("Install").collect();
    assert_eq!(installs.len(), 2);
    installs[0].click();
    h.run_steps(3);
    assert_eq!(
        h.state().sent,
        [Command::InstallIntegration("plasma".into())]
    );
    let t = Instant::now();
    h.state_mut().model.apply(
        Event::Integrated("plasma".into(), Ok("add-widget".into())),
        t,
    );
    h.run_steps(3);
    assert!(h.query_by_label_contains("Add Widgets…").is_some());

    h.state_mut().sent.clear();
    press(&mut h, "Update");
    assert_eq!(
        h.state().sent,
        [Command::InstallIntegration("nautilus".into())]
    );
    // One at a time: the others wait for its answer.
    h.state_mut().sent.clear();
    h.query_all_by_label("Install").nth(1).unwrap().click();
    h.run_steps(3);
    assert!(h.state().sent.is_empty());
    h.state_mut().model.apply(
        Event::Integrated("nautilus".into(), Ok("restart-files".into())),
        t,
    );

    h.state_mut().sent.clear();
    // The widget's row still offers it until luchd's list comes: the tile's is the second.
    h.query_all_by_label("Install").nth(1).unwrap().click();
    h.run_steps(3);
    assert_eq!(
        h.state().sent,
        [Command::InstallIntegration("phosh".into())]
    );
    h.state_mut()
        .model
        .apply(Event::Integrated("phosh".into(), Ok("package".into())), t);
    assert_eq!(h.state().model.integrating, Some(("phosh".into(), true)));
    h.state_mut().model.apply(
        Event::IntegrationChanged("phosh".into(), "no package luch-phosh".into()),
        t,
    );
    h.run_steps(3);
    assert_eq!(h.state().model.integrating, None);
    assert!(h.query_by_label_contains("no package luch-phosh").is_some());

    // PackageKit may fail before luchd's answer comes: its signal first, then "package".
    h.state_mut().sent.clear();
    h.query_all_by_label("Install").nth(1).unwrap().click();
    h.run_steps(3);
    let model = &mut h.state_mut().model;
    model.apply(
        Event::IntegrationChanged("phosh".into(), "no PackageKit".into()),
        t,
    );
    model.apply(Event::Integrated("phosh".into(), Ok("package".into())), t);
    assert_eq!(model.integrating, None);
    assert_eq!(
        model.integrated,
        Some(("phosh".into(), Err("no PackageKit".into())))
    );
}

#[test]
fn gnomes_extension_from_the_system_package_is_turned_on() {
    let mut m = model();
    let json = r#"{"tray": {"choice": "auto", "shown": false, "gnome_shell": true, "flatpak": false,
                            "panel_has_luch": false},
      "items": [
        {"id": "gnome-shell", "here": true, "installed": "system", "user_copy": false, "enabled": false,
         "version": "0.7.0", "shipped": "0.7.0", "can_install": true, "package": "gnome-shell-extension-luch"}
      ]}"#;
    m.apply(Event::Desktop(Desktop::parse(json)), Instant::now());
    let mut h = window_sized(m, "en", 2400.0);
    press(&mut h, "Settings");
    assert!(h
        .query_by_label_contains("Installed by the system package gnome-shell-extension-luch")
        .is_some());
    assert!(
        h.query_by_label("Remove").is_none(),
        "the package's to remove"
    );
    h.state_mut().sent.clear();
    press(&mut h, "Turn on");
    assert_eq!(
        h.state().sent,
        [Command::InstallIntegration("gnome-shell".into())]
    );
    h.state_mut().model.apply(
        Event::Integrated("gnome-shell".into(), Ok("relogin".into())),
        Instant::now(),
    );
    h.run_steps(3);
    assert!(h
        .query_by_label_contains("Log out and back in once")
        .is_some());
}
