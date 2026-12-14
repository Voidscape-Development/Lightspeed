//! start.gg API client and queries.

pub mod client;
pub mod context;
pub mod convert;
pub mod error;
pub mod lookup;
pub mod provider;

pub use client::{Client, Request, fetch_all_pages};
pub use context::Context;
pub use error::{ErrorKind, ProviderError, Result};
pub use provider::StartGG;

/// The text of queries/StartGG<name>Query.txt.
pub fn query(name: &str) -> &'static str {
    match name {
        "CompleteSet" => include_str!("../queries/StartGGCompleteSetQuery.txt"),
        "CompletedSets" => include_str!("../queries/StartGGCompletedSetsQuery.txt"),
        "Entrants" => include_str!("../queries/StartGGEntrantsQuery.txt"),
        "FilteredSets" => include_str!("../queries/StartGGFilteredSetsQuery.txt"),
        "FutureSet" => include_str!("../queries/StartGGFutureSetQuery.txt"),
        "HeadToHead" => include_str!("../queries/StartGGHeadToHeadQuery.txt"),
        "PlayerLastSets" => include_str!("../queries/StartGGPlayerLastSetsQuery.txt"),
        "PlayerTournamentHistory" => include_str!("../queries/StartGGPlayerTournamentHistoryQuery.txt"),
        "ReportingSet" => include_str!("../queries/StartGGReportingSetQuery.txt"),
        "ReportingSets" => include_str!("../queries/StartGGReportingSetsQuery.txt"),
        "SetDurations" => include_str!("../queries/StartGGSetDurationsQuery.txt"),
        "Set" => include_str!("../queries/StartGGSetQuery.txt"),
        "Sets" => include_str!("../queries/StartGGSetsQuery.txt"),
        "StationSets" => include_str!("../queries/StartGGStationSetsQuery.txt"),
        "Stations" => include_str!("../queries/StartGGStationsQuery.txt"),
        "StreamQueue" => include_str!("../queries/StartGGStreamQueueQuery.txt"),
        "StreamSets" => include_str!("../queries/StartGGStreamSetsQuery.txt"),
        "StreamsStations" => include_str!("../queries/StartGGStreamsStationsQuery.txt"),
        "TournamentData" => include_str!("../queries/StartGGTournamentDataQuery.txt"),
        "TournamentIcon" => include_str!("../queries/StartGGTournamentIconQuery.txt"),
        "TournamentEvents" => include_str!("../queries/StartGGTournamentEventsQuery.txt"),
        "TournamentPhaseGroupSeeds" => include_str!("../queries/StartGGTournamentPhaseGroupSeedsQuery.txt"),
        "TournamentPhaseGroupSets" => include_str!("../queries/StartGGTournamentPhaseGroupSetsQuery.txt"),
        "TournamentPhases" => include_str!("../queries/StartGGTournamentPhasesQuery.txt"),
        "TournamentSlug" => include_str!("../queries/StartGGTournamentSlugQuery.txt"),
        "TournamentStandings" => include_str!("../queries/StartGGTournamentStandingsQuery.txt"),
        "UserMains" => include_str!("../queries/StartGGUserMainsQuery.txt"),
        "UserProfile" => include_str!("../queries/StartGGUserProfileQuery.txt"),
        "UserSet" => include_str!("../queries/StartGGUserSetQuery.txt"),
        _ => panic!("No start.gg query named {name}"),
    }
}

#[test]
fn queries() {
    assert!(query("TournamentData").contains("query"));
}
