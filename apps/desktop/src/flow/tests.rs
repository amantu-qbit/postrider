use super::*;
use pr_types::ThreadId;
use pr_types::api::OutboxState;

const TRAY: World = World {
    tray: true,
    close_to_tray: true,
};
const NO_TRAY: World = World {
    tray: false,
    close_to_tray: true,
};
const UNWANTED: World = World {
    tray: true,
    close_to_tray: false,
};

fn open_thread(n: i64) -> AppEvent {
    AppEvent::OpenThread {
        thread_id: ThreadId(n),
    }
}

fn unsent() -> Vec<OutboxItem> {
    vec![OutboxItem {
        id: pr_types::OutboxId(1),
        account_id: pr_types::AccountId(1),
        thread_id: ThreadId(1),
        to: Vec::new(),
        subject: "s".into(),
        state: OutboxState::Waiting,
        send_at: 0,
        attempts: 1,
        error: None,
        rejected: Vec::new(),
    }]
}

fn show() -> Input {
    Input::Show { token: None }
}

/// With an interface that is there and listens.
fn running() -> Flow {
    let mut f = Flow::new();
    assert_eq!(f.handle(show(), TRAY), [Effect::Open { token: None }]);
    assert_eq!(f.handle(Input::PageReady, TRAY), []);
    f
}

/// The ticket of the only timer or call among the effects.
fn ticket(effects: &[Effect]) -> u64 {
    let mut found = effects.iter().filter_map(|e| match e {
        Effect::After(_, t) | Effect::Prepare { ticket: t, .. } => Some(*t),
        _ => None,
    });
    let t = found.next().expect("something to wait for");
    assert_eq!(found.next(), None);
    t
}

#[test]
fn a_click_on_a_notification_reaches_an_interface_that_is_not_there_yet() {
    let mut f = Flow::new();
    let e = f.handle(
        Input::ShowFor {
            event: open_thread(1),
            token: Some("t".into()),
        },
        TRAY,
    );
    assert_eq!(
        e,
        [Effect::Open {
            token: Some("t".into())
        }]
    );
    let e = f.handle(
        Input::ShowFor {
            event: open_thread(2),
            token: None,
        },
        TRAY,
    );
    assert_eq!(
        e,
        [Effect::Raise { token: None }],
        "one window, however often one clicks"
    );
    assert!(!f.listening());
    assert_eq!(
        f.handle(Input::PageReady, TRAY),
        [Effect::Tell(open_thread(1)), Effect::Tell(open_thread(2))]
    );
    assert_eq!(f.handle(Input::PageReady, TRAY), [], "only once");
}

#[test]
fn a_click_while_the_page_loads_again_waits_for_it() {
    let mut f = running();
    f.handle(Input::PageLoading, TRAY);
    assert_eq!(
        f.handle(
            Input::ShowFor {
                event: open_thread(1),
                token: None
            },
            TRAY
        ),
        [Effect::Raise { token: None }]
    );
    assert_eq!(
        f.handle(Input::PageReady, TRAY),
        [Effect::Tell(open_thread(1))]
    );
    assert_eq!(
        f.handle(
            Input::ShowFor {
                event: open_thread(2),
                token: None
            },
            TRAY
        ),
        [Effect::Raise { token: None }, Effect::Tell(open_thread(2))]
    );
}

#[test]
fn endless_requests_do_not_pile_up() {
    let mut f = Flow::new();
    for n in 0..100 {
        f.handle(
            Input::ShowFor {
                event: open_thread(n),
                token: None,
            },
            TRAY,
        );
    }
    let told = f.handle(Input::PageReady, TRAY);
    assert_eq!(told.len(), MOST_WAITING);
    assert_eq!(
        told.last(),
        Some(&Effect::Tell(open_thread(99))),
        "the last wish counts most"
    );
}

#[test]
fn closing_saves_first_and_then_goes_to_the_tray() {
    let mut f = running();
    let e = f.handle(Input::CloseRequested, TRAY);
    assert_eq!(e[0], Effect::AskToSave);
    let t = ticket(&e);
    assert_eq!(
        f.handle(Input::CloseRequested, TRAY),
        [],
        "impatience changes nothing"
    );
    assert_eq!(f.handle(Input::Saved, TRAY), [Effect::Drop]);
    assert_eq!(
        f.handle(Input::Waited { ticket: t }, TRAY),
        [],
        "the timer comes too late"
    );
    assert_eq!(f.handle(show(), TRAY), [Effect::Open { token: None }]);
    assert_eq!(
        f.handle(Input::Waited { ticket: t }, TRAY),
        [],
        "and does not close the next window"
    );
}

#[test]
fn an_interface_that_hangs_is_closed_anyway() {
    let mut f = running();
    let t = ticket(&f.handle(Input::CloseRequested, TRAY));
    assert_eq!(f.handle(Input::Waited { ticket: t }, TRAY), [Effect::Drop]);
}

#[test]
fn a_window_that_has_not_loaded_closes_at_once() {
    let mut f = Flow::new();
    f.handle(
        Input::ShowFor {
            event: open_thread(1),
            token: None,
        },
        TRAY,
    );
    assert_eq!(f.handle(Input::CloseRequested, TRAY), [Effect::Drop]);
    f.handle(show(), TRAY);
    assert_eq!(
        f.handle(Input::PageReady, TRAY),
        [],
        "a request from before the window was closed is over"
    );
}

#[test]
fn without_a_tray_or_against_the_wish_of_the_user_closing_quits() {
    for world in [NO_TRAY, UNWANTED] {
        let mut f = running();
        f.handle(Input::CloseRequested, world);
        let e = f.handle(Input::Saved, world);
        assert!(
            !e.contains(&Effect::Drop),
            "the window stays until it is decided"
        );
        let t = ticket(&e);
        assert_eq!(
            f.handle(
                Input::Prepared {
                    ticket: t,
                    unsent: Vec::new()
                },
                world
            ),
            [Effect::Stop]
        );
    }
}

#[test]
fn unsent_mail_is_shown_and_the_user_can_stay() {
    let mut f = running();
    f.handle(Input::CloseRequested, NO_TRAY);
    let t = ticket(&f.handle(Input::Saved, NO_TRAY));
    assert_eq!(
        f.handle(
            Input::Prepared {
                ticket: t,
                unsent: unsent()
            },
            NO_TRAY
        ),
        [Effect::Ask(unsent())]
    );
    assert_eq!(
        f.handle(Input::CloseRequested, NO_TRAY),
        [],
        "the question is on the screen"
    );
    assert_eq!(f.handle(Input::Answered { quit: false }, NO_TRAY), []);
    assert!(f.listening(), "the interface was never away");
    // And the next time everything works as the first time.
    f.handle(Input::CloseRequested, NO_TRAY);
    let t = ticket(&f.handle(Input::Saved, NO_TRAY));
    f.handle(
        Input::Prepared {
            ticket: t,
            unsent: unsent(),
        },
        NO_TRAY,
    );
    assert_eq!(
        f.handle(Input::Answered { quit: true }, NO_TRAY),
        [Effect::Stop]
    );
}

#[test]
fn quitting_from_the_tray_saves_what_is_being_typed() {
    let mut f = running();
    let e = f.handle(Input::Quit { ask: true }, TRAY);
    assert_eq!(e[0], Effect::AskToSave);
    let e = f.handle(Input::Saved, TRAY);
    assert_eq!(
        e,
        [Effect::Prepare {
            ticket: ticket(&e),
            patient: true
        }]
    );
}

#[test]
fn a_question_of_the_interface_has_all_the_time_in_the_world() {
    let raised = [Effect::Raise { token: None }];
    let mut f = running();
    let t = ticket(&f.handle(Input::CloseRequested, TRAY));
    assert_eq!(f.handle(Input::Stay, TRAY), raised);
    assert_eq!(f.handle(Input::Waited { ticket: t }, TRAY), []);
    assert_eq!(f.handle(Input::Stay, TRAY), [], "once is enough");
    assert_eq!(f.handle(Input::Saved, TRAY), [Effect::Drop]);

    // Nobody answers, and the user tries again. The interface has to speak up again as well.
    let mut f = running();
    f.handle(Input::CloseRequested, TRAY);
    f.handle(Input::Stay, TRAY);
    let e = f.handle(Input::CloseRequested, TRAY);
    assert_eq!(e[0], Effect::AskToSave);
    assert_eq!(
        f.handle(Input::Waited { ticket: ticket(&e) }, TRAY),
        [Effect::Drop]
    );
}

#[test]
fn the_answer_means_what_was_asked_for_last() {
    let quit = || Input::Quit { ask: true };
    for (wishes, quits) in [
        (vec![Input::CloseRequested], false),
        (vec![quit()], true),
        (vec![quit(), Input::CloseRequested], false),
        (vec![Input::CloseRequested, quit()], true),
        // Looking at the window is no answer.
        (vec![quit(), show()], true),
    ] {
        let mut f = running();
        for wish in wishes.clone() {
            f.handle(wish, TRAY);
            f.handle(Input::Stay, TRAY);
        }
        let e = f.handle(Input::Saved, TRAY);
        assert_eq!(e == [Effect::Drop], !quits, "{wishes:?} {e:?}");
        assert_eq!(
            matches!(e[..], [Effect::Prepare { patient: true, .. }]),
            quits,
            "{wishes:?} {e:?}"
        );
    }
}

#[test]
fn a_question_that_comes_late_still_stops_the_quit() {
    let mut f = running();
    let t = ticket(&f.handle(Input::Quit { ask: true }, TRAY));
    let t = ticket(&f.handle(Input::Waited { ticket: t }, TRAY));
    assert_eq!(f.handle(Input::Stay, TRAY), [Effect::Raise { token: None }]);
    assert_eq!(
        f.handle(
            Input::Prepared {
                ticket: t,
                unsent: Vec::new()
            },
            TRAY
        ),
        []
    );
}

#[test]
fn a_question_without_a_page_is_no_question() {
    // The window has just been closed.
    let mut f = running();
    f.handle(Input::CloseRequested, TRAY);
    f.handle(Input::Saved, TRAY);
    assert_eq!(f.handle(Input::Stay, TRAY), []);
    // And now the user quits.
    let t = ticket(&f.handle(Input::Quit { ask: true }, TRAY));
    assert_eq!(f.handle(Input::Stay, TRAY), []);
    let done = Input::Prepared {
        ticket: t,
        unsent: Vec::new(),
    };
    assert_eq!(f.handle(done, TRAY), [Effect::Stop]);
    // The page has crashed with the question, so what it says later is a wish of its own.
    let mut f = running();
    f.handle(Input::Quit { ask: true }, TRAY);
    f.handle(Input::Stay, TRAY);
    f.handle(Input::PageLoading, TRAY);
    f.handle(Input::PageReady, TRAY);
    assert_eq!(f.handle(Input::Saved, TRAY), [Effect::Drop]);
    // And nobody has to wait for it.
    let mut f = running();
    f.handle(Input::CloseRequested, TRAY);
    f.handle(Input::Stay, TRAY);
    f.handle(Input::PageLoading, TRAY);
    assert_eq!(f.handle(Input::CloseRequested, TRAY), [Effect::Drop]);
}

#[test]
fn quitting_without_a_window_goes_straight_on() {
    let mut f = Flow::new();
    let e = f.handle(Input::Quit { ask: true }, TRAY);
    assert_eq!(
        e,
        [Effect::Prepare {
            ticket: ticket(&e),
            patient: true
        }]
    );
    f.handle(
        Input::Prepared {
            ticket: ticket(&e),
            unsent: unsent(),
        },
        TRAY,
    );
    assert_eq!(
        f.handle(Input::Answered { quit: false }, TRAY),
        [],
        "the icon is still there"
    );
}

#[test]
fn staying_without_window_and_icon_brings_the_window_back() {
    let mut f = Flow::new();
    let t = ticket(&f.handle(Input::Quit { ask: true }, TRAY));
    f.handle(
        Input::Prepared {
            ticket: t,
            unsent: unsent(),
        },
        NO_TRAY,
    );
    let t = ticket(&f.handle(Input::Answered { quit: false }, NO_TRAY));
    assert_eq!(
        f.handle(Input::Waited { ticket: t }, NO_TRAY),
        [Effect::Open { token: None }]
    );
}

#[test]
fn the_end_of_the_session_asks_nothing() {
    // At every stage of a quit that would have asked.
    let mut f = Flow::new();
    let t = ticket(&f.handle(Input::Quit { ask: false }, NO_TRAY));
    assert_eq!(
        f.handle(
            Input::Prepared {
                ticket: t,
                unsent: unsent()
            },
            NO_TRAY
        ),
        [Effect::Stop]
    );

    let mut f = running();
    f.handle(Input::CloseRequested, NO_TRAY);
    assert_eq!(
        f.handle(Input::Quit { ask: false }, NO_TRAY),
        [],
        "the interface is saving already"
    );
    let e = f.handle(Input::Saved, NO_TRAY);
    assert_eq!(
        e,
        [Effect::Prepare {
            ticket: ticket(&e),
            patient: false
        }]
    );

    // The interface may not hold it up, whether it speaks before or after.
    let mut f = running();
    f.handle(Input::CloseRequested, TRAY);
    f.handle(Input::Stay, TRAY);
    let t = ticket(&f.handle(Input::Quit { ask: false }, TRAY));
    assert_eq!(f.handle(Input::Stay, TRAY), []);
    let e = f.handle(Input::Waited { ticket: t }, TRAY);
    assert_eq!(
        e,
        [Effect::Prepare {
            ticket: ticket(&e),
            patient: false
        }]
    );

    let mut f = Flow::new();
    let old = ticket(&f.handle(Input::Quit { ask: true }, TRAY));
    let new = ticket(&f.handle(Input::Quit { ask: false }, TRAY));
    assert_eq!(
        f.handle(
            Input::Prepared {
                ticket: old,
                unsent: unsent()
            },
            TRAY
        ),
        []
    );
    assert_eq!(
        f.handle(
            Input::Prepared {
                ticket: new,
                unsent: unsent()
            },
            TRAY
        ),
        [Effect::Stop]
    );

    let mut f = Flow::new();
    let t = ticket(&f.handle(Input::Quit { ask: true }, TRAY));
    f.handle(
        Input::Prepared {
            ticket: t,
            unsent: unsent(),
        },
        TRAY,
    );
    assert_eq!(
        f.handle(Input::Quit { ask: false }, TRAY),
        [Effect::Stop],
        "also while the question is open"
    );
}

#[test]
fn a_change_of_mind_ends_the_quit() {
    let mut f = running();
    f.handle(Input::CloseRequested, NO_TRAY);
    let t = ticket(&f.handle(Input::Saved, NO_TRAY));
    assert_eq!(f.handle(show(), NO_TRAY), [Effect::Raise { token: None }]);
    assert_eq!(
        f.handle(
            Input::Prepared {
                ticket: t,
                unsent: Vec::new()
            },
            NO_TRAY
        ),
        [],
        "somebody wants the program"
    );
    assert!(f.listening());
}

#[test]
fn the_system_does_not_change_its_mind() {
    let mut f = running();
    f.handle(Input::Quit { ask: false }, TRAY);
    assert_eq!(f.handle(show(), TRAY), [Effect::Raise { token: None }]);
    let t = ticket(&f.handle(Input::Saved, TRAY));
    f.handle(
        Input::ShowFor {
            event: open_thread(1),
            token: None,
        },
        TRAY,
    );
    assert_eq!(
        f.handle(
            Input::Prepared {
                ticket: t,
                unsent: unsent()
            },
            TRAY
        ),
        [Effect::Stop]
    );
    assert_eq!(f.handle(show(), TRAY), [], "too late");
}

#[test]
fn nobody_is_left_with_a_program_they_cannot_see() {
    // Started at login on a desktop without a tray, or before it was there.
    let mut f = Flow::new();
    let t = ticket(&f.handle(Input::Tray, NO_TRAY));
    assert_eq!(
        f.handle(Input::Waited { ticket: t }, NO_TRAY),
        [Effect::Open { token: None }]
    );

    let mut f = Flow::new();
    let t = ticket(&f.handle(Input::Tray, NO_TRAY));
    assert_eq!(f.handle(Input::Tray, TRAY), []);
    assert_eq!(
        f.handle(Input::Waited { ticket: t }, TRAY),
        [],
        "it came late"
    );
    // The panel crashes and comes back, twice.
    let first = ticket(&f.handle(Input::Tray, NO_TRAY));
    f.handle(Input::Tray, TRAY);
    let second = ticket(&f.handle(Input::Tray, NO_TRAY));
    assert_eq!(f.handle(Input::Waited { ticket: first }, NO_TRAY), []);
    assert_eq!(
        f.handle(Input::Waited { ticket: second }, NO_TRAY),
        [Effect::Open { token: None }]
    );
    // With a window on the screen the tray does not matter.
    assert_eq!(f.handle(Input::Tray, NO_TRAY), []);
}

#[test]
fn the_page_may_close_the_window_itself() {
    let mut f = running();
    assert_eq!(f.handle(Input::Saved, TRAY), [Effect::Drop]);
    assert_eq!(
        f.handle(Input::Saved, TRAY),
        [],
        "there is no window any more"
    );
}

/// Whatever comes in whatever order: at most one window, nothing after the end, and a decision to
/// quit always arrives.
#[test]
fn no_order_of_events_leads_to_a_dead_end() {
    use rand::{RngExt as _, SeedableRng as _, rngs::StdRng};
    for seed in 0..3000 {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut f = Flow::new();
        let mut windows = 0i32;
        let mut stopped = false;
        let mut open_tickets: Vec<Input> = Vec::new();
        let mut step = |f: &mut Flow, input: Input, world: World, tickets: &mut Vec<Input>| {
            for e in f.handle(input, world) {
                assert!(!stopped, "seed {seed}: something after the end");
                match e {
                    Effect::Open { .. } => windows += 1,
                    Effect::Drop => windows -= 1,
                    Effect::Raise { .. } | Effect::Tell(_) | Effect::AskToSave => {
                        assert_eq!(windows, 1, "seed {seed}")
                    }
                    Effect::After(_, ticket) => tickets.push(Input::Waited { ticket }),
                    Effect::Prepare { ticket, .. } => {
                        let unsent = if ticket % 2 == 0 {
                            unsent()
                        } else {
                            Vec::new()
                        };
                        tickets.push(Input::Prepared { ticket, unsent });
                    }
                    Effect::Ask(_) => tickets.push(Input::Answered { quit: true }),
                    Effect::Stop => stopped = true,
                }
                assert!((0..=1).contains(&windows), "seed {seed}");
            }
            stopped
        };
        for _ in 0..40 {
            let world = World {
                tray: rng.random(),
                close_to_tray: rng.random(),
            };
            let input = match rng.random_range(0..11) {
                0 => show(),
                1 => Input::ShowFor {
                    event: open_thread(1),
                    token: None,
                },
                2 => Input::PageLoading,
                3 => Input::PageReady,
                4 => Input::CloseRequested,
                5 => Input::Saved,
                6 => Input::Quit { ask: rng.random() },
                7 => Input::Tray,
                8 => Input::Stay,
                _ if open_tickets.is_empty() => continue,
                _ => open_tickets.swap_remove(rng.random_range(0..open_tickets.len())),
            };
            step(&mut f, input, world, &mut open_tickets);
        }
        // From here on nobody interferes any more, and the session ends.
        let mut end = step(
            &mut f,
            Input::Quit { ask: false },
            NO_TRAY,
            &mut open_tickets,
        );
        while let Some(next) = open_tickets.pop() {
            end = step(&mut f, next, NO_TRAY, &mut open_tickets);
        }
        assert!(end, "seed {seed}: still running");
    }
}
