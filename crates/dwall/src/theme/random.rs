//! The daily random draw: filtering the pool and shuffling it without repeats.

use time::Date;

// ── Random theme selection ──────────────────────────────────────────────────

/// Filter available themes by a user-specified pool.
///
/// `None` returns all available themes; `Some(p)` returns only themes present
/// in both the pool and the available set. Invalid pool entries are ignored.
pub(crate) fn filter_themes_by_pool(available: &[String], pool: Option<&[String]>) -> Vec<String> {
    match pool {
        Some(p) => available
            .iter()
            .filter(|t| p.contains(t))
            .cloned()
            .collect(),
        None => available.to_vec(),
    }
}

/// Simple xorshift64 random number generator.
pub(crate) struct SimpleRng {
    pub(crate) state: u64,
}

impl SimpleRng {
    pub(crate) fn new(seed: u64) -> Self {
        // Ensure state is never zero (xorshift requires non-zero state)
        Self { state: seed.max(1) }
    }

    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Fisher-Yates shuffle
    pub(crate) fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = (self.next() as usize) % (i + 1);
            slice.swap(i, j);
        }
    }
}

/// Seed for the non-cryptographic daily shuffle. Uniqueness (not
/// unpredictability) is all that matters here, so system time suffices and
/// avoids pulling in an OS entropy dependency.
fn get_random_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

/// Daily random theme selector using a shuffle algorithm.
///
/// Ensures no theme repeats until all themes have been used; state is kept in
/// memory only.
pub(crate) struct DailyRandomThemeSelector {
    pub(crate) last_applied_date: Option<Date>,
    pub(crate) shuffle_order: Vec<String>,
    pub(crate) current_index: usize,
}

impl DailyRandomThemeSelector {
    pub(crate) fn new() -> Self {
        Self {
            last_applied_date: None,
            shuffle_order: Vec::new(),
            current_index: 0,
        }
    }

    /// Check if theme needs to be switched (new day or first run)
    pub(crate) fn needs_switch(&self, today: &Date) -> bool {
        match self.last_applied_date {
            None => true,
            Some(ref date) => date != today,
        }
    }

    /// Select the next theme from the available themes.
    ///
    /// Returns `None` if no themes are available. When all themes have been
    /// used, reshuffles and starts a new round.
    pub(crate) fn select_next<T: AsRef<str>>(&mut self, available_themes: &[T]) -> Option<String> {
        if available_themes.is_empty() {
            return None;
        }

        // The round was drawn from an earlier list, and a theme can be deleted
        // between two draws — the settings app replaces theme directories while the
        // daemon keeps running. Naming one that is gone fails the cycle, so walk on
        // to the next theme that still exists.
        while self.current_index < self.shuffle_order.len() {
            let candidate = &self.shuffle_order[self.current_index];

            if available_themes
                .iter()
                .any(|theme| theme.as_ref() == candidate)
            {
                let theme = candidate.clone();
                self.current_index += 1;

                return Some(theme);
            }

            debug!(
                theme_id = candidate,
                "Skipping a theme that was removed after this round was drawn"
            );
            self.shuffle_order.remove(self.current_index);
        }

        self.shuffle_order = available_themes
            .iter()
            .map(|s| s.as_ref().to_string())
            .collect();
        let mut rng = SimpleRng::new(get_random_seed());
        rng.shuffle(&mut self.shuffle_order);
        self.current_index = 0;

        let theme = self.shuffle_order[self.current_index].clone();
        self.current_index += 1;
        Some(theme)
    }

    /// Mark that a theme was applied for the given date
    pub(crate) fn mark_applied(&mut self, today: &Date) {
        self.last_applied_date = Some(*today);
    }

    /// Re-seeds the selector with a theme that was already applied today.
    ///
    /// Used when the daemon restarts: today's draw is restored instead of being
    /// rolled again, and it is placed first in a fresh shuffle so it does not
    /// repeat tomorrow while other candidates remain. Returns `false` (leaving
    /// the selector untouched) when the theme is no longer available.
    pub(crate) fn restore<T: AsRef<str>>(
        &mut self,
        theme_id: &str,
        available: &[T],
        today: &Date,
    ) -> bool {
        if !available.iter().any(|theme| theme.as_ref() == theme_id) {
            return false;
        }

        let mut remaining: Vec<String> = available
            .iter()
            .map(|theme| theme.as_ref().to_string())
            .filter(|theme| theme != theme_id)
            .collect();
        SimpleRng::new(get_random_seed()).shuffle(&mut remaining);

        self.shuffle_order = std::iter::once(theme_id.to_string())
            .chain(remaining)
            .collect();
        self.current_index = 1;
        self.mark_applied(today);

        true
    }
}

impl Default for DailyRandomThemeSelector {
    fn default() -> Self {
        Self::new()
    }
}
