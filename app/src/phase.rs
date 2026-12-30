//! When the panel shows, moves and hides. Pure: the window code reports what happens and carries
//! out the effects in their order.

use std::time::Duration;

/// How long the page has to report the height of new cards before the panel shows anyway.
const LAYOUT_TIMEOUT: Duration = Duration::from_millis(300);
/// How long the page takes to draw into the resized window.
const PAINT_DELAY: Duration = Duration::from_millis(50);
/// How long the last card may take to play its exit.
const EXIT_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Hidden,
    /// The web view runs, but the window waits for the height of the cards.
    Measuring,
    /// The window has its size and waits for the first picture.
    Painting,
    Visible,
    /// The last card plays its exit.
    Leaving,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// Whether the store has a card for the screen.
    Cards(bool),
    /// The page listens and has received the cards.
    PageReady,
    /// The height of the cards in logical pixels, 0 without any.
    Height(f64),
    /// The timer with this number has ended.
    Timer(u64),
    /// The user has asked for the panel and wants to use the keyboard.
    FocusWanted,
    /// Size, place or screens may have changed.
    LayoutChanged,
    DragStarted,
    DragEnded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Lets the page draw, or stops its animations and timers.
    Page(bool),
    /// Moves the window to where it belongs, with the present height.
    Place,
    Show,
    Hide,
    Focus,
    Timer(u64, Duration),
}

#[derive(Debug, Clone, Copy)]
pub struct Phases {
    phase: Phase,
    /// Counts the phases, so that a late timer does nothing.
    step: u64,
    page_ready: bool,
    focus_when_visible: bool,
    dragging: bool,
    height: f64,
}

impl Default for Phases {
    fn default() -> Self {
        Self {
            phase: Phase::Hidden,
            step: 0,
            page_ready: false,
            focus_when_visible: false,
            dragging: false,
            height: 1.0,
        }
    }
}

impl Phases {
    pub fn height(&self) -> f64 {
        self.height
    }

    pub fn can_drag(&self) -> bool {
        self.phase == Phase::Visible
    }

    #[must_use]
    pub fn on(&mut self, event: Event) -> Vec<Effect> {
        use Effect::{Focus, Page};
        let mut effects = Vec::new();
        match (event, self.phase) {
            (Event::Cards(true), Phase::Hidden) => {
                effects.push(Page(true));
                self.enter(Phase::Measuring, &mut effects);
            }
            (Event::Cards(true), Phase::Leaving) => self.enter(Phase::Visible, &mut effects),
            (Event::Cards(false), Phase::Visible) => self.enter(Phase::Leaving, &mut effects),
            (Event::Cards(false), Phase::Measuring | Phase::Painting) => self.hide(&mut effects),
            (Event::Cards(_), _) => {}

            (Event::PageReady, phase) => {
                self.page_ready = true;
                if phase == Phase::Measuring {
                    self.enter(Phase::Measuring, &mut effects);
                }
            }

            // Without cards the window keeps its size until it is hidden.
            (Event::Height(height), Phase::Leaving) if height <= 0.0 => self.hide(&mut effects),
            (Event::Height(height), _) if height <= 0.0 => {}
            (Event::Height(height), phase) => {
                self.height = height;
                self.place(&mut effects);
                if phase == Phase::Measuring {
                    self.enter(Phase::Painting, &mut effects);
                }
            }

            (Event::Timer(step), _) if step != self.step => {}
            // An empty window is of no use, so an unfinished page keeps the panel waiting.
            (Event::Timer(_), Phase::Measuring) if self.page_ready => {
                self.place(&mut effects);
                self.enter(Phase::Painting, &mut effects);
            }
            (Event::Timer(_), Phase::Painting) => {
                self.place(&mut effects);
                effects.push(Effect::Show);
                self.enter(Phase::Visible, &mut effects);
                if std::mem::take(&mut self.focus_when_visible) {
                    effects.push(Focus);
                }
            }
            (Event::Timer(_), Phase::Leaving) => self.hide(&mut effects),
            (Event::Timer(_), _) => {}

            (Event::FocusWanted, Phase::Visible | Phase::Leaving) => effects.push(Focus),
            (Event::FocusWanted, _) => self.focus_when_visible = true,

            (Event::LayoutChanged, _) => self.place(&mut effects),
            (Event::DragStarted, _) => self.dragging = true,
            (Event::DragEnded, _) => {
                self.dragging = false;
                self.place(&mut effects);
            }
        }
        effects
    }

    /// During a drag the window belongs to the mouse. The end of the drag makes up for it.
    fn place(&self, effects: &mut Vec<Effect>) {
        if !self.dragging {
            effects.push(Effect::Place);
        }
    }

    fn hide(&mut self, effects: &mut Vec<Effect>) {
        self.focus_when_visible = false;
        effects.extend([Effect::Hide, Effect::Page(false)]);
        self.enter(Phase::Hidden, effects);
    }

    fn enter(&mut self, phase: Phase, effects: &mut Vec<Effect>) {
        self.phase = phase;
        self.step += 1;
        let wait = match phase {
            Phase::Measuring => LAYOUT_TIMEOUT,
            Phase::Painting => PAINT_DELAY,
            Phase::Leaving => EXIT_TIMEOUT,
            Phase::Hidden | Phase::Visible => return,
        };
        effects.push(Effect::Timer(self.step, wait));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Effect::{Focus, Hide, Page, Place, Show};

    /// Ends the timer that is now running.
    fn end_timer(phases: &mut Phases) -> Vec<Effect> {
        phases.on(Event::Timer(phases.step))
    }

    fn visible() -> Phases {
        let mut phases = Phases::default();
        let _ = phases.on(Event::PageReady);
        let _ = phases.on(Event::Cards(true));
        let _ = phases.on(Event::Height(100.0));
        assert_eq!(end_timer(&mut phases), [Place, Show]);
        phases
    }

    #[test]
    fn shows_only_after_the_page_has_its_size() {
        let mut phases = Phases::default();
        assert_eq!(
            phases.on(Event::Cards(true)),
            [Page(true), Effect::Timer(1, LAYOUT_TIMEOUT)]
        );
        // The page still loads, so it takes as long as it takes.
        assert_eq!(end_timer(&mut phases), []);
        assert_eq!(
            phases.on(Event::PageReady),
            [Effect::Timer(2, LAYOUT_TIMEOUT)]
        );
        assert_eq!(
            phases.on(Event::Height(80.0)),
            [Place, Effect::Timer(3, PAINT_DELAY)]
        );
        assert_eq!(phases.height(), 80.0);
        assert!(!phases.can_drag());
        assert_eq!(phases.on(Event::Timer(2)), [], "a late timer");
        assert_eq!(end_timer(&mut phases), [Place, Show]);
        assert!(phases.can_drag());
    }

    #[test]
    fn shows_without_a_report_when_the_height_is_the_same_as_before() {
        let mut phases = visible();
        let _ = phases.on(Event::Cards(false));
        assert_eq!(phases.on(Event::Height(0.0)), [Hide, Page(false)]);
        let _ = phases.on(Event::Cards(true));
        assert_eq!(end_timer(&mut phases)[0], Place);
        assert_eq!(end_timer(&mut phases), [Place, Show]);
        assert_eq!(phases.height(), 100.0);
    }

    #[test]
    fn hides_after_the_exit_of_the_last_card() {
        let mut phases = visible();
        assert_eq!(phases.on(Event::Height(0.0)), [], "cards are still there");
        let wait = phases.on(Event::Cards(false));
        assert_eq!(wait, [Effect::Timer(phases.step, EXIT_TIMEOUT)]);
        // A page that does not answer does not keep the window open.
        assert_eq!(end_timer(&mut phases), [Hide, Page(false)]);
    }

    #[test]
    fn a_new_card_while_the_last_one_leaves_keeps_the_window() {
        let mut phases = visible();
        let _ = phases.on(Event::Cards(false));
        let exit = phases.step;
        // The height of the new card can come before or after the store reports the card.
        assert_eq!(phases.on(Event::Height(180.0)), [Place]);
        assert_eq!(phases.on(Event::Cards(true)), []);
        assert_eq!(phases.on(Event::Height(90.0)), [Place]);
        assert_eq!(phases.on(Event::Timer(exit)), []);
        assert_eq!(phases.on(Event::Height(0.0)), []);
        assert!(phases.can_drag());
    }

    #[test]
    fn hides_at_once_when_the_card_goes_before_the_panel_is_visible() {
        let mut phases = Phases::default();
        let _ = phases.on(Event::PageReady);
        let _ = phases.on(Event::Cards(true));
        let _ = phases.on(Event::FocusWanted);
        assert_eq!(phases.on(Event::Cards(false)), [Hide, Page(false)]);
        // The wish for the focus is over too.
        let _ = phases.on(Event::Cards(true));
        let _ = phases.on(Event::Height(50.0));
        assert_eq!(end_timer(&mut phases), [Place, Show]);
    }

    #[test]
    fn a_height_change_during_a_drag_waits_for_the_drop() {
        let mut phases = visible();
        let _ = phases.on(Event::DragStarted);
        assert_eq!(phases.on(Event::Height(200.0)), []);
        assert_eq!(phases.on(Event::LayoutChanged), []);
        assert_eq!(phases.on(Event::DragEnded), [Place]);
        assert_eq!(phases.height(), 200.0);
    }

    #[test]
    fn the_panel_can_hide_and_show_during_a_drag() {
        let mut phases = visible();
        let _ = phases.on(Event::DragStarted);
        let _ = phases.on(Event::Cards(false));
        assert_eq!(end_timer(&mut phases), [Hide, Page(false)]);
        let _ = phases.on(Event::Cards(true));
        let _ = phases.on(Event::Height(70.0));
        assert_eq!(end_timer(&mut phases), [Show]);
        assert_eq!(phases.on(Event::DragEnded), [Place]);
    }

    #[test]
    fn takes_the_focus_once_and_only_when_asked() {
        let mut phases = Phases::default();
        let _ = phases.on(Event::PageReady);
        assert_eq!(phases.on(Event::FocusWanted), []);
        let _ = phases.on(Event::Cards(true));
        let _ = phases.on(Event::Height(50.0));
        assert_eq!(end_timer(&mut phases), [Place, Show, Focus]);
        assert_eq!(phases.on(Event::FocusWanted), [Focus]);
        let _ = phases.on(Event::Cards(false));
        let _ = phases.on(Event::Height(0.0));
        let _ = phases.on(Event::Cards(true));
        let _ = phases.on(Event::Height(60.0));
        assert_eq!(end_timer(&mut phases), [Place, Show]);
    }
}
