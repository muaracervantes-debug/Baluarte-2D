//! In-game clock and smooth day/night lighting progression.

/// One complete in-game 24-hour day lasts eight real-time minutes by default.
/// The short cycle makes day/night behavior easy to test in this prototype.
pub const DEFAULT_CYCLE_DURATION_SECONDS: f64 = 8.0 * 60.0;

const MINUTES_PER_DAY: u32 = 24 * 60;
const START_TIME_MINUTES: u32 = 8 * 60;

const DAWN_START_HOUR: f32 = 5.0;
const DAY_START_HOUR: f32 = 8.0;
const DUSK_START_HOUR: f32 = 16.0;
const NIGHT_START_HOUR: f32 = 19.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayPeriod {
    Dawn,
    Day,
    Dusk,
    Night,
}

impl DayPeriod {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dawn => "AMANHECER",
            Self::Day => "DIA",
            Self::Dusk => "ANOITECER",
            Self::Night => "NOITE",
        }
    }
}

/// A deterministic in-game clock. It is independent of the operating system's
/// local clock and advances only through the delta time supplied by the game.
#[derive(Debug, Clone, Copy)]
pub struct DayNightCycle {
    elapsed_seconds: f64,
    cycle_duration_seconds: f64,
    speed_multiplier: f64,
}

impl Default for DayNightCycle {
    fn default() -> Self {
        Self::new(DEFAULT_CYCLE_DURATION_SECONDS)
    }
}

impl DayNightCycle {
    /// Creates a cycle with the requested real-time duration for one in-game day.
    ///
    /// The duration must be finite and greater than zero.
    pub fn new(cycle_duration_seconds: f64) -> Self {
        assert!(
            cycle_duration_seconds.is_finite() && cycle_duration_seconds > 0.0,
            "A day/night cycle duration must be finite and greater than zero."
        );

        Self {
            elapsed_seconds: 0.0,
            cycle_duration_seconds,
            speed_multiplier: 1.0,
        }
    }

    /// Advances the in-game clock. Negative, NaN and infinite deltas are ignored.
    pub fn update(&mut self, delta_seconds: f32) {
        if !delta_seconds.is_finite() || delta_seconds <= 0.0 {
            return;
        }

        self.elapsed_seconds = (self.elapsed_seconds
            + delta_seconds as f64 * self.speed_multiplier)
            .rem_euclid(self.cycle_duration_seconds);
    }

    pub fn speed_multiplier(&self) -> f64 {
        self.speed_multiplier
    }

    pub fn set_speed_multiplier(&mut self, multiplier: f64) {
        if multiplier.is_finite() {
            self.speed_multiplier = multiplier.clamp(0.0, 100.0);
        }
    }

    pub fn set_time_of_day_minutes(&mut self, minutes: u32) {
        let minutes = minutes % MINUTES_PER_DAY;
        let elapsed_game_minutes =
            (minutes + MINUTES_PER_DAY - START_TIME_MINUTES) % MINUTES_PER_DAY;
        self.elapsed_seconds =
            elapsed_game_minutes as f64 / MINUTES_PER_DAY as f64 * self.cycle_duration_seconds;
    }

    /// Current in-game time as minutes since midnight, in the range 0..1440.
    pub fn time_of_day_minutes(&self) -> u32 {
        let progress = self.elapsed_seconds / self.cycle_duration_seconds;
        let elapsed_game_minutes = (progress * MINUTES_PER_DAY as f64).floor() as u32;

        (START_TIME_MINUTES + elapsed_game_minutes) % MINUTES_PER_DAY
    }

    pub fn hour(&self) -> u32 {
        self.time_of_day_minutes() / 60
    }

    pub fn minute(&self) -> u32 {
        self.time_of_day_minutes() % 60
    }

    pub fn time_string(&self) -> String {
        format!("{:02}:{:02}", self.hour(), self.minute())
    }

    pub fn period(&self) -> DayPeriod {
        match self.hour() {
            5..=7 => DayPeriod::Dawn,
            8..=15 => DayPeriod::Day,
            16..=18 => DayPeriod::Dusk,
            _ => DayPeriod::Night,
        }
    }

    /// Returns the ambient daylight intensity in the range 0.0..=1.0.
    ///
    /// Sunrise runs from 05:00 to 08:00 and sunset from 16:00 to 19:00.
    /// Smoothstep interpolation prevents abrupt lighting changes at boundaries.
    pub fn daylight_factor(&self) -> f32 {
        let hour = self.time_of_day_minutes() as f32 / 60.0;

        if !(DAWN_START_HOUR..NIGHT_START_HOUR).contains(&hour) {
            return 0.0;
        }

        if hour < DAY_START_HOUR {
            return smoothstep((hour - DAWN_START_HOUR) / (DAY_START_HOUR - DAWN_START_HOUR));
        }

        if hour < DUSK_START_HOUR {
            return 1.0;
        }

        1.0 - smoothstep((hour - DUSK_START_HOUR) / (NIGHT_START_HOUR - DUSK_START_HOUR))
    }
}

/// One independently-directed horde spawned during the night.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NightGroupSpawn {
    pub spawn_center: glam::Vec2,
    pub destination: glam::Vec2,
    pub zombie_count: usize,
}

/// Schedules 3-4 large groups throughout each night. A deterministic PRNG
/// keeps behavior reproducible without adding a runtime dependency.
#[derive(Debug, Clone)]
pub struct NightWaveDirector {
    night_active: bool,
    groups_to_spawn: u8,
    groups_spawned: u8,
    spawn_timer: f32,
    random_state: u64,
}

impl Default for NightWaveDirector {
    fn default() -> Self {
        Self {
            night_active: false,
            groups_to_spawn: 0,
            groups_spawned: 0,
            spawn_timer: 0.0,
            random_state: 0xB4A1_7E2D_91C3_5F07,
        }
    }
}

impl NightWaveDirector {
    fn next_random(&mut self) -> u64 {
        let mut value = self.random_state;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.random_state = value;
        value
    }

    fn random_unit(&mut self) -> f32 {
        (self.next_random() >> 40) as f32 / ((1_u32 << 24) - 1) as f32
    }

    /// Returns newly scheduled groups. Night is 19:00-05:00 in the game clock.
    pub fn update(
        &mut self,
        delta_seconds: f32,
        period: DayPeriod,
        player_position: glam::Vec2,
    ) -> Vec<NightGroupSpawn> {
        if period != DayPeriod::Night {
            self.night_active = false;
            self.groups_to_spawn = 0;
            self.groups_spawned = 0;
            self.spawn_timer = 0.0;
            return Vec::new();
        }

        if !self.night_active {
            self.night_active = true;
            self.groups_to_spawn = 3 + (self.next_random() % 2) as u8;
            self.groups_spawned = 0;
            self.spawn_timer = 6.0 + self.random_unit() * 6.0;
        }

        self.spawn_timer -= delta_seconds.max(0.0);
        if self.spawn_timer > 0.0 || self.groups_spawned >= self.groups_to_spawn {
            return Vec::new();
        }

        let spawn_angle = self.random_unit() * std::f32::consts::TAU;
        let spawn_direction = glam::Vec2::new(spawn_angle.cos(), spawn_angle.sin());
        let spawn_distance = 1_800.0 + self.random_unit() * 600.0;

        // The destination is independent of the spawn bearing and of all
        // other groups' destinations.
        let destination_angle = self.random_unit() * std::f32::consts::TAU;
        let destination_direction =
            glam::Vec2::new(destination_angle.cos(), destination_angle.sin());
        let destination_distance = 768.0 + self.random_unit() * 3_072.0;

        let zombie_count = 1_000 + (self.next_random() % 9_001) as usize;
        let group = NightGroupSpawn {
            spawn_center: player_position + spawn_direction * spawn_distance,
            destination: player_position + destination_direction * destination_distance,
            zombie_count,
        };

        self.groups_spawned += 1;
        if self.groups_spawned < self.groups_to_spawn {
            self.spawn_timer = 38.0 + self.random_unit() * 18.0;
        }

        vec![group]
    }
}

fn smoothstep(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    value * value * (3.0 - 2.0 * value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_starts_at_eight_in_the_morning() {
        let cycle = DayNightCycle::default();

        assert_eq!(cycle.time_string(), "08:00");
        assert_eq!(cycle.period(), DayPeriod::Day);
        assert_eq!(cycle.daylight_factor(), 1.0);
    }

    #[test]
    fn clock_advances_at_a_constant_rate_and_wraps_after_one_day() {
        let mut cycle = DayNightCycle::new(24.0);

        cycle.update(1.0);
        assert_eq!(cycle.time_string(), "09:00");

        cycle.update(23.0);
        assert_eq!(cycle.time_string(), "08:00");
    }

    #[test]
    fn daylight_is_zero_during_the_night() {
        let mut cycle = DayNightCycle::default();

        // From 08:00, 220 seconds represent eleven in-game hours: 19:00.
        cycle.update(220.0);

        assert_eq!(cycle.time_string(), "19:00");
        assert_eq!(cycle.period(), DayPeriod::Night);
        assert_eq!(cycle.daylight_factor(), 0.0);
    }

    #[test]
    fn sunrise_and_sunset_have_intermediate_light_levels() {
        let mut cycle = DayNightCycle::default();

        // 07:00 is two thirds of the way through the 05:00-08:00 sunrise.
        cycle.update(460.0);
        assert_eq!(cycle.time_string(), "07:00");
        assert_eq!(cycle.period(), DayPeriod::Dawn);
        assert!(cycle.daylight_factor() > 0.5);
        assert!(cycle.daylight_factor() < 1.0);

        // 17:00 is one third of the way through the 16:00-19:00 sunset.
        let mut sunset = DayNightCycle::default();
        sunset.update(180.0);
        assert_eq!(sunset.time_string(), "17:00");
        assert_eq!(sunset.period(), DayPeriod::Dusk);
        assert!(sunset.daylight_factor() < 1.0);
        assert!(sunset.daylight_factor() > 0.5);
    }

    #[test]
    fn night_director_spawns_three_or_four_groups_per_night() {
        let mut director = NightWaveDirector::default();
        let mut groups = Vec::new();
        for _ in 0..220 {
            groups.extend(director.update(1.0, DayPeriod::Night, glam::Vec2::ZERO));
        }
        assert!((3..=4).contains(&groups.len()));
        assert!(groups
            .iter()
            .all(|group| (1_000..=10_000).contains(&group.zombie_count)));
        assert!(groups
            .windows(2)
            .all(|pair| pair[0].destination != pair[1].destination));
    }

    #[test]
    fn night_director_does_not_spawn_during_day() {
        let mut director = NightWaveDirector::default();
        for _ in 0..20 {
            assert!(director
                .update(1.0, DayPeriod::Day, glam::Vec2::ZERO)
                .is_empty());
        }
    }
    #[test]
    fn invalid_delta_does_not_change_the_clock() {
        let mut cycle = DayNightCycle::default();

        cycle.update(-1.0);
        cycle.update(f32::NAN);
        cycle.update(f32::INFINITY);

        assert_eq!(cycle.time_string(), "08:00");
    }
}
