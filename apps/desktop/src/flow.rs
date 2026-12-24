//! What happens when: showing, closing, quitting, and what the interface is told about it.
//!
//! This part only decides. It takes one [`Input`] after the other and names the [`Effect`]s, which
//! `shell` carries out. That way everything that can go wrong with the order of events (a click on a
//! notification while the window is being closed, a second thought while quitting) can be tested
//! without a screen.

use pr_types::api::{AppEvent, OutboxItem};
use std::collections::VecDeque;
use std::time::Duration;

/// The interface gets this long to save what is being typed.
const SAVING: Duration = Duration::from_millis(1500);
/// How long a program without window and tray icon waits for the tray to come back.
const UNSEEN: Duration = Duration::from_secs(20);
/// Requests for an interface that is still loading. The user cannot click faster than this.
const MOST_WAITING: usize = 16;

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// Show the window. `token` is the proof of the desktop that the user asked for it.
    Show { token: Option<String> },
    /// Show the window, and have the interface do this.
    ShowFor {
        event: AppEvent,
        token: Option<String>,
    },
    /// The page has begun to load again.
    PageLoading,
    /// The interface has asked for its data, so it hears what it is told.
    PageReady,
    /// The user wants to close the window.
    CloseRequested,
    /// The interface has saved, or closes the window itself.
    Saved,
    /// The interface cannot save, and asks the user whether to close nevertheless.
    Stay,
    /// Leave. Ask first if something would be left unsent, unless there is nobody to ask.
    Quit { ask: bool },
    /// What `app.prepare_quit` returned.
    Prepared {
        ticket: u64,
        unsent: Vec<OutboxItem>,
    },
    /// The answer of the user to [`Effect::Ask`].
    Answered { quit: bool },
    /// The tray icon has appeared or disappeared.
    Tray,
    /// The time of an [`Effect::After`] is over.
    Waited { ticket: u64 },
}

/// What [`Flow`] has to know at the moment of a decision.
#[derive(Debug, Clone, Copy)]
pub struct World {
    /// There is an icon the user can see and click.
    pub tray: bool,
    pub close_to_tray: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Create the window. It shows itself as soon as there is something to see.
    Open { token: Option<String> },
    /// Bring the window to the front.
    Raise { token: Option<String> },
    /// Destroy the window with everything that belongs to it, and give memory back.
    Drop,
    /// Hand this to the interface.
    Tell(AppEvent),
    /// Tell the interface that the window is about to close.
    AskToSave,
    /// Come back with [`Input::Waited`].
    After(Duration, u64),
    /// Send what is due and come back with [`Input::Prepared`].
    Prepare { ticket: u64, patient: bool },
    /// Show what is unsent and come back with [`Input::Answered`].
    Ask(Vec<OutboxItem>),
    /// Close the data and leave. Nothing after this is carried out.
    Stop,
}

#[derive(Debug, PartialEq, Eq)]
enum Page {
    None,
    Loading,
    Ready,
}

#[derive(Debug, PartialEq, Eq)]
enum Leaving {
    No,
    /// The window is closing, and it is not yet decided what follows.
    Closing,
    Saving {
        ask: bool,
    },
    /// The interface has a question for the user, who takes as long as they need. If the interface
    /// closes the window after that, it means what was asked for before: closing, or to `quit`.
    Held {
        quit: bool,
    },
    Preparing {
        ask: bool,
    },
    Asking,
    Stopping,
}

pub struct Flow {
    page: Page,
    leaving: Leaving,
    /// For the interface, once it listens.
    waiting: VecDeque<AppEvent>,
    /// Numbers the pending timers and calls, so that late ones can be told from current ones.
    tickets: u64,
    leaving_ticket: u64,
    unseen_ticket: u64,
}

impl Flow {
    pub fn new() -> Self {
        Self {
            page: Page::None,
            leaving: Leaving::No,
            waiting: VecDeque::new(),
            tickets: 0,
            leaving_ticket: 0,
            unseen_ticket: 0,
        }
    }

    /// The interface hears what it is told. Events of the engine before that are of no use to it,
    /// because it is going to ask for everything.
    pub fn listening(&self) -> bool {
        self.page == Page::Ready
    }

    pub fn handle(&mut self, input: Input, world: World) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.leaving == Leaving::Stopping {
            return out;
        }
        match input {
            Input::Show { token } => self.show(token, &mut out),
            Input::ShowFor { event, token } => {
                if self.waiting.len() == MOST_WAITING {
                    self.waiting.pop_front();
                }
                self.waiting.push_back(event);
                self.show(token, &mut out);
                self.tell(&mut out);
            }
            Input::PageLoading => {
                if self.page == Page::Ready {
                    self.page = Page::Loading;
                    // The question is gone with the page.
                    if matches!(self.leaving, Leaving::Held { .. }) {
                        self.leaving = Leaving::No;
                    }
                }
            }
            Input::PageReady => {
                if self.page == Page::Loading {
                    self.page = Page::Ready;
                    self.tell(&mut out);
                }
            }
            Input::CloseRequested => match (&self.leaving, &self.page) {
                (Leaving::No | Leaving::Held { .. }, Page::Ready) => {
                    self.leaving = Leaving::Closing;
                    self.ask_to_save(&mut out);
                }
                // Nothing can have been typed yet.
                (Leaving::No, Page::Loading) => self.closed(world, &mut out),
                _ => {}
            },
            Input::Saved => self.saved(world, &mut out),
            Input::Stay => self.stay(&mut out),
            Input::Quit { ask } => self.quit(ask, &mut out),
            Input::Prepared { ticket, unsent } => {
                if let Leaving::Preparing { ask } = self.leaving
                    && ticket == self.leaving_ticket
                {
                    if ask && !unsent.is_empty() {
                        self.leaving = Leaving::Asking;
                        out.push(Effect::Ask(unsent));
                    } else {
                        self.stop(&mut out);
                    }
                }
            }
            Input::Answered { quit } => {
                if self.leaving == Leaving::Asking {
                    if quit {
                        self.stop(&mut out);
                    } else {
                        self.leaving = Leaving::No;
                        self.check_seen(world, &mut out);
                    }
                }
            }
            Input::Tray => self.check_seen(world, &mut out),
            Input::Waited { ticket } => {
                if ticket == self.leaving_ticket {
                    if matches!(self.leaving, Leaving::Closing | Leaving::Saving { .. }) {
                        self.saved(world, &mut out);
                    }
                } else if ticket == self.unseen_ticket && self.page == Page::None && !world.tray {
                    self.show(None, &mut out);
                }
            }
        }
        out
    }

    fn show(&mut self, token: Option<String>, out: &mut Vec<Effect>) {
        // Whoever wants to see the window has changed their mind about closing it. What is asked for
        // while the question is on the screen is answered by the question.
        if matches!(
            self.leaving,
            Leaving::Closing | Leaving::Saving { ask: true } | Leaving::Preparing { ask: true }
        ) {
            self.leaving = Leaving::No;
        }
        if self.page == Page::None {
            self.page = Page::Loading;
            out.push(Effect::Open { token });
        } else {
            out.push(Effect::Raise { token });
        }
    }

    fn tell(&mut self, out: &mut Vec<Effect>) {
        if self.page == Page::Ready {
            out.extend(self.waiting.drain(..).map(Effect::Tell));
        }
    }

    fn next_ticket(&mut self) -> u64 {
        self.tickets += 1;
        self.tickets
    }

    fn ask_to_save(&mut self, out: &mut Vec<Effect>) {
        self.leaving_ticket = self.next_ticket();
        out.push(Effect::AskToSave);
        out.push(Effect::After(SAVING, self.leaving_ticket));
    }

    fn stay(&mut self, out: &mut Vec<Effect>) {
        let quit = match self.leaving {
            // The page that says so is gone by now, and with it the question.
            _ if self.page != Page::Ready => return,
            Leaving::Closing => false,
            Leaving::Saving { ask: true } | Leaving::Preparing { ask: true } => true,
            // Nobody waits for an answer when the session ends.
            _ => return,
        };
        self.leaving = Leaving::Held { quit };
        // Whoever quits from the tray may not see the window with the question.
        out.push(Effect::Raise { token: None });
    }

    fn saved(&mut self, world: World, out: &mut Vec<Effect>) {
        match self.leaving {
            // The page may close the window without being asked.
            Leaving::Closing | Leaving::Held { quit: false } => {
                self.leaving = Leaving::No;
                self.closed(world, out);
            }
            Leaving::No if self.page != Page::None => self.closed(world, out),
            Leaving::Saving { ask } => self.prepare(ask, out),
            Leaving::Held { quit: true } => self.prepare(true, out),
            _ => {}
        }
    }

    /// Everything is saved, and the window may go.
    fn closed(&mut self, world: World, out: &mut Vec<Effect>) {
        if world.close_to_tray && world.tray {
            self.page = Page::None;
            self.waiting.clear();
            out.push(Effect::Drop);
        } else {
            // The window stays until it is certain that the user wants to leave.
            self.prepare(true, out);
        }
    }

    fn quit(&mut self, ask: bool, out: &mut Vec<Effect>) {
        match &mut self.leaving {
            Leaving::No | Leaving::Held { .. } if self.page == Page::Ready => {
                self.leaving = Leaving::Saving { ask };
                self.ask_to_save(out);
            }
            Leaving::No | Leaving::Held { .. } => self.prepare(ask, out),
            // The interface is saving already.
            Leaving::Closing => self.leaving = Leaving::Saving { ask },
            Leaving::Saving { ask: before } => *before &= ask,
            // Whoever insists does not want to wait for the network either.
            Leaving::Preparing { ask: before } => {
                if *before && !ask {
                    self.prepare(false, out);
                }
            }
            Leaving::Asking => {
                if !ask {
                    self.stop(out);
                }
            }
            Leaving::Stopping => {}
        }
    }

    fn prepare(&mut self, ask: bool, out: &mut Vec<Effect>) {
        self.leaving = Leaving::Preparing { ask };
        self.leaving_ticket = self.next_ticket();
        out.push(Effect::Prepare {
            ticket: self.leaving_ticket,
            patient: ask,
        });
    }

    fn stop(&mut self, out: &mut Vec<Effect>) {
        self.leaving = Leaving::Stopping;
        out.push(Effect::Stop);
    }

    /// Nobody must be left with a program they cannot see. A tray that has just disappeared often
    /// comes back at once, when the panel restarts or the desktop is still starting.
    fn check_seen(&mut self, world: World, out: &mut Vec<Effect>) {
        self.unseen_ticket = self.next_ticket();
        if self.page == Page::None && !world.tray {
            out.push(Effect::After(UNSEEN, self.unseen_ticket));
        }
    }
}

#[cfg(test)]
mod tests;
