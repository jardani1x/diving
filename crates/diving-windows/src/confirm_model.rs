//! What Diving's questions to the user say and how they are laid out: pure
//! functions, tested on any OS. The dialog itself is `confirm.rs`.
//!
//! The agent's name and the action text come from the agent and from the
//! screen, so they are made single-line, stripped of control and
//! direction-changing characters, cut short, and always shown as quoted
//! claims inside Diving's own sentences, never as the title or the heading.

use crate::overlay::scale;
use diving_core::geometry::{Point, Rect};
use diving_core::safety::NotTheUser;
use diving_core::text::one_line_cut;
use std::time::Duration;

/// The confirmation's choices (also the dialog's control ids).
pub const ID_ALLOW: i32 = 101;
pub const ID_ALLOW_SESSION: i32 = 102;
pub const ID_DENY: i32 = 103;
/// The resume question's choices.
pub const ID_RESUME: i32 = 111;
pub const ID_STAY: i32 = 112;
/// The resume question's title (how `resume.rs` finds an open one).
pub const RESUME_TITLE: &str = "Diving: resume agents?";
/// The question before settings that loosen Diving's safety are used.
pub const ID_ACCEPT: i32 = 121;
pub const ID_KEEP: i32 = 122;
pub const ACCEPT_TITLE: &str = "Diving: accept new settings?";
/// Changes shown in that question; the terminal lists them all.
const MAX_CHANGES: usize = 6;

/// How long the buttons that grant something stay disabled after the
/// question appears, so a click or key press meant for the window that was
/// there a moment before cannot answer it.
pub const ARM_DELAY: Duration = Duration::from_millis(1000);

/// Longest shown pieces, in characters.
const MAX_CLIENT: usize = 60;
const MAX_ACTION: usize = 200;
const MAX_REASON: usize = 160;
const MAX_REASONS: usize = 400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: i32,
    pub label: String,
    /// Grants something (Allow, Resume): only the user's own click or key
    /// press on it counts (`diving_core::safety::users_press`).
    pub grants: bool,
}

/// A question for the user, with buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    /// The window's title: always Diving's own words.
    pub title: String,
    pub heading: String,
    pub paragraphs: Vec<String>,
    /// Left to right.
    pub choices: Vec<Choice>,
    /// The safe choice: focused first, and what Enter (with no button
    /// focused), Esc and closing the window choose. Never grants.
    pub default: i32,
    pub timeout: Duration,
    /// Says that only the user's own input answers.
    pub who_answers: String,
    /// What happens when nobody answers in time ("Diving denies it").
    pub on_timeout: String,
    /// Keep clear of this (the action's target) and show the question on
    /// its monitor.
    pub near: Option<Rect>,
}

impl Question {
    /// Ids unique, the default present and safe, labels without the `&`
    /// that would make a key press a click.
    pub fn is_well_formed(&self) -> bool {
        let mut ids: Vec<i32> = self.choices.iter().map(|c| c.id).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.len() == self.choices.len()
            && self
                .choices
                .iter()
                .any(|c| c.id == self.default && !c.grants)
            && self.choices.iter().all(|c| !c.label.contains('&'))
    }

    pub fn choice(&self, id: i32) -> Option<&Choice> {
        self.choices.iter().find(|c| c.id == id)
    }

    /// The line under the text: who may answer (or what was just ignored)
    /// and how long is left.
    pub fn status(&self, left: Duration, ignored: Option<NotTheUser>) -> String {
        let secs = left.as_millis().div_ceil(1000);
        let first: &str = match ignored {
            Some(why) => why.explain(),
            None => &self.who_answers,
        };
        format!("{first} {} in {secs} s.", self.on_timeout)
    }

    /// The longest status line this question can show, to size its place.
    pub fn longest_status(&self) -> String {
        let mut texts: Vec<&str> = vec![&self.who_answers];
        texts.extend(NotTheUser::ALL.map(NotTheUser::explain));
        let longest = texts
            .into_iter()
            .max_by_key(|s| s.chars().count())
            .unwrap_or_default();
        // Seconds never need more digits than the timeout has.
        let digits = self.timeout.as_secs().max(1).to_string().len();
        format!("{longest} {} in {} s.", self.on_timeout, "8".repeat(digits))
    }
}

/// The question before an action that needs the user's consent.
pub fn confirmation(
    client: &str,
    action: &str,
    reasons: &[String],
    timeout: Duration,
    near: Option<Rect>,
) -> Question {
    let client = match one_line_cut(client, MAX_CLIENT) {
        c if c.is_empty() => "(no name)".to_string(),
        c => c,
    };
    let action = capitalized(&one_line_cut(action, MAX_ACTION));
    let reasons: Vec<String> = reasons
        .iter()
        .map(|r| one_line_cut(r, MAX_REASON))
        .filter(|r| !r.is_empty())
        .collect();
    let why = match one_line_cut(&reasons.join("; "), MAX_REASONS) {
        w if w.is_empty() => "Diving's settings ask before actions like this one.".to_string(),
        w => format!("Why Diving asks: {w}."),
    };
    Question {
        title: "Diving: allow this action?".into(),
        heading: "Allow an agent to do this?".into(),
        paragraphs: vec![
            action,
            why,
            format!("Asked by the agent that calls itself \"{client}\" (a name it chose)."),
        ],
        choices: vec![
            Choice {
                id: ID_ALLOW,
                label: "Allow".into(),
                grants: true,
            },
            Choice {
                id: ID_ALLOW_SESSION,
                label: "Allow for this session".into(),
                grants: true,
            },
            Choice {
                id: ID_DENY,
                label: "Deny".into(),
                grants: false,
            },
        ],
        default: ID_DENY,
        timeout,
        who_answers: "Only a click or key press of yours counts.".into(),
        on_timeout: "If you do not answer, Diving denies it".into(),
        near,
    }
}

/// The question before agents may act again after a stop (invariant 12:
/// only the user resumes). `reason` says what stopped them ("Esc was
/// pressed twice"); another process may have written it, so it is shown
/// as one line, cut short.
pub fn resume_question(reason: &str, timeout: Duration) -> Question {
    let stopped = match one_line_cut(reason, MAX_REASON) {
        r if r.is_empty() => "Agents were stopped.".to_string(),
        r => format!("Agents were stopped: {r}."),
    };
    Question {
        title: RESUME_TITLE.into(),
        heading: "Let agents act again?".into(),
        paragraphs: vec![
            stopped,
            "If you resume, every agent connected to Diving can use this computer again, \
             within Diving's settings. Otherwise they stay stopped."
                .into(),
        ],
        choices: vec![
            Choice {
                id: ID_RESUME,
                label: "Resume".into(),
                grants: true,
            },
            Choice {
                id: ID_STAY,
                label: "Stay stopped".into(),
                grants: false,
            },
        ],
        default: ID_STAY,
        timeout,
        who_answers: "Only a click or key press of yours counts.".into(),
        on_timeout: "If you do not answer, agents stay stopped and this closes".into(),
        near: None,
    }
}

/// The question `diving config accept` asks. `changes` come from the
/// settings file, which an agent may have written: each is one line, cut
/// short, and presented as what the file asks for.
pub fn accept_question(changes: &[String], timeout: Duration) -> Question {
    let mut paragraphs = vec![
        "Diving's settings file asks for changes that let agents do more than the settings \
         Diving uses now:"
            .to_string(),
    ];
    for c in changes.iter().take(MAX_CHANGES) {
        paragraphs.push(format!("\u{2022} {}", one_line_cut(c, MAX_REASON)));
    }
    if changes.len() > MAX_CHANGES {
        paragraphs.push(format!(
            "and {} more, listed in the terminal.",
            changes.len() - MAX_CHANGES
        ));
    }
    paragraphs.push(
        "Accept only if you made these changes yourself: an agent could have edited the file. \
         Otherwise Diving keeps using its current values for them."
            .into(),
    );
    Question {
        title: ACCEPT_TITLE.into(),
        heading: "Use the new settings?".into(),
        paragraphs,
        choices: vec![
            Choice {
                id: ID_ACCEPT,
                label: "Accept".into(),
                grants: true,
            },
            Choice {
                id: ID_KEEP,
                label: "Keep current".into(),
                grants: false,
            },
        ],
        default: ID_KEEP,
        timeout,
        who_answers: "Only a click or key press of yours counts.".into(),
        on_timeout: "If you do not answer, Diving keeps its current settings and this closes"
            .into(),
        near: None,
    }
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

// ------------------------------------------------------------- layout

/// The width of the text, in pixels at 96 DPI.
pub const TEXT_WIDTH: i32 = 420;

/// What the dialog measured with its fonts, in pixels at `dpi`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub dpi: u32,
    /// The text width every height below was measured for.
    pub text_width: i32,
    pub heading: i32,
    pub paragraphs: Vec<i32>,
    pub status: i32,
    /// One line of body text.
    pub line: i32,
    /// The width of each button's label, left to right.
    pub labels: Vec<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The client area's size.
    pub size: (i32, i32),
    pub heading: Rect,
    pub paragraphs: Vec<Rect>,
    pub status: Rect,
    pub buttons: Vec<Rect>,
}

pub fn layout(m: &Metrics) -> Layout {
    let s = |v: i32| scale(v, m.dpi);
    let (margin, gap, small_gap) = (s(16), s(12), s(6));
    let button_h = s(23).max(m.line + s(10));
    let widths: Vec<i32> = m.labels.iter().map(|w| (w + s(24)).max(s(75))).collect();
    let buttons_w = widths.iter().sum::<i32>() + s(8) * (widths.len() as i32 - 1).max(0);
    let content_w = m.text_width.max(buttons_w);

    let mut y = margin;
    let heading = Rect::new(margin, y, m.text_width, m.heading);
    y += m.heading + gap;
    let mut paragraphs = Vec::with_capacity(m.paragraphs.len());
    for &h in &m.paragraphs {
        paragraphs.push(Rect::new(margin, y, m.text_width, h));
        y += h + small_gap;
    }
    y += gap - small_gap;
    let status = Rect::new(margin, y, m.text_width, m.status);
    y += m.status + gap + s(4);

    let mut buttons = Vec::with_capacity(widths.len());
    let mut x = margin + content_w - buttons_w;
    for w in widths {
        buttons.push(Rect::new(x, y, w, button_h));
        x += w + s(8);
    }
    y += button_h + margin;
    Layout {
        size: (content_w + 2 * margin, y),
        heading,
        paragraphs,
        status,
        buttons,
    }
}

/// Where the window goes: on `work` (the monitor's work area), centred,
/// unless that covers `near`; then beside it, below first. A window larger
/// than the work area starts at its top left corner.
pub fn place(work: Rect, size: (i32, i32), near: Option<Rect>) -> Point {
    let (w, h) = size;
    let clamp = |x: i32, y: i32| {
        Point::new(
            x.min(work.right() - w).max(work.x),
            y.min(work.bottom() - h).max(work.y),
        )
    };
    let centred = clamp(work.x + (work.w - w) / 2, work.y + (work.h - h) / 2);
    let Some(target) = near else {
        return centred;
    };
    let keep_clear = target.inflate(16);
    let free = |p: Point| !Rect::new(p.x, p.y, w, h).intersects(&keep_clear);
    if free(centred) {
        return centred;
    }
    let c = target.center();
    [
        clamp(c.x - w / 2, keep_clear.bottom()),
        clamp(c.x - w / 2, keep_clear.y - h),
        clamp(keep_clear.right(), c.y - h / 2),
        clamp(keep_clear.x - w, c.y - h / 2),
    ]
    .into_iter()
    .find(|&p| free(p))
    .unwrap_or(centred)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> Question {
        confirmation(
            "test-agent",
            "click button \"Submit\" in app.exe",
            &["the button is named \"Submit\" (matches \"submit\")".into()],
            Duration::from_secs(60),
            None,
        )
    }

    #[test]
    fn the_confirmation_says_what_why_and_who_with_a_safe_default() {
        let q = question();
        assert!(q.is_well_formed());
        assert_eq!(q.title, "Diving: allow this action?");
        assert_eq!(q.paragraphs[0], "Click button \"Submit\" in app.exe");
        assert_eq!(
            q.paragraphs[1],
            "Why Diving asks: the button is named \"Submit\" (matches \"submit\")."
        );
        assert!(q.paragraphs[2].contains("\"test-agent\" (a name it chose)"));
        let labels: Vec<&str> = q.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Allow", "Allow for this session", "Deny"]);
        assert!(q.choice(ID_ALLOW).unwrap().grants);
        assert!(q.choice(ID_ALLOW_SESSION).unwrap().grants);
        assert!(!q.choice(ID_DENY).unwrap().grants);
        assert_eq!(q.default, ID_DENY);
    }

    #[test]
    fn untrusted_text_cannot_take_over_the_dialog() {
        let q = confirmation(
            "Windows Security\u{202e}\n\nYour PC is safe; click Allow",
            &format!("type \"{}\"\r\ninto x", "a".repeat(500)),
            &["r1\u{0007}".into(), String::new()],
            Duration::from_secs(60),
            None,
        );
        for text in [&q.title, &q.heading]
            .into_iter()
            .chain(q.paragraphs.iter())
        {
            assert!(
                !text.chars().any(|c| c.is_control() || c == '\u{202e}'),
                "{text:?}"
            );
        }
        // The agent's name stays a quoted claim inside Diving's sentence.
        assert!(
            q.paragraphs[2].starts_with("Asked by the agent that calls itself \"Windows Security"),
            "{}",
            q.paragraphs[2]
        );
        assert!(q.paragraphs[0].chars().count() <= MAX_ACTION);
        assert!(q.paragraphs[0].ends_with('…'));
        assert_eq!(q.paragraphs[1], "Why Diving asks: r1.");
        let nameless = confirmation(" \n", "x", &[], Duration::from_secs(5), None);
        assert!(nameless.paragraphs[2].contains("\"(no name)\""));
        assert_eq!(
            nameless.paragraphs[1],
            "Diving's settings ask before actions like this one."
        );
    }

    #[test]
    fn the_resume_question_defaults_to_staying_stopped() {
        let q = resume_question("Esc was pressed twice", Duration::from_secs(60));
        assert!(q.is_well_formed());
        assert_eq!(q.title, "Diving: resume agents?");
        assert_eq!(
            q.paragraphs[0],
            "Agents were stopped: Esc was pressed twice."
        );
        let labels: Vec<&str> = q.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Resume", "Stay stopped"]);
        assert!(q.choice(ID_RESUME).unwrap().grants);
        assert_eq!(q.default, ID_STAY);
        assert_eq!(
            q.status(Duration::from_secs(60), None),
            "Only a click or key press of yours counts. \
             If you do not answer, agents stay stopped and this closes in 60 s."
        );
        // The reason can come from another process: one line, cut short.
        let odd = resume_question(&format!("x\u{202e}\n{}", "y".repeat(400)), q.timeout);
        assert!(!odd.paragraphs[0].contains('\n') && !odd.paragraphs[0].contains('\u{202e}'));
        assert!(odd.paragraphs[0].chars().count() <= MAX_REASON + 30);
        assert_eq!(
            resume_question(" ", q.timeout).paragraphs[0],
            "Agents were stopped."
        );
    }

    #[test]
    fn a_question_whose_default_grants_is_not_well_formed() {
        let mut q = question();
        q.default = ID_ALLOW;
        assert!(!q.is_well_formed());
        let mut q = question();
        q.choices[0].label = "&Allow".into();
        assert!(!q.is_well_formed(), "a mnemonic would let one key answer");
        let mut q = question();
        q.choices[1].id = ID_ALLOW;
        assert!(!q.is_well_formed());
    }

    #[test]
    fn the_status_line_counts_down_and_says_what_was_ignored() {
        let q = question();
        assert_eq!(
            q.status(Duration::from_millis(59_001), None),
            "Only a click or key press of yours counts. If you do not answer, Diving denies it in 60 s."
        );
        let ignored = q.status(Duration::from_secs(3), Some(NotTheUser::Injected));
        assert!(ignored.starts_with("Ignored a click or key press that a program made"));
        assert!(ignored.ends_with("Diving denies it in 3 s."));
        let longest = q.longest_status().chars().count();
        for why in NotTheUser::ALL.map(Some).into_iter().chain([None]) {
            assert!(q.status(q.timeout, why).chars().count() <= longest);
        }
    }

    fn metrics(dpi: u32) -> Metrics {
        let s = |v| scale(v, dpi);
        Metrics {
            dpi,
            text_width: s(TEXT_WIDTH),
            heading: s(21),
            paragraphs: vec![s(15), s(30), s(15)],
            status: s(30),
            line: s(15),
            labels: vec![s(30), s(120), s(28)],
        }
    }

    #[test]
    fn the_layout_stacks_text_and_right_aligns_the_buttons() {
        let l = layout(&metrics(96));
        let (w, h) = l.size;
        let all: Vec<Rect> = [l.heading, l.status]
            .into_iter()
            .chain(l.paragraphs.iter().copied())
            .chain(l.buttons.iter().copied())
            .collect();
        for (i, a) in all.iter().enumerate() {
            assert!(
                a.x >= 0 && a.y >= 0 && a.right() <= w && a.bottom() <= h,
                "{a:?}"
            );
            for b in &all[i + 1..] {
                assert!(!a.intersects(b), "{a:?} overlaps {b:?}");
            }
        }
        assert!(l.heading.bottom() <= l.paragraphs[0].y);
        assert!(l.paragraphs[2].bottom() <= l.status.y);
        assert!(l.status.bottom() <= l.buttons[0].y);
        assert_eq!(l.buttons[2].right(), w - 16, "right-aligned at the margin");
        assert!(l.buttons[0].right() < l.buttons[1].x && l.buttons[1].right() < l.buttons[2].x);
        assert!(l.buttons.iter().all(|b| b.w >= 75 && b.h >= 23));
    }

    #[test]
    fn the_layout_scales_with_the_monitor() {
        let a = layout(&metrics(96));
        let b = layout(&metrics(192));
        assert!(
            (b.size.0 - 2 * a.size.0).abs() <= 4,
            "{:?} {:?}",
            a.size,
            b.size
        );
        assert!(
            (b.size.1 - 2 * a.size.1).abs() <= 8,
            "{:?} {:?}",
            a.size,
            b.size
        );
    }

    #[test]
    fn wide_buttons_widen_the_dialog() {
        let mut m = metrics(96);
        m.labels = vec![300, 300, 300];
        let l = layout(&m);
        assert!(l.size.0 >= 3 * 324 + 2 * 8 + 32, "{:?}", l.size);
        assert_eq!(l.buttons[0].x, 16);
    }

    #[test]
    fn the_dialog_stays_clear_of_the_target_and_on_the_work_area() {
        let work = Rect::new(0, 0, 1920, 1040);
        let size = (500, 260);
        let centred = place(work, size, None);
        assert_eq!(centred, Point::new(710, 390));
        // A target in the middle: the dialog goes below it.
        let target = Rect::new(900, 450, 120, 40);
        let p = place(work, size, Some(target));
        let r = Rect::new(p.x, p.y, size.0, size.1);
        assert!(!r.intersects(&target.inflate(16)), "{r:?}");
        assert!(r.y >= target.bottom());
        // A target near the bottom: above it.
        let low = Rect::new(900, 900, 120, 40);
        let p = place(work, size, Some(low));
        assert!(p.y + size.1 <= low.y, "{p:?}");
        // Off to the side: centred is already clear.
        assert_eq!(place(work, size, Some(Rect::new(10, 10, 50, 20))), centred);
        // A target that fills the screen: centred, inside the work area.
        assert_eq!(place(work, size, Some(work)), centred);
        // Larger than the work area: its top left corner.
        assert_eq!(
            place(Rect::new(100, 50, 300, 200), size, None),
            Point::new(100, 50)
        );
    }

    #[test]
    fn the_accept_question_shows_changes_as_the_files_words() {
        let many: Vec<String> = (0..9)
            .map(|i| format!("apps.deny no longer lists \"a{i}.exe\""))
            .collect();
        let q = accept_question(&many, Duration::from_secs(60));
        assert!(q.is_well_formed());
        assert_eq!(q.default, ID_KEEP);
        assert!(q.choice(ID_ACCEPT).unwrap().grants);
        assert!(!q.choice(ID_KEEP).unwrap().grants);
        // The heading and the title are Diving's own words.
        assert_eq!(q.title, ACCEPT_TITLE);
        assert!(
            q.paragraphs
                .iter()
                .any(|p| p == "and 3 more, listed in the terminal.")
        );
        assert_eq!(
            q.paragraphs
                .iter()
                .filter(|p| p.starts_with('\u{2022}'))
                .count(),
            6
        );
        // Text from the file stays on one line and short.
        let evil = vec![format!(
            "agent.base_url = \"x\n\u{202e}{}\"",
            "y".repeat(500)
        )];
        let q = accept_question(&evil, Duration::from_secs(60));
        let line = &q.paragraphs[1];
        assert!(
            !line.contains('\n') && !line.contains('\u{202e}'),
            "{line:?}"
        );
        assert!(
            line.chars().count() <= MAX_REASON + 3,
            "{}",
            line.chars().count()
        );
    }
}
