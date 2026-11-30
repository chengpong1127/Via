use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::Deserialize;
use time::Weekday;

use crate::data::bus_headways::clock_minutes;

use crate::domain::{
    ids::{ServiceCalendarId, TransitTripId},
    transit::network::{
        ScheduledStopTime, SegmentTimeSource, SegmentTravelTime, ServiceCalendar, TransitFrequency,
        TransitMode, TransitNetwork,
    },
};

pub const METRO_TIMING_OPERATORS: &[(&str, &str)] = &[
    ("TRTC", "trtc"),
    ("NTMC", "ntmc"),
    ("TMRT", "tmrt"),
    ("NTDLRT", "ntdlrt"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetroTimingKind {
    TravelTime,
    Frequency,
}

impl MetroTimingKind {
    pub const ALL: [Self; 2] = [Self::TravelTime, Self::Frequency];

    pub fn endpoint(self) -> &'static str {
        match self {
            Self::TravelTime => "S2STravelTime",
            Self::Frequency => "Frequency",
        }
    }

    pub fn source_prefix(self) -> &'static str {
        match self {
            Self::TravelTime => "metro-travel-time",
            Self::Frequency => "metro-frequency",
        }
    }
}

pub fn metro_timing_source_name(kind: MetroTimingKind, slug: &str) -> String {
    format!("{}-{slug}", kind.source_prefix())
}

pub fn parse_metro_timing_source(source_name: &str) -> Option<(MetroTimingKind, &'static str)> {
    MetroTimingKind::ALL.into_iter().find_map(|kind| {
        METRO_TIMING_OPERATORS
            .iter()
            .find(|(_, slug)| source_name == metro_timing_source_name(kind, slug))
            .map(|(operator, _)| (kind, *operator))
    })
}

#[derive(Clone, Debug, Deserialize)]
pub struct StationName {
    #[serde(rename = "Zh_tw", default)]
    pub zh_tw: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct TravelTimeLeg {
    #[serde(rename = "FromStationID")]
    pub from_station_id: String,
    #[serde(rename = "FromStationName", default)]
    pub from_station_name: Option<StationName>,
    #[serde(rename = "ToStationID")]
    pub to_station_id: String,
    #[serde(rename = "ToStationName", default)]
    pub to_station_name: Option<StationName>,
    #[serde(rename = "RunTime", default)]
    pub run_time: u32,
    #[serde(rename = "StopTime", default)]
    pub stop_time: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MetroTravelTimes {
    #[serde(rename = "RouteID")]
    pub route_id: String,
    #[serde(rename = "TravelTimes", default)]
    pub legs: Vec<TravelTimeLeg>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MetroServiceDays {
    #[serde(rename = "ServiceTag", default)]
    pub tag: String,
    #[serde(rename = "Monday", default)]
    pub monday: bool,
    #[serde(rename = "Tuesday", default)]
    pub tuesday: bool,
    #[serde(rename = "Wednesday", default)]
    pub wednesday: bool,
    #[serde(rename = "Thursday", default)]
    pub thursday: bool,
    #[serde(rename = "Friday", default)]
    pub friday: bool,
    #[serde(rename = "Saturday", default)]
    pub saturday: bool,
    #[serde(rename = "Sunday", default)]
    pub sunday: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MetroHeadway {
    #[serde(rename = "StartTime")]
    pub start_time: String,
    #[serde(rename = "EndTime")]
    pub end_time: String,
    #[serde(rename = "MinHeadwayMins", default)]
    pub min_headway_minutes: u32,
    #[serde(rename = "MaxHeadwayMins", default)]
    pub max_headway_minutes: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MetroFrequency {
    #[serde(rename = "RouteID")]
    pub route_id: String,
    #[serde(rename = "ServiceDay")]
    pub service_day: MetroServiceDays,
    #[serde(rename = "Headways", default)]
    pub headways: Vec<MetroHeadway>,
}

#[derive(Clone, Debug, Default)]
pub struct MetroOperatorTiming {
    pub operator: String,
    pub travel_times: Vec<MetroTravelTimes>,
    pub frequencies: Vec<MetroFrequency>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetroLineFill {
    pub patterns: usize,
    pub windows: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetroTimingDiagnostics {
    pub sources: usize,
    pub filled_by_line: BTreeMap<String, MetroLineFill>,
    pub ambiguous_patterns: BTreeSet<String>,
    pub without_timing: BTreeSet<String>,
}

pub fn attach_metro_timing(
    network: &mut TransitNetwork,
    timings: &[MetroOperatorTiming],
) -> MetroTimingDiagnostics {
    let mut diagnostics = MetroTimingDiagnostics {
        sources: timings
            .iter()
            .map(|timing| {
                usize::from(!timing.travel_times.is_empty())
                    + usize::from(!timing.frequencies.is_empty())
            })
            .sum(),
        ..MetroTimingDiagnostics::default()
    };
    let metro_routes = network
        .routes
        .iter()
        .filter(|route| route.mode == TransitMode::Metro)
        .map(|route| route.id.as_str().to_owned())
        .collect::<HashSet<_>>();
    let timed = network
        .trips
        .iter()
        .map(|trip| trip.pattern_id.clone())
        .chain(
            network
                .frequencies
                .iter()
                .map(|frequency| frequency.pattern_id.clone()),
        )
        .collect::<HashSet<_>>();
    let by_operator = timings
        .iter()
        .map(|timing| (timing.operator.as_str(), timing))
        .collect::<HashMap<_, _>>();
    let mut new_calendars = BTreeMap::<String, ServiceCalendar>::new();
    let mut new_frequencies = Vec::new();
    for pattern in &mut network.patterns {
        if !metro_routes.contains(pattern.route_id.as_str())
            || timed.contains(&pattern.id)
            || pattern.stops.len() < 2
        {
            continue;
        }
        let pattern_name = pattern.id.as_str().to_owned();
        let stops = pattern
            .stops
            .iter()
            .map(|stop| split_station(stop.as_str()))
            .collect::<Option<Vec<_>>>();
        let Some(stops) = stops.filter(|stops| stops.iter().all(|(op, _)| *op == stops[0].0))
        else {
            diagnostics.without_timing.insert(pattern_name);
            continue;
        };
        let stations = stops
            .iter()
            .map(|(_, station)| *station)
            .collect::<Vec<_>>();
        let Some(timing) = by_operator.get(stops[0].0) else {
            diagnostics.without_timing.insert(pattern_name);
            continue;
        };
        let Some((route, seconds)) = covering_route(timing, &stations) else {
            diagnostics.without_timing.insert(pattern_name);
            continue;
        };
        let entries = timing
            .frequencies
            .iter()
            .filter(|entry| entry.route_id == route.route_id)
            .collect::<Vec<_>>();
        let windows = match pattern_windows(route, &entries, &stations) {
            Windows::Found(windows) if !windows.is_empty() => windows,
            Windows::Ambiguous => {
                diagnostics.ambiguous_patterns.insert(pattern_name);
                continue;
            }
            Windows::Found(_) => {
                diagnostics.without_timing.insert(pattern_name);
                continue;
            }
        };
        pattern.static_profile.segments = seconds
            .iter()
            .map(|seconds| SegmentTravelTime {
                seconds: *seconds,
                source: SegmentTimeSource::Schedule,
            })
            .collect();
        let mut elapsed = 0;
        let mut template = vec![ScheduledStopTime::new(0, 0)];
        for seconds in &seconds {
            elapsed += seconds;
            template.push(ScheduledStopTime::new(elapsed, elapsed));
        }
        let line = diagnostics
            .filled_by_line
            .entry(pattern.route_id.as_str().to_owned())
            .or_default();
        line.patterns += 1;
        for (index, window) in windows.iter().enumerate() {
            let calendar_key = window.days.key();
            new_calendars
                .entry(calendar_key.clone())
                .or_insert_with(|| window.days.calendar(&calendar_key));
            line.windows.insert(format!(
                "{} {:02}:{:02}-{:02}:{:02} every {:.1} min",
                window.days.label(),
                window.start_minutes / 60,
                window.start_minutes % 60,
                (window.end_minutes / 60) % 24,
                window.end_minutes % 60,
                f64::from(window.headway_seconds) / 60.0
            ));
            new_frequencies.push(TransitFrequency {
                id: TransitTripId::new(format!("{calendar_key}:{pattern_name}:{index}")),
                pattern_id: pattern.id.clone(),
                calendar_id: ServiceCalendarId::new(calendar_key),
                start_seconds: window.start_minutes * 60,
                end_seconds: window.end_minutes * 60,
                headway_seconds: window.headway_seconds,
                exact_times: true,
                template_stop_times: template.clone(),
            });
        }
    }
    let known = network
        .calendars
        .iter()
        .map(|calendar| calendar.id.clone())
        .collect::<HashSet<_>>();
    network.calendars.extend(
        new_calendars
            .into_values()
            .filter(|calendar| !known.contains(&calendar.id)),
    );
    network.frequencies.extend(new_frequencies);
    diagnostics
}

fn split_station(stop_id: &str) -> Option<(&str, &str)> {
    stop_id
        .split_once('-')
        .filter(|(operator, station)| !operator.is_empty() && !station.is_empty())
}

fn covering_route<'a>(
    timing: &'a MetroOperatorTiming,
    stations: &[&str],
) -> Option<(&'a MetroTravelTimes, Vec<u32>)> {
    timing.travel_times.iter().find_map(|route| {
        let legs = route
            .legs
            .iter()
            .map(|leg| {
                (
                    (leg.from_station_id.as_str(), leg.to_station_id.as_str()),
                    (leg.run_time + leg.stop_time).max(1),
                )
            })
            .collect::<HashMap<_, _>>();
        let seconds = stations
            .windows(2)
            .map(|pair| {
                legs.get(&(pair[0], pair[1]))
                    .or_else(|| legs.get(&(pair[1], pair[0])))
                    .copied()
            })
            .collect::<Option<Vec<_>>>()?;
        Some((route, seconds))
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Days([bool; 7]);

const WEEKDAYS: [Weekday; 7] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
    Weekday::Saturday,
    Weekday::Sunday,
];

impl Days {
    fn of(days: &MetroServiceDays) -> Self {
        Self([
            days.monday,
            days.tuesday,
            days.wednesday,
            days.thursday,
            days.friday,
            days.saturday,
            days.sunday,
        ])
    }

    fn key(self) -> String {
        let flags = self
            .0
            .iter()
            .map(|day| if *day { '1' } else { '0' })
            .collect::<String>();
        format!("metro-timing:{flags}")
    }

    fn weekdays(self) -> Vec<Weekday> {
        WEEKDAYS
            .into_iter()
            .zip(self.0)
            .filter_map(|(weekday, runs)| runs.then_some(weekday))
            .collect()
    }

    fn calendar(self, id: &str) -> ServiceCalendar {
        ServiceCalendar {
            id: ServiceCalendarId::new(id),
            weekdays: self.weekdays(),
            start_date: None,
            end_date: None,
            added_dates: Vec::new(),
            removed_dates: Vec::new(),
        }
    }

    fn label(self) -> String {
        self.weekdays()
            .iter()
            .map(|weekday| weekday.to_string().chars().take(3).collect::<String>())
            .collect::<Vec<_>>()
            .join("/")
    }
}

struct Window {
    days: Days,
    start_minutes: u32,
    end_minutes: u32,
    headway_seconds: u32,
}

enum Windows {
    Found(Vec<Window>),
    Ambiguous,
}

fn pattern_windows(
    route: &MetroTravelTimes,
    entries: &[&MetroFrequency],
    stations: &[&str],
) -> Windows {
    let mut windows = Vec::new();
    for entry in entries {
        let days = Days::of(&entry.service_day);
        if !days.0.iter().any(|runs| *runs) {
            continue;
        }
        let spans = entry
            .headways
            .iter()
            .filter_map(|headway| {
                let start = clock_minutes(&headway.start_time)?;
                let end = clock_minutes(&headway.end_time)?;
                Some((start, if end <= start { end + 1440 } else { end }, headway))
            })
            .collect::<Vec<_>>();
        let sections = parse_sections(&entry.service_day.tag);
        if sections.is_empty() {
            for (start, end, headway) in spans {
                let headway_seconds =
                    (headway.min_headway_minutes + headway.max_headway_minutes) * 30;
                if headway_seconds > 0 {
                    windows.push(Window {
                        days,
                        start_minutes: start,
                        end_minutes: end,
                        headway_seconds,
                    });
                }
            }
            continue;
        }
        let Some(minutes) = sections.iter().find_map(|(from, to, minutes)| {
            section_stations(route, from, to)
                .filter(|section| stations.iter().all(|station| section.contains(station)))
                .map(|_| *minutes)
        }) else {
            return Windows::Ambiguous;
        };
        let (Some(start), Some(end)) = (
            spans.iter().map(|(start, _, _)| *start).min(),
            spans.iter().map(|(_, end, _)| *end).max(),
        ) else {
            continue;
        };
        windows.push(Window {
            days,
            start_minutes: start,
            end_minutes: end,
            headway_seconds: minutes * 60,
        });
    }
    Windows::Found(windows)
}

fn parse_sections(tag: &str) -> Vec<(String, String, u32)> {
    tag.split(['。', '、', '，', ',', ';', '；'])
        .filter_map(|piece| {
            let (span, rest) = piece.split_once("班距約")?;
            let (from, to) = span.split_once('至')?;
            let digits = rest
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>();
            let minutes = digits.parse::<u32>().ok().filter(|minutes| *minutes > 0)?;
            Some((from.trim().to_owned(), to.trim().to_owned(), minutes))
        })
        .collect()
}

fn section_stations<'a>(
    route: &'a MetroTravelTimes,
    from_name: &str,
    to_name: &str,
) -> Option<HashSet<&'a str>> {
    let mut ordered = Vec::<(&str, &str)>::new();
    for (index, leg) in route.legs.iter().enumerate() {
        if index == 0 {
            ordered.push((
                leg.from_station_id.as_str(),
                leg.from_station_name
                    .as_ref()
                    .map_or("", |name| &name.zh_tw),
            ));
        }
        ordered.push((
            leg.to_station_id.as_str(),
            leg.to_station_name.as_ref().map_or("", |name| &name.zh_tw),
        ));
    }
    let from = ordered.iter().position(|(_, name)| *name == from_name)?;
    let to = ordered.iter().position(|(_, name)| *name == to_name)?;
    Some(
        ordered[from.min(to)..=from.max(to)]
            .iter()
            .map(|(id, _)| *id)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        ids::{BoardingPointId, TransitPatternId, TransitRouteId},
        transit::network::{SegmentProfile, TransitPattern, TransitRoute, TransitTrip},
    };

    fn parse<T: for<'de> Deserialize<'de>>(body: &str) -> Vec<T> {
        serde_json::from_str(body).unwrap()
    }

    fn timing(operator: &str, travel_times: &str, frequencies: &str) -> MetroOperatorTiming {
        MetroOperatorTiming {
            operator: operator.to_owned(),
            travel_times: parse(travel_times),
            frequencies: parse(frequencies),
        }
    }

    fn trtc() -> MetroOperatorTiming {
        timing(
            "TRTC",
            include_str!("../../fixtures/tdx/raw/metro/travel-time-trtc.json"),
            include_str!("../../fixtures/tdx/raw/metro/frequency-trtc.json"),
        )
    }

    fn ntmc() -> MetroOperatorTiming {
        timing(
            "NTMC",
            include_str!("../../fixtures/tdx/raw/metro/travel-time-ntmc.json"),
            include_str!("../../fixtures/tdx/raw/metro/frequency-ntmc.json"),
        )
    }

    fn tmrt() -> MetroOperatorTiming {
        timing(
            "TMRT",
            include_str!("../../fixtures/tdx/raw/metro/travel-time-tmrt.json"),
            include_str!("../../fixtures/tdx/raw/metro/frequency-tmrt.json"),
        )
    }

    fn pattern(id: &str, route: &str, stops: &[&str]) -> TransitPattern {
        TransitPattern::new(
            TransitPatternId::new(id),
            TransitRouteId::new(route),
            Some(0),
            "Terminal",
            stops
                .iter()
                .map(|stop| BoardingPointId::new(*stop))
                .collect(),
            SegmentProfile {
                segments: vec![
                    SegmentTravelTime {
                        seconds: 30,
                        source: SegmentTimeSource::Estimated,
                    };
                    stops.len() - 1
                ],
            },
        )
    }

    fn network(patterns: Vec<TransitPattern>, trips: Vec<TransitTrip>) -> TransitNetwork {
        let route_names = patterns
            .iter()
            .map(|pattern| pattern.route_id.as_str().to_owned())
            .collect::<BTreeSet<_>>();
        let routes = route_names
            .into_iter()
            .map(|name| TransitRoute {
                id: TransitRouteId::new(name.clone()),
                label: name,
                mode: TransitMode::Metro,
            })
            .collect();
        TransitNetwork::new(
            time::Time::from_hms(4, 0, 0).unwrap(),
            Vec::new(),
            patterns,
            trips,
        )
        .with_routes(routes)
    }

    fn segments_of(network: &TransitNetwork, pattern: &str) -> Vec<(u32, SegmentTimeSource)> {
        network
            .patterns
            .iter()
            .find(|candidate| candidate.id.as_str() == pattern)
            .unwrap()
            .static_profile
            .segments
            .iter()
            .map(|segment| (segment.seconds, segment.source))
            .collect()
    }

    fn frequencies_of<'a>(network: &'a TransitNetwork, pattern: &str) -> Vec<&'a TransitFrequency> {
        network
            .frequencies
            .iter()
            .filter(|frequency| frequency.pattern_id.as_str() == pattern)
            .collect()
    }

    fn calendar<'a>(
        network: &'a TransitNetwork,
        frequency: &TransitFrequency,
    ) -> &'a ServiceCalendar {
        network
            .calendars
            .iter()
            .find(|calendar| calendar.id == frequency.calendar_id)
            .unwrap()
    }

    #[test]
    fn wenhu_pattern_gets_schedule_run_times_and_headway_windows() {
        let mut network = network(
            vec![
                pattern(
                    "wenhu-down",
                    "metro:BR",
                    &["TRTC-BR24", "TRTC-BR23", "TRTC-BR22"],
                ),
                pattern(
                    "wenhu-up",
                    "metro:BR",
                    &["TRTC-BR01", "TRTC-BR02", "TRTC-BR03"],
                ),
            ],
            Vec::new(),
        );

        let diagnostics = attach_metro_timing(&mut network, &[trtc()]);

        assert_eq!(
            segments_of(&network, "wenhu-down"),
            vec![
                (78, SegmentTimeSource::Schedule),
                (110, SegmentTimeSource::Schedule)
            ]
        );
        assert_eq!(
            segments_of(&network, "wenhu-up"),
            vec![
                (92, SegmentTimeSource::Schedule),
                (72, SegmentTimeSource::Schedule)
            ]
        );
        let frequencies = frequencies_of(&network, "wenhu-down");
        let weekday = frequencies
            .iter()
            .filter(|frequency| {
                calendar(&network, frequency)
                    .weekdays
                    .contains(&Weekday::Monday)
            })
            .collect::<Vec<_>>();
        assert_eq!(weekday.len(), 6);
        let morning = weekday
            .iter()
            .find(|frequency| frequency.start_seconds == 6 * 3600)
            .unwrap();
        assert_eq!(morning.end_seconds, 7 * 3600);
        assert_eq!(morning.headway_seconds, 420);
        assert!(morning.exact_times);
        let late = weekday
            .iter()
            .find(|frequency| frequency.start_seconds == 23 * 3600)
            .unwrap();
        assert_eq!((late.end_seconds, late.headway_seconds), (24 * 3600, 720));
        assert_eq!(
            morning
                .template_stop_times
                .iter()
                .map(|time| time.departure_seconds)
                .collect::<Vec<_>>(),
            vec![0, 78, 188]
        );
        assert!(frequencies.iter().any(|frequency| {
            calendar(&network, frequency).weekdays == vec![Weekday::Saturday, Weekday::Sunday]
        }));
        assert_eq!(diagnostics.filled_by_line["metro:BR"].patterns, 2);
        assert!(diagnostics.ambiguous_patterns.is_empty());
        assert!(diagnostics.without_timing.is_empty());
    }

    #[test]
    fn patterns_with_gtfs_trips_or_frequencies_are_never_changed() {
        let with_trip = pattern("has-trip", "metro:BR", &["TRTC-BR24", "TRTC-BR23"]);
        let with_frequency = pattern("has-frequency", "metro:BR", &["TRTC-BR24", "TRTC-BR23"]);
        let trip = TransitTrip::new(
            TransitTripId::new("trip"),
            TransitPatternId::new("has-trip"),
            ServiceCalendarId::new("gtfs"),
            vec![ScheduledStopTime::new(0, 0), ScheduledStopTime::new(60, 60)],
        );
        let existing = TransitFrequency {
            id: TransitTripId::new("gtfs-frequency"),
            pattern_id: TransitPatternId::new("has-frequency"),
            calendar_id: ServiceCalendarId::new("gtfs"),
            start_seconds: 0,
            end_seconds: 3600,
            headway_seconds: 600,
            exact_times: false,
            template_stop_times: vec![ScheduledStopTime::new(0, 0), ScheduledStopTime::new(60, 60)],
        };
        let mut network = network(vec![with_trip, with_frequency], vec![trip]);
        network.frequencies.push(existing);
        let before = network.clone();

        let diagnostics = attach_metro_timing(&mut network, &[trtc()]);

        assert_eq!(network, before);
        assert!(diagnostics.filled_by_line.is_empty());
    }

    #[test]
    fn circular_line_branches_get_their_own_headway_and_spanning_patterns_stay_untimed() {
        let mut network = network(
            vec![
                pattern(
                    "zhonghe",
                    "metro:NTMC_Y_Y-1",
                    &["NTMC-Y09", "NTMC-Y08", "NTMC-Y07"],
                ),
                pattern(
                    "banqiao",
                    "metro:NTMC_Y_Y-1",
                    &["NTMC-Y20", "NTMC-Y19", "NTMC-Y18"],
                ),
                pattern(
                    "through",
                    "metro:NTMC_Y_Y-1",
                    &["NTMC-Y17", "NTMC-Y16", "NTMC-Y15"],
                ),
            ],
            Vec::new(),
        );

        let diagnostics = attach_metro_timing(&mut network, &[ntmc()]);

        let headways = |pattern: &str| {
            frequencies_of(&network, pattern)
                .iter()
                .map(|frequency| frequency.headway_seconds)
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(headways("zhonghe"), BTreeSet::from([600]));
        assert_eq!(headways("banqiao"), BTreeSet::from([1380]));
        assert!(frequencies_of(&network, "through").is_empty());
        assert_eq!(
            segments_of(&network, "banqiao"),
            vec![
                (135, SegmentTimeSource::Schedule),
                (118, SegmentTimeSource::Schedule)
            ]
        );
        assert_eq!(
            segments_of(&network, "through"),
            vec![(30, SegmentTimeSource::Estimated); 2]
        );
        assert_eq!(
            diagnostics.ambiguous_patterns,
            BTreeSet::from(["through".to_owned()])
        );
    }

    #[test]
    fn operators_without_tdx_timing_are_reported_and_left_alone() {
        let mut network = network(
            vec![
                pattern("lrt", "metro:NTDLRT_V_V-2", &["NTDLRT_V26", "NTDLRT_V27"]),
                pattern("taichung", "metro:TMRT_G_G-1", &["TMRT-G0", "TMRT-G3"]),
            ],
            Vec::new(),
        );

        let diagnostics = attach_metro_timing(&mut network, &[tmrt()]);

        assert_eq!(
            diagnostics.without_timing,
            BTreeSet::from(["lrt".to_owned()])
        );
        assert!(frequencies_of(&network, "lrt").is_empty());
        assert_eq!(frequencies_of(&network, "taichung").len(), 10);
        assert_eq!(diagnostics.filled_by_line["metro:TMRT_G_G-1"].patterns, 1);
    }
}
