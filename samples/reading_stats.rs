//! A small, self-contained statistics helper.
//!
//! It is used by the demo shelf in Iris to show syntax highlighting while
//! reading source code. The module deliberately avoids dependencies.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    Slow,
    Steady,
    Fast,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub book: String,
    pub minutes: u32,
    pub pages: u32,
    pub pace: Pace,
}

impl Session {
    pub fn pages_per_hour(&self) -> f32 {
        if self.minutes == 0 {
            return 0.0;
        }
        self.pages as f32 * 60.0 / self.minutes as f32
    }

    pub fn is_deep_reading(&self) -> bool {
        self.minutes >= 25 && matches!(self.pace, Pace::Slow | Pace::Steady)
    }
}

#[derive(Debug, Default)]
pub struct ReadingLog {
    sessions: Vec<Session>,
}

impl ReadingLog {
    pub fn record(&mut self, session: Session) {
        if session.minutes > 0 {
            self.sessions.push(session);
        }
    }

    pub fn total_minutes(&self) -> u32 {
        self.sessions.iter().map(|session| session.minutes).sum()
    }

    pub fn by_book(&self) -> BTreeMap<&str, u32> {
        let mut totals = BTreeMap::new();
        for session in &self.sessions {
            *totals.entry(session.book.as_str()).or_insert(0) += session.minutes;
        }
        totals
    }

    pub fn favourite(&self) -> Option<(&str, u32)> {
        self.by_book()
            .into_iter()
            .max_by_key(|(_, minutes)| *minutes)
    }
}

fn main() {
    let mut log = ReadingLog::default();
    log.record(Session {
        book: "Ирис — читалка для больших идей".into(),
        minutes: 42,
        pages: 28,
        pace: Pace::Steady,
    });
    log.record(Session {
        book: "Тихие главы".into(),
        minutes: 17,
        pages: 9,
        pace: Pace::Slow,
    });

    println!("Всего минут: {}", log.total_minutes());
    if let Some((book, minutes)) = log.favourite() {
        println!("Любимая книга: {book} ({minutes} мин.)");
    }
    for session in &log.sessions {
        println!(
            "{:<40} {:>6.1} стр./ч{}",
            session.book,
            session.pages_per_hour(),
            if session.is_deep_reading() {
                " · глубокое чтение"
            } else {
                ""
            },
        );
    }
}
