//! Decides what data an indicator that lives on extra downloads still needs.

use super::FetchCtx;
use exchange::fetcher::FetchRange;

/// Spot candles Binance returns per request.
const SPOT_PAGE: u64 = 500;

/// Hands out one of several needed ranges per call, in turns.
///
/// The request handler silently holds back a range it has just asked for, so always offering
/// the same one first would keep the others from ever being requested.
#[derive(Default)]
pub struct Rotation {
    turn: usize,
}

impl Rotation {
    pub fn pick<const N: usize>(
        &mut self,
        candidates: [Option<FetchRange>; N],
    ) -> Option<FetchRange> {
        (0..N).find_map(|step| {
            let index = (self.turn + step) % N;
            let range = candidates[index]?;
            self.turn = index + 1;
            Some(range)
        })
    }
}

/// Spot candles missing around `have`, the first and last candle already loaded:
/// `[newer, older]`.
///
/// The newer range always reaches back over the last loaded candle, because it was still
/// forming when it was downloaded.
pub fn missing_spot_ranges(have: Option<(u64, u64)>, ctx: &FetchCtx) -> [Option<FetchRange>; 2] {
    missing_ranges(
        have,
        ctx.timeframe.to_milliseconds().max(1),
        ctx.visible_earliest,
        ctx.prefetch_earliest,
        ctx.kline_latest,
    )
    .map(|range| range.map(|(from, to)| FetchRange::SpotKline(from, to)))
}

fn missing_ranges(
    have: Option<(u64, u64)>,
    timeframe_ms: u64,
    visible_earliest: u64,
    prefetch_earliest: u64,
    kline_latest: u64,
) -> [Option<(u64, u64)>; 2] {
    if kline_latest == 0 || prefetch_earliest >= kline_latest {
        return [None, None];
    }
    let page = (SPOT_PAGE - 1) * timeframe_ms;

    let Some((first, last)) = have else {
        let from = prefetch_earliest.max(kline_latest.saturating_sub(page));
        return [Some((from, kline_latest)), None];
    };

    let newer = (last <= kline_latest).then(|| (last.saturating_sub(timeframe_ms), kline_latest));
    let older = (visible_earliest < first && prefetch_earliest < first)
        .then(|| (prefetch_earliest.max(first.saturating_sub(page)), first));
    [newer, older]
}

#[cfg(test)]
mod tests {
    use super::*;

    const TF: u64 = 60_000;

    #[test]
    fn test_first_request_covers_the_view_within_one_page() {
        let latest = 10_000 * TF;
        assert_eq!(
            missing_ranges(None, TF, latest - 50 * TF, latest - 100 * TF, latest),
            [Some((latest - 100 * TF, latest)), None]
        );
        assert_eq!(
            missing_ranges(None, TF, latest - 900 * TF, latest - 1_800 * TF, latest),
            [Some((latest - 499 * TF, latest)), None]
        );
        assert_eq!(missing_ranges(None, TF, 0, 0, 0), [None, None]);
    }

    #[test]
    fn test_loaded_series_keeps_following_the_chart() {
        let latest = 10_000 * TF;
        let first = latest - 100 * TF;
        let [newer, older] = missing_ranges(
            Some((first, latest)),
            TF,
            first,
            first - TF,
            latest + 3 * TF,
        );
        assert_eq!(newer, Some((latest - TF, latest + 3 * TF)));
        assert_eq!(older, None);
    }

    #[test]
    fn test_scrolling_back_loads_older_candles_next_to_the_loaded_ones() {
        let latest = 10_000 * TF;
        let first = latest - 100 * TF;
        let [_, older] = missing_ranges(
            Some((first, latest)),
            TF,
            first - 1_000 * TF,
            first - 2_000 * TF,
            latest,
        );
        assert_eq!(older, Some((first - 499 * TF, first)));
    }

    #[test]
    fn test_rotation_offers_every_needed_range() {
        let a = FetchRange::SpotKline(1, 2);
        let b = FetchRange::FundingRate(3, 4);
        let mut rotation = Rotation::default();
        let picked: Vec<_> = (0..4)
            .map(|_| rotation.pick([Some(a), None, Some(b)]))
            .collect();
        assert_eq!(picked, [Some(a), Some(b), Some(a), Some(b)]);
        assert_eq!(rotation.pick([None, None]), None);
    }
}
