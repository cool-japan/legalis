//! Which elements of a stream belong together.
//!
//! Time is the time of the elements, never that of the machine: the stream
//! is as late as its latest element. All instants are nanoseconds since 1970
//! in 128 bits, so no window size overflows.

use super::TimeWindow;
use crate::{LodError, LodResult};
use chrono::{DateTime, SecondsFormat, Utc};

const SECOND: i128 = 1_000_000_000;

/// The stretch of time an answer is about.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Window {
    /// `start/end` in the notation of ISO 8601.
    pub id: String,
    /// The first instant of the window.
    pub start: DateTime<Utc>,
    /// Of a tumbling window the first instant after it; of a sliding or a
    /// session window the last instant in it.
    pub end: DateTime<Utc>,
}

pub(super) fn instant(time: &DateTime<Utc>) -> i128 {
    i128::from(time.timestamp()) * SECOND + i128::from(time.timestamp_subsec_nanos())
}

/// The nearest time that can be represented.
fn time(instant: i128) -> DateTime<Utc> {
    let nanos = u32::try_from(instant.rem_euclid(SECOND)).unwrap_or(0);
    i64::try_from(instant.div_euclid(SECOND))
        .ok()
        .and_then(|seconds| DateTime::from_timestamp(seconds, nanos))
        .unwrap_or(if instant < 0 {
            DateTime::<Utc>::MIN_UTC
        } else {
            DateTime::<Utc>::MAX_UTC
        })
}

/// Where an element belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// In a window that is over.
    Late,
    /// In the window that is open.
    Open,
    /// In a window after the open one, which is over with this element.
    Next,
}

/// The windows of a stream, one open at a time.
#[derive(Debug, Clone)]
pub(super) struct Timeline {
    window: TimeWindow,
    /// First and last instant of the open window; of a tumbling window the
    /// last is the one before its end.
    open: Option<(i128, i128)>,
    /// Everything before belongs to a window that is over.
    closed_before: Option<i128>,
}

impl Timeline {
    pub(super) fn new(window: TimeWindow) -> Self {
        Self {
            window,
            open: None,
            closed_before: None,
        }
    }

    pub(super) fn window(&self) -> TimeWindow {
        self.window
    }

    fn size(&self) -> i128 {
        i128::from(self.window.size()) * SECOND
    }

    /// Refuses a window that contains nothing.
    pub(super) fn check(&self) -> LodResult<()> {
        if self.window == (TimeWindow::Tumbling { seconds: 0 }) {
            return Err(LodError::SerializationError(
                "a tumbling window of 0 seconds".to_string(),
            ));
        }
        Ok(())
    }

    /// The start of the tumbling window around an instant. Windows are
    /// counted from 1970-01-01T00:00:00Z.
    fn bucket(&self, at: i128) -> i128 {
        let size = self.size().max(1);
        at.div_euclid(size) * size
    }

    pub(super) fn place(&self, at: i128) -> Place {
        if self.closed_before.is_some_and(|closed| at < closed) {
            return Place::Late;
        }
        let Some((first, last)) = self.open else {
            return Place::Next;
        };
        match self.window {
            TimeWindow::Sliding { .. } if at < first => Place::Late,
            TimeWindow::Sliding { .. } => Place::Open,
            TimeWindow::Tumbling { .. } if at < first => Place::Late,
            TimeWindow::Tumbling { .. } if at > last => Place::Next,
            TimeWindow::Tumbling { .. } => Place::Open,
            TimeWindow::Session { .. } if at < first - self.size() => Place::Late,
            TimeWindow::Session { .. } if at > last + self.size() => Place::Next,
            TimeWindow::Session { .. } => Place::Open,
        }
    }

    /// Takes up an element that is not late.
    pub(super) fn enter(&mut self, at: i128) {
        if self.place(at) == Place::Next {
            self.close();
        }
        self.open = Some(match (self.window, self.open) {
            (TimeWindow::Sliding { .. }, open) => {
                let last = open.map_or(at, |(_, last)| last.max(at));
                (last - self.size(), last)
            }
            (TimeWindow::Tumbling { .. }, _) => {
                let start = self.bucket(at);
                (start, start + self.size() - 1)
            }
            (TimeWindow::Session { .. }, Some((first, last))) => (first.min(at), last.max(at)),
            (TimeWindow::Session { .. }, None) => (at, at),
        });
    }

    /// Ends the open window.
    pub(super) fn close(&mut self) {
        if let Some((first, last)) = self.open.take() {
            let closed = match self.window {
                TimeWindow::Sliding { .. } => first,
                TimeWindow::Tumbling { .. } => last + 1,
                TimeWindow::Session { .. } => last + self.size() + 1,
            };
            self.closed_before = self.closed_before.max(Some(closed));
        }
    }

    /// Whether the open window is over at an instant without an element.
    pub(super) fn is_over(&self, at: i128) -> bool {
        !matches!(self.window, TimeWindow::Sliding { .. })
            && self.open.is_some()
            && self.place(at) == Place::Next
    }

    /// The stream has reached an instant; no element came with it. An open
    /// window that is over has to be closed first.
    pub(super) fn reach(&mut self, at: i128) {
        match self.window {
            TimeWindow::Sliding { .. } => {
                if self.open.is_some() {
                    if self.place(at) == Place::Open {
                        self.enter(at);
                    }
                } else {
                    self.closed_before = self.closed_before.max(Some(at - self.size()));
                }
            }
            TimeWindow::Tumbling { .. } => {
                self.closed_before = self.closed_before.max(Some(self.bucket(at)));
            }
            TimeWindow::Session { .. } => {}
        }
    }

    pub(super) fn contains(&self, at: i128) -> bool {
        self.open
            .is_some_and(|(first, last)| (first..=last).contains(&at))
    }

    /// The open window, and the instant its content is about.
    pub(super) fn current(&self) -> Option<Window> {
        let (first, last) = self.open?;
        let end = match self.window {
            TimeWindow::Tumbling { .. } => last + 1,
            TimeWindow::Sliding { .. } | TimeWindow::Session { .. } => last,
        };
        let (start, end) = (time(first), time(end));
        let text = |time: DateTime<Utc>| time.to_rfc3339_opts(SecondsFormat::AutoSi, true);
        Some(Window {
            id: format!("{}/{}", text(start), text(end)),
            start,
            end,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(window: TimeWindow) -> Timeline {
        Timeline::new(window)
    }

    fn enter(line: &mut Timeline, seconds: i128) -> Place {
        let place = line.place(seconds * SECOND);
        if place != Place::Late {
            line.enter(seconds * SECOND);
        }
        place
    }

    #[test]
    fn tumbling_windows_are_counted_from_the_epoch() {
        let mut line = line(TimeWindow::tumbling(10));
        for (at, place, start) in [
            (-1, Place::Next, "1969-12-31T23:59:50Z"),
            (0, Place::Next, "1970-01-01T00:00:00Z"),
            (9, Place::Open, "1970-01-01T00:00:00Z"),
            (-1, Place::Late, "1970-01-01T00:00:00Z"),
            (35, Place::Next, "1970-01-01T00:00:30Z"),
            (29, Place::Late, "1970-01-01T00:00:30Z"),
            (30, Place::Open, "1970-01-01T00:00:30Z"),
        ] {
            assert_eq!(enter(&mut line, at), place, "at {at}");
            assert!(line.current().unwrap().id.starts_with(start), "at {at}");
        }
        assert!(!line.is_over(39 * SECOND));
        assert!(line.is_over(40 * SECOND));
    }

    #[test]
    fn a_session_grows_in_both_directions() {
        let mut line = line(TimeWindow::session(10));
        for (at, place) in [
            (100, Place::Next),
            (110, Place::Open),
            (95, Place::Open),
            (85, Place::Open),
            (74, Place::Late),
            (121, Place::Next),
            (120, Place::Late),
        ] {
            assert_eq!(enter(&mut line, at), place, "at {at}");
        }
    }

    #[test]
    fn extreme_sizes_and_times_do_not_overflow() {
        for window in [
            TimeWindow::sliding(u64::MAX),
            TimeWindow::tumbling(u64::MAX),
            TimeWindow::session(u64::MAX),
        ] {
            let mut line = line(window);
            for time in [DateTime::<Utc>::MIN_UTC, DateTime::<Utc>::MAX_UTC] {
                let at = instant(&time);
                if line.place(at) != Place::Late {
                    line.enter(at);
                }
                assert!(line.current().is_some());
                assert!(line.contains(at));
            }
        }
        assert!(line(TimeWindow::tumbling(0)).check().is_err());
        assert!(line(TimeWindow::sliding(0)).check().is_ok());
    }

    #[test]
    fn times_survive_the_conversion() {
        for time_in in [
            DateTime::<Utc>::MIN_UTC,
            DateTime::from_timestamp(-1, 999_999_999).unwrap(),
            DateTime::from_timestamp(1, 5).unwrap(),
            DateTime::<Utc>::MAX_UTC,
        ] {
            assert_eq!(time(instant(&time_in)), time_in);
        }
    }
}
