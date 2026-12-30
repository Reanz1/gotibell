//! Engine behaviour against the mock server. Numbers refer to the rules in
//! `docs/design.md`.

mod common;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::*;
use gotibell_core::api::Client;
use gotibell_core::tls::Trust;
use gotibell_core::{
    Command, ConnState, Event, MissedPolicy, NotifyAction, Settings, Urgency,
};
use serde_json::json;

fn settings(missed: MissedPolicy) -> Settings {
    Settings {
        missed,
        ..Settings::default()
    }
}

/// Restarts with `count` missed messages above ID 1 and waits until online.
fn missed(policy: MissedPolicy, priorities: &[i64]) -> (Server, Harness) {
    let server = Server::start();
    server.store([message(1, 5)]);
    server.store(
        priorities
            .iter()
            .enumerate()
            .map(|(i, p)| message(i as i64 + 2, *p)),
    );
    let mut h = Setup::signed_in(&server, settings(policy), 1, 1).start();
    h.online();
    (server, h)
}

#[test]
fn rule_1_token_only_in_header_and_never_stored_or_printed() {
    let server = Server::start();
    server.store([message(1, 5)]);
    let mut h = Harness::sign_in(&server);
    server.post(message(2, 5));
    h.added();
    h.engine.send(Command::Delete(1));
    h.expect(Event::Removed(1));
    server.data(|d| {
        assert!(d.requests.len() >= 5);
        for (request, key) in &d.requests {
            assert_eq!(key.as_deref(), Some(TOKEN), "{request}");
            assert!(!request.contains(TOKEN) && !request.contains("token"), "{request}");
        }
    });
    assert_eq!(h.secrets.token.lock().unwrap().as_deref(), Some(TOKEN));
    let paths = h.dir.paths();
    for file in [paths.settings_file(), paths.state_file()] {
        assert!(!std::fs::read_to_string(file).unwrap().contains(TOKEN));
    }
    assert!(!format!("{:?}", h.log).contains(TOKEN));
    let command = Command::SignIn {
        url: server.url.clone(),
        token: TOKEN.into(),
        self_signed: false,
    };
    assert!(!format!("{command:?}").contains(TOKEN));
}

#[test]
fn rule_1_redirects_are_not_followed() {
    let target = Server::start();
    let server = Server::start();
    server.data(|d| d.redirect = Some(target.url.clone()));
    let mut h = Setup::new().start();
    h.engine.send(Command::SignIn {
        url: server.url.clone(),
        token: TOKEN.into(),
        self_signed: false,
    });
    let reason = h.wait(|e| match e {
        Event::SignInFailed(reason) => Some(reason.clone()),
        _ => None,
    });
    assert!(reason.contains(&target.url), "{reason}");
    assert!(!reason.contains(TOKEN));
    assert_eq!(target.data(|d| d.requests.len()), 0);
    assert_eq!(*h.secrets.token.lock().unwrap(), None);
}

#[test]
fn rule_2_sub_path_and_trailing_slashes() {
    let server = Server::start_at("/gotify");
    server.store([message(1, 5)]);
    let mut h = Setup::new().start();
    h.engine.send(Command::SignIn {
        url: format!(" {}// ", server.url),
        token: TOKEN.into(),
        self_signed: false,
    });
    h.online();
    let view = &h.last_reset()[0];
    assert_eq!(
        view.icon_url.as_deref(),
        Some(format!("{}/image/one.png", server.url).as_str())
    );
    // Only routes below `/gotify` exist; the log holds the part after it.
    assert_eq!(server.count("GET /stream"), 1);
    assert!(h.log.iter().any(|e| matches!(
        e,
        Event::Settings(s) if s.server_url == server.url
    )));
}

#[test]
fn rule_4_stream_first_no_gap_no_duplicate() {
    let server = Server::start();
    server.store([message(1, 5)]);
    let setup = Setup::signed_in(&server, Settings::default(), 1, 1);
    // ID 2 is both in page 1 and on the stream; ID 3 only on the stream.
    server.data(|d| d.during_fetch = Some((message(2, 5), message(3, 5))));
    let mut h = setup.start();
    assert_eq!(ids(&h.reset().0), [2, 1]);
    assert_eq!(h.added().id, 3);
    let rest = h.drain();
    assert!(!rest.iter().any(|e| matches!(e, Event::Added(_))), "{rest:?}");
    assert_eq!(h.notifier.ids(), [Some(2), Some(3)]);
    assert_eq!(h.last_unread(), 2);
    server.data(|d| {
        let at = |prefix: &str| d.requests.iter().position(|(r, _)| r.starts_with(prefix));
        assert!(at("GET /stream").unwrap() < at("GET /message").unwrap());
    });
}

#[test]
fn rule_5_first_sign_in_does_not_notify() {
    let server = Server::start();
    server.store((1..=8).map(|i| message(i, 9)));
    let h = Harness::sign_in(&server);
    assert_eq!(h.last_reset().len(), 8);
    assert!(h.notifier.shown().is_empty());
    assert_eq!(h.last_unread(), 0);
    let state = h.stored_state();
    assert_eq!((state.last_seen, state.last_read), (Some(8), Some(8)));
}

#[test]
fn rule_6_exactly_five_are_notified_individually() {
    let (_server, h) = missed(MissedPolicy::Smart, &[1, 4, 8, 0, 5, 3, -1]);
    assert_eq!(
        h.notifier.ids(),
        [Some(2), Some(3), Some(4), Some(6), Some(7)]
    );
    let urgency: Vec<Urgency> = h.notifier.shown().iter().map(|n| n.urgency).collect();
    use Urgency::{Critical, Low, Normal};
    assert_eq!(urgency, [Low, Normal, Critical, Normal, Low]);
    assert_eq!(h.last_unread(), 7);
}

#[test]
fn rule_6_six_become_one_summary_with_the_highest_priority() {
    let (_server, h) = missed(MissedPolicy::Smart, &[1, 2, 9, 3, 4, 5, 0]);
    let shown = h.notifier.shown();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].message_id, None);
    assert_eq!(shown[0].title, "6 new messages");
    assert_eq!(shown[0].urgency, Urgency::Critical);
}

#[test]
fn rule_6_priority_zero_only_is_silent() {
    for policy in [MissedPolicy::Smart, MissedPolicy::Summary] {
        let (_server, h) = missed(policy, &[0, 0, -2]);
        assert!(h.notifier.shown().is_empty());
    }
}

#[test]
fn rule_6_summary_and_none_policies() {
    let (_server, h) = missed(MissedPolicy::Summary, &[2]);
    assert_eq!(h.notifier.shown()[0].title, "1 new message");
    assert_eq!(h.notifier.shown()[0].urgency, Urgency::Low);
    let (_server, h) = missed(MissedPolicy::None, &[9, 9]);
    assert!(h.notifier.shown().is_empty());
    assert_eq!(h.last_unread(), 2);
}

#[test]
fn rule_6_pages_back_to_last_seen_and_stops_at_500() {
    let server = Server::start();
    server.store((1..=300).map(|i| message(i, 5)));
    let mut h = Setup::signed_in(&server, Settings::default(), 20, 20).start();
    h.online();
    assert_eq!(h.notifier.shown()[0].title, "280 new messages");
    assert_eq!(h.last_reset().len(), 300);
    drop(h);

    server.store((301..=900).map(|i| message(i, 5)));
    let before = server.count("GET /message");
    let mut h = Setup::signed_in(&server, Settings::default(), 20, 20).start();
    h.online();
    assert_eq!(server.count("GET /message") - before, 5);
    assert_eq!(h.last_reset().len(), 500);
    assert_eq!(h.notifier.shown()[0].title, "500+ new messages");
    assert_eq!(h.stored_state().last_seen, Some(900));
}

#[test]
fn rule_7_server_reset_lowers_the_marks() {
    let server = Server::start();
    server.store([message(1, 5), message(2, 5)]);
    let mut h = Setup::signed_in(&server, Settings::default(), 90, 80).start();
    h.online();
    let state = h.stored_state();
    assert_eq!((state.last_seen, state.last_read), (Some(2), Some(2)));
    assert!(h.notifier.shown().is_empty());
    server.post(message(3, 5));
    h.added();
    h.drain();
    assert_eq!(h.last_unread(), 1);
}

#[test]
fn rule_8_paused_counts_but_does_not_notify_or_replay() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    h.engine.send(Command::SetPaused(true));
    h.expect(Event::Paused(true));
    server.post(message(1, 9));
    h.added();
    h.expect(Event::Unread(1));
    h.engine.send(Command::SetPaused(false));
    h.expect(Event::Paused(false));
    // A reconnect must not treat it as missed.
    server.push(Push::Drop);
    h.wait(|e| matches!(e, Event::State(ConnState::Offline { .. })).then_some(()));
    h.online();
    assert!(h.notifier.shown().is_empty());
    server.post(message(2, 9));
    h.added();
    assert_eq!(h.notifier.ids(), [Some(2)]);
}

#[test]
fn rule_9_unauthorised_stops_retrying() {
    let server = Server::start();
    let setup = Setup::signed_in(&server, Settings::default(), 0, 0);
    server.data(|d| d.reject = true);
    let mut h = setup.start();
    h.state(ConnState::AuthFailed);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(server.data(|d| d.requests.len()), 1);
    // A later refresh tries the stored token again.
    server.data(|d| d.reject = false);
    h.engine.send(Command::Refresh);
    h.online();
}

#[test]
fn rule_9_dropped_connection_reconnects_and_catches_up() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    server.store([message(1, 5)]);
    server.push(Push::Drop);
    h.wait(|e| matches!(e, Event::State(ConnState::Offline { .. })).then_some(()));
    h.online();
    assert_eq!(ids(&h.last_reset()), [1]);
    assert_eq!(h.notifier.ids(), [Some(1)]);
    assert_eq!(server.data(|d| d.connections), 2);
}

#[test]
fn rule_9_pings_keep_alive_and_silence_means_dead() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    std::thread::sleep(timing().dead_after * 2);
    assert!(h.drain().is_empty(), "{:?}", h.log);
    server.data(|d| d.mute = true);
    let reason = h.wait(|e| match e {
        Event::State(ConnState::Offline { reason }) => Some(reason.clone()),
        _ => None,
    });
    assert!(reason.contains("no answer"), "{reason}");
    server.data(|d| d.mute = false);
    h.online();
}

#[test]
fn rule_10_untrusted_text() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    server.post(json!({
        "id": 1, "appid": 1, "priority": 5,
        "message": concat!(
            "<b>x</b> [l](javascript:alert(1)) ",
            "![i](file:///etc/passwd) ![ok](https://e.org/b.png)"
        ),
        "extras": {
            "client::display": {"contentType": "text/markdown"},
            "client::notification": {
                "click": {"url": "javascript:alert(2)"},
                "bigImageUrl": "file:///etc/shadow"
            }
        }
    }));
    let view = h.added();
    assert!(view.html.contains("&lt;b&gt;x&lt;/b&gt;"), "{}", view.html);
    assert!(!view.html.contains("javascript:") && !view.html.contains("file:"));
    assert_eq!(view.images, ["https://e.org/b.png"]);
    assert_eq!(view.click_url, None);
    assert_eq!(view.title, "App One");

    server.post(json!({"id": 2, "appid": 1, "message": "<i>\nplain", "priority": 5, "extras": {
        "client::notification": {
            "click": {"url": "https://e.org/go"},
            "bigImageUrl": "https://e.org/big.png"
        }
    }}));
    let view = h.added();
    assert_eq!(view.html, "&lt;i&gt;<br />\nplain");
    assert_eq!(view.images, ["https://e.org/big.png"]);
    assert_eq!(view.click_url.as_deref(), Some("https://e.org/go"));
}

#[test]
fn rule_11_failed_delete_and_clear_keep_the_list() {
    let server = Server::start();
    server.store([message(1, 5), message(2, 5)]);
    let mut h = Harness::sign_in(&server);
    server.data(|d| d.fail_delete = true);
    for command in [Command::Delete(1), Command::ClearAll] {
        h.engine.send(command);
        h.wait(|e| matches!(e, Event::ActionFailed(_)).then_some(()));
        let rest = h.drain();
        assert!(
            !rest
                .iter()
                .any(|e| matches!(e, Event::Removed(_) | Event::Reset { .. })),
            "{rest:?}"
        );
    }
    assert!(h.notifier.closed.lock().unwrap().is_empty());

    server.data(|d| d.fail_delete = false);
    h.engine.send(Command::Delete(1));
    h.expect(Event::Removed(1));
    assert_eq!(*h.notifier.closed.lock().unwrap(), [1]);
    let closed_all = h.notifier.closed_all();
    h.engine.send(Command::ClearAll);
    assert_eq!(h.reset(), (Vec::new(), false));
    assert_eq!(h.notifier.closed_all(), closed_all + 1);
    assert_eq!(server.data(|d| d.messages.len()), 0);
}

#[test]
fn rule_12_null_unknown_and_malformed_data() {
    let server = Server::start();
    server.store([
        json!({
            "id": 1, "appid": 1, "message": "a",
            "extras": null, "title": null, "priority": null
        }),
        json!({
            "id": 2, "appid": 1, "message": "b",
            "surprise": [1], "extras": {"client::display": 7}
        }),
    ]);
    let mut h = Harness::sign_in(&server);
    assert_eq!(ids(&h.last_reset()), [2, 1]);
    server.push(Push::Text("not json".into()));
    server.push(Push::Text(r#"{"message":"no id"}"#.into()));
    server.post(message(3, 5));
    assert_eq!(h.added().id, 3);
    assert_eq!(server.data(|d| d.connections), 1);
}

#[test]
fn rule_13_keyring_errors_are_readable() {
    let server = Server::start();
    let setup = Setup::signed_in(&server, Settings::default(), 0, 0);
    *setup.secrets.broken.lock().unwrap() = true;
    let mut h = setup.start();
    h.expect(Event::SignInFailed("The system keyring is locked".into()));
    h.engine.send(Command::SignIn {
        url: server.url.clone(),
        token: TOKEN.into(),
        self_signed: false,
    });
    h.expect(Event::SignInFailed("The system keyring is locked".into()));
    *h.secrets.broken.lock().unwrap() = false;
    h.engine.send(Command::Refresh);
    h.online();
}

#[test]
fn sign_in_rejects_bad_input_and_wrong_tokens() {
    let server = Server::start();
    let mut h = Setup::new().start();
    h.state(ConnState::SignedOut);
    for (url, token) in [
        ("ftp://x", TOKEN),
        (server.url.as_str(), ""),
        (server.url.as_str(), "Awrong"),
    ] {
        h.engine.send(Command::SignIn {
            url: url.into(),
            token: token.into(),
            self_signed: false,
        });
        h.wait(|e| matches!(e, Event::SignInFailed(_)).then_some(()));
    }
    assert_eq!(*h.secrets.token.lock().unwrap(), None);
}

#[test]
fn unknown_application_is_fetched_again() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    server.data(|d| d.apps.push(json!({"id": 2, "name": "New App", "image": null})));
    let before = server.count("GET /application");
    let mut new = message(1, 5);
    new["appid"] = json!(2);
    server.post(new);
    let view = h.added();
    assert_eq!(view.app_name, "New App");
    assert_eq!(view.icon_url, None);
    assert_eq!(server.count("GET /application"), before + 1);
}

#[test]
fn load_more_appends_older_messages() {
    let server = Server::start();
    server.store((1..=230).map(|i| message(i, 5)));
    let mut h = Harness::sign_in(&server);
    assert_eq!(h.last_reset().len(), 100);
    for (first, last, more) in [(130, 31, true), (30, 1, false)] {
        h.engine.send(Command::LoadMore);
        let (messages, has_more) = h.wait(|e| match e {
            Event::Appended { messages, has_more } => Some((messages.clone(), *has_more)),
            _ => None,
        });
        assert_eq!(ids(&messages), (last..=first).rev().collect::<Vec<i64>>());
        assert_eq!(has_more, more);
    }
    h.engine.send(Command::LoadMore);
    h.expect(Event::Appended {
        messages: Vec::new(),
        has_more: false,
    });
}

#[test]
fn refresh_reports_deletions_and_keeps_unread_right() {
    let server = Server::start();
    server.store([message(1, 5)]);
    let mut h = Harness::sign_in(&server);
    server.post(message(2, 5));
    server.post(message(3, 5));
    h.expect(Event::Unread(2));
    server.data(|d| d.messages.remove(&2));
    h.engine.send(Command::Refresh);
    let (messages, _) = h.reset();
    assert_eq!(ids(&messages), [3, 1]);
    assert!(messages[0].unread && !messages[1].unread);
    h.expect(Event::Unread(1));
    assert_eq!(*h.notifier.closed.lock().unwrap(), [2]);
}

#[test]
fn mark_all_read_persists_across_restarts() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    server.post(message(1, 5));
    h.expect(Event::Unread(1));
    h.engine.send(Command::MarkAllRead);
    h.expect(Event::AllRead);
    h.expect(Event::Unread(0));
    assert_eq!(h.stored_state().last_read, Some(1));

    let setup = h.stop();
    server.store([message(2, 5)]);
    let mut h = setup.start();
    h.online();
    let unread: Vec<(i64, bool)> = h.last_reset().iter().map(|v| (v.id, v.unread)).collect();
    assert_eq!(unread, [(2, true), (1, false)]);
    assert_eq!(h.last_unread(), 1);
}

#[test]
fn sign_out_forgets_everything() {
    let server = Server::start();
    server.store([message(1, 5)]);
    let mut h = Harness::sign_in(&server);
    let closed_all = h.notifier.closed_all();
    h.engine.send(Command::SignOut);
    h.state(ConnState::SignedOut);
    h.drain();
    assert!(h.last_reset().is_empty());
    assert_eq!(h.notifier.closed_all(), closed_all + 1);
    assert_eq!(*h.secrets.token.lock().unwrap(), None);
    assert!(!h.dir.paths().state_file().exists());
    assert_eq!(Settings::load(&h.dir.paths()).server_url, "");
    assert_eq!(server.data(|d| d.connections), 1);
}

#[test]
fn clicks_open_the_url_or_the_list() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    let handler = h.notifier.handler.lock().unwrap().clone().unwrap();
    handler(NotifyAction {
        click_url: Some("https://e.org/".into()),
        activation_token: Some("t".into()),
    });
    h.expect(Event::OpenUrl {
        url: "https://e.org/".into(),
        activation_token: Some("t".into()),
    });
    handler(NotifyAction {
        click_url: None,
        activation_token: None,
    });
    h.expect(Event::OpenList {
        activation_token: None,
    });
}

#[test]
fn autostart_and_missed_settings_are_saved() {
    let mut h = Setup::new().start();
    let file = gotibell_core::autostart::file_path(&h.dir.paths());
    h.engine.send(Command::SetAutostart(true));
    h.wait(|e| matches!(e, Event::Settings(s) if s.autostart).then_some(()));
    h.engine.send(Command::SetMissed(MissedPolicy::None));
    h.wait(|e| matches!(e, Event::Settings(s) if s.missed == MissedPolicy::None).then_some(()));
    assert!(std::fs::read_to_string(&file).unwrap().contains("--background"));
    h.engine.send(Command::SetAutostart(false));
    h.wait(|e| matches!(e, Event::Settings(s) if !s.autostart).then_some(()));
    assert!(!file.exists());
    assert!(!Settings::load(&h.dir.paths()).autostart);
}

#[test]
fn tray_icon_choice_is_saved() {
    use gotibell_core::TrayIcon;
    let mut h = Setup::new().start();
    h.engine.send(Command::SetTrayIcon(TrayIcon::DeskBell));
    h.engine.send(Command::SetTrayPlain(true));
    h.wait(|e| {
        matches!(e, Event::Settings(s) if s.tray_icon == TrayIcon::DeskBell && s.tray_plain)
            .then_some(())
    });
    let saved = Settings::load(&h.dir.paths());
    assert_eq!((saved.tray_icon, saved.tray_plain), (TrayIcon::DeskBell, true));
}

/// Waits until the condition holds.
fn until(mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "condition was never met");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn reads(h: &Harness) -> u32 {
    h.secrets.reads.load(Ordering::SeqCst)
}

fn sign_in_failures(h: &Harness) -> usize {
    h.log
        .iter()
        .filter(|e| matches!(e, Event::SignInFailed(_)))
        .count()
}

#[test]
fn late_keyring_is_retried_and_reported_once() {
    let server = Server::start();
    let setup = Setup::signed_in(&server, Settings::default(), 0, 0);
    *setup.secrets.broken.lock().unwrap() = true;
    let mut h = setup.start();
    h.wait(|e| matches!(e, Event::SignInFailed(_)).then_some(()));
    until(|| reads(&h) >= 4);
    // A failed sign-in does not end the retries.
    h.engine.send(Command::SignIn {
        url: server.url.clone(),
        token: "Awrong".into(),
        self_signed: false,
    });
    h.wait(|e| matches!(e, Event::SignInFailed(_)).then_some(()));
    let before = reads(&h);
    until(|| reads(&h) >= before + 2);
    h.drain();
    assert_eq!(sign_in_failures(&h), 2, "{:?}", h.log);
    *h.secrets.broken.lock().unwrap() = false;
    h.online();
}

#[test]
fn refresh_retries_the_keyring_at_once() {
    let server = Server::start();
    let mut setup = Setup::signed_in(&server, Settings::default(), 0, 0);
    setup.timing.backoff_min = Duration::from_secs(120);
    setup.timing.backoff_max = Duration::from_secs(120);
    *setup.secrets.broken.lock().unwrap() = true;
    let mut h = setup.start();
    h.wait(|e| matches!(e, Event::SignInFailed(_)).then_some(()));
    *h.secrets.broken.lock().unwrap() = false;
    h.engine.send(Command::Refresh);
    h.online();
}

#[test]
fn sign_out_and_sign_in_stop_the_keyring_retries() {
    let server = Server::start();
    for sign_out in [true, false] {
        let setup = Setup::signed_in(&server, Settings::default(), 0, 0);
        *setup.secrets.broken.lock().unwrap() = true;
        let mut h = setup.start();
        until(|| reads(&h) >= 2);
        if sign_out {
            h.engine.send(Command::SignOut);
        } else {
            *h.secrets.broken.lock().unwrap() = false;
            h.engine.send(Command::SignIn {
                url: server.url.clone(),
                token: TOKEN.into(),
                self_signed: false,
            });
            h.online();
        }
        h.drain();
        let after = reads(&h);
        std::thread::sleep(timing().backoff_max * 4);
        assert_eq!(reads(&h), after, "sign_out: {sign_out}");
    }
}

#[test]
fn a_missing_token_is_not_retried() {
    let server = Server::start();
    let setup = Setup::signed_in(&server, Settings::default(), 0, 0);
    *setup.secrets.token.lock().unwrap() = None;
    let mut h = setup.start();
    h.state(ConnState::SignedOut);
    std::thread::sleep(timing().backoff_max * 4);
    assert_eq!(reads(&h), 1);
    assert_eq!(sign_in_failures(&h), 0);
}

#[test]
fn a_deleted_message_stays_gone_when_the_newest_id_goes_back() {
    for reconnect in [false, true] {
        let server = Server::start();
        server.store([message(1, 5), message(2, 5), message(3, 5)]);
        let mut h = Harness::sign_in(&server);
        h.engine.send(Command::Delete(3));
        h.expect(Event::Removed(3));
        // ID 1 is deleted but the next page still has it.
        server.data(|d| d.keep_deleted = true);
        h.engine.send(Command::Delete(1));
        h.expect(Event::Removed(1));
        if reconnect {
            server.push(Push::Drop);
        } else {
            h.engine.send(Command::Refresh);
        }
        assert_eq!(ids(&h.reset().0), [2], "reconnect: {reconnect}");
    }
}

#[test]
fn clear_all_wins_over_a_refresh_in_flight() {
    let server = Server::start();
    server.store((1..=150).map(|i| message(i, 5)));
    let mut h = Harness::sign_in(&server);
    h.engine.send(Command::Delete(150));
    h.expect(Event::Removed(150));
    // Page 1 now reaches ID 50, which is not loaded.
    let built = server.data(|d| {
        d.delay = Duration::from_millis(500);
        d.pages_built
    });
    h.engine.send(Command::Refresh);
    until(|| server.data(|d| d.pages_built) > built);
    h.engine.send(Command::ClearAll);
    assert_eq!(h.reset(), (Vec::new(), false));
    assert_eq!(h.reset(), (Vec::new(), false));
}

#[test]
fn refresh_notifies_new_messages_whatever_the_policy() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    h.engine.send(Command::SetMissed(MissedPolicy::None));
    server.store((1..=7).map(|i| message(i, 5)));
    h.engine.send(Command::Refresh);
    h.wait(|e| matches!(e, Event::Reset { messages, .. } if !messages.is_empty()).then_some(()));
    h.drain();
    let expected: Vec<Option<i64>> = (1..=7).map(Some).collect();
    assert_eq!(h.notifier.ids(), expected);
}

/// Sends requests to `server`, switches away while they are pending and
/// checks that their results are ignored.
fn stale_results_are_dropped(switch: impl FnOnce(&mut Harness)) {
    let server = Server::start();
    server.store((1..=150).map(|i| message(i, 5)));
    let mut h = Harness::sign_in(&server);
    let built = server.data(|d| {
        d.delay = Duration::from_millis(800);
        d.pages_built
    });
    h.engine.send(Command::Delete(150));
    h.engine.send(Command::Refresh);
    h.engine.send(Command::LoadMore);
    until(|| server.data(|d| d.pages_built) >= built + 2);
    until(|| server.count("DELETE /message/150") == 1);
    switch(&mut h);
    std::thread::sleep(Duration::from_millis(1200));
    let late = h.drain();
    assert!(late.is_empty(), "{late:?}");
}

#[test]
fn stale_results_after_sign_out_are_dropped() {
    stale_results_are_dropped(|h| {
        h.engine.send(Command::SignOut);
        h.state(ConnState::SignedOut);
        h.wait(|e| matches!(e, Event::Settings(_)).then_some(()));
    });
}

#[test]
fn stale_results_after_a_server_change_are_dropped() {
    let other = Server::start();
    stale_results_are_dropped(|h| {
        h.engine.send(Command::SignIn {
            url: other.url.clone(),
            token: TOKEN.into(),
            self_signed: false,
        });
        h.online();
    });
}

#[test]
fn backoff_grows_and_resets_after_a_stable_connection() {
    let server = Server::start();
    server.data(|d| d.refuse_stream = true);
    let mut setup = Setup::signed_in(&server, Settings::default(), 0, 0);
    setup.timing.backoff_min = Duration::from_millis(100);
    setup.timing.backoff_max = Duration::from_millis(800);
    setup.timing.stable_after = Duration::from_millis(1500);
    let mut h = setup.start();
    let requests = || server.data(|d| d.stream_requests.clone());
    until(|| requests().len() >= 6);
    let times = requests();
    let gaps: Vec<Duration> = times.windows(2).map(|w| w[1] - w[0]).collect();
    // Each delay is between half of the nominal value and the value.
    assert!(gaps[0] < Duration::from_millis(350), "{gaps:?}");
    assert!(gaps[2] >= Duration::from_millis(200), "{gaps:?}");
    assert!(gaps[3] >= Duration::from_millis(400), "{gaps:?}");
    assert!(gaps[4] < Duration::from_millis(1100), "capped: {gaps:?}");

    // Time from losing the connection to the next attempt.
    let mut retry_after = |connected: Duration| {
        server.data(|d| d.refuse_stream = false);
        h.online();
        std::thread::sleep(connected);
        let seen = requests().len();
        let lost = Instant::now();
        server.data(|d| d.refuse_stream = true);
        server.push(Push::Drop);
        until(|| requests().len() > seen);
        let delay = requests()[seen] - lost;
        h.wait(|e| matches!(e, Event::State(ConnState::Offline { .. })).then_some(()));
        delay
    };
    let short = retry_after(Duration::ZERO);
    assert!(short >= Duration::from_millis(400), "{short:?}");
    let stable = retry_after(Duration::from_millis(1700));
    assert!(stable < Duration::from_millis(350), "{stable:?}");
}

fn sign_in_error(url: &str, token: &str) -> String {
    let mut h = Setup::new().start();
    h.engine.send(Command::SignIn {
        url: url.into(),
        token: token.into(),
        self_signed: false,
    });
    h.wait(|e| match e {
        Event::SignInFailed(reason) => Some(reason.clone()),
        _ => None,
    })
}

#[test]
fn sign_in_errors_explain_what_to_do() {
    let server = Server::start();
    assert_eq!(
        sign_in_error(&server.url.replace("http://", "https://"), TOKEN),
        "The server does not use HTTPS on this port. If that is expected, \
         enter the address with http:// in front."
    );
    assert_eq!(
        sign_in_error(&server.url, "Aapptoken"),
        "The server rejected this token. Use a client token, not an app token."
    );
    server.data(|d| d.redirect = Some("ftp://elsewhere".into()));
    assert_eq!(sign_in_error(&server.url, TOKEN), "The server redirects");
}

#[test]
fn oversized_http_answers_are_refused() {
    let server = Server::start();
    server.data(|d| d.padding = 17 * 1024 * 1024);
    let client = Client::new(&server.url, TOKEN, Duration::from_secs(10), Trust::System).unwrap();
    let error = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(client.messages(100, None))
        .unwrap_err();
    assert!(error.to_string().contains("larger than 16 MiB"), "{error}");
}

#[test]
fn oversized_stream_messages_are_refused() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    let mut huge = message(1, 5);
    huge["message"] = json!("x".repeat(5 * 1024 * 1024));
    server.push(Push::Text(huge.to_string()));
    let reason = h.wait(|e| match e {
        Event::State(ConnState::Offline { reason }) => Some(reason.clone()),
        Event::Added(_) => panic!("the message was accepted"),
        _ => None,
    });
    assert!(reason.to_lowercase().contains("too long"), "{reason}");
    h.online();
}

fn sign_in_https(h: &mut Harness, url: &str, self_signed: bool) -> Result<(), String> {
    h.engine.send(Command::SignIn {
        url: url.into(),
        token: TOKEN.into(),
        self_signed,
    });
    h.wait(|e| match e {
        Event::SignInFailed(reason) => Some(Err(reason.clone())),
        Event::State(ConnState::Online) => Some(Ok(())),
        _ => None,
    })
}

fn offline_reason(h: &mut Harness) -> String {
    h.wait(|e| match e {
        Event::State(ConnState::Offline { reason }) if !reason.contains("closed") => {
            Some(reason.clone())
        }
        Event::State(ConnState::Online) => panic!("the certificate was accepted"),
        _ => None,
    })
}

#[test]
fn self_signed_certificates_need_the_option() {
    let server = Server::start();
    let https = Https::start(&server, certificate());
    let mut h = Setup::new().start();
    let error = sign_in_https(&mut h, &https.url, false).unwrap_err();
    assert!(error.contains("Accept a self-signed certificate"), "{error}");
    assert_eq!(*h.secrets.token.lock().unwrap(), None);
    sign_in_https(&mut h, &https.url, true).unwrap();
    let saved = Settings::load(&h.dir.paths()).certificate.unwrap();
    assert_eq!(saved.len(), 64, "{saved}");
    // The websocket works too.
    server.post(message(1, 5));
    h.wait(|e| matches!(e, Event::Added(m) if m.id == 1).then_some(()));
}

#[test]
fn only_the_remembered_certificate_is_accepted() {
    let server = Server::start();
    let known = certificate();
    let https = Https::start(&server, known.clone());
    let mut h = Setup::new().start();
    sign_in_https(&mut h, &https.url, true).unwrap();

    // Also after a restart.
    let mut h = h.stop().start();
    h.online();

    https.show(certificate());
    let reason = offline_reason(&mut h);
    assert!(reason.contains("certificate has changed"), "{reason}");
    // Signing in again with the option does not replace it silently.
    let error = sign_in_https(&mut h, &https.url, true).unwrap_err();
    assert!(error.contains("certificate has changed"), "{error}");

    // The right certificate without its key.
    https.show(stolen(&known));
    let error = sign_in_https(&mut h, &https.url, true).unwrap_err();
    assert!(!error.contains("has changed"), "{error}");

    // Signing out forgets the certificate.
    h.engine.send(Command::SignOut);
    h.state(ConnState::SignedOut);
    assert_eq!(Settings::load(&h.dir.paths()).certificate, None);
    https.show(certificate());
    sign_in_https(&mut h, &https.url, true).unwrap();
}

#[test]
fn an_untrusted_certificate_later_does_not_suggest_the_option() {
    let server = Server::start();
    let https = Https::start(&server, certificate());
    let setup = Setup::signed_in(&server, Settings::default(), 0, 0);
    let settings = Settings {
        server_url: https.url.clone(),
        ..Settings::default()
    };
    settings.save(&setup.dir.paths()).unwrap();
    let mut h = setup.start();
    let reason = offline_reason(&mut h);
    assert!(reason.contains("intercepting"), "{reason}");
    assert!(!reason.contains("Accept"), "{reason}");
}

#[test]
fn large_messages_do_not_keep_the_client_offline() {
    let server = Server::start();
    // A full page is 18 MiB, half a page is 15 MiB.
    server.store((1..=60).map(|id| {
        let mut large = message(id, 5);
        large["message"] = "x".repeat(300 * 1024).into();
        large
    }));
    let mut h = Harness::sign_in(&server);
    assert_eq!(ids(&h.last_reset()), (11..=60).rev().collect::<Vec<_>>());
    h.engine.send(Command::LoadMore);
    let older = h.wait(|e| match e {
        Event::Appended { messages, .. } => Some(messages.clone()),
        _ => None,
    });
    assert_eq!(ids(&older), (1..=10).rev().collect::<Vec<_>>());
}

#[test]
fn the_list_does_not_grow_without_limit() {
    let server = Server::start();
    let mut h = Harness::sign_in(&server);
    for id in 1..=1001 {
        server.post(message(id, 0));
        // The fake server drops messages when too many of them wait.
        if id % 100 == 0 {
            h.wait(|e| matches!(e, Event::Added(view) if view.id == id).then_some(()));
        }
    }
    h.wait(|e| matches!(e, Event::Removed(1)).then_some(()));
    // The oldest one is still on the server and still unread.
    h.expect(Event::Appended {
        messages: Vec::new(),
        has_more: true,
    });
    h.expect(Event::Unread(1001));
    h.engine.send(Command::LoadMore);
    let older = h.wait(|e| match e {
        Event::Appended { messages, .. } if !messages.is_empty() => Some(messages.clone()),
        _ => None,
    });
    assert_eq!(ids(&older), [1]);
}
