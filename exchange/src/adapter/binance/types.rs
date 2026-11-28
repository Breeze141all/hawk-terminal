use super::{calc_qty, exchange_from_market_type};
use crate::adapter::AdapterError;
use crate::{
    Kline, MarketKind, Price, SizeUnit, Ticker, de_string_to_f32,
    depth::{DeOrder, DepthPayload},
    volume_size_unit,
};
use serde::Deserialize;
use sonic_rs::FastStr;

#[derive(Deserialize, Clone)]
pub struct FetchedPerpDepth {
    #[serde(rename = "lastUpdateId")]
    pub(super) update_id: u64,
    #[serde(rename = "T")]
    pub(super) time: u64,
    #[serde(rename = "bids")]
    pub(super) bids: Vec<DeOrder>,
    #[serde(rename = "asks")]
    pub(super) asks: Vec<DeOrder>,
}

#[derive(Deserialize, Clone)]
pub struct FetchedSpotDepth {
    #[serde(rename = "lastUpdateId")]
    pub(super) update_id: u64,
    #[serde(rename = "bids")]
    pub(super) bids: Vec<DeOrder>,
    #[serde(rename = "asks")]
    pub(super) asks: Vec<DeOrder>,
}

#[derive(Deserialize, Debug, Clone)]
pub(super) struct SonicKline {
    #[serde(rename = "t")]
    pub(super) time: u64,
    #[serde(rename = "o", deserialize_with = "de_string_to_f32")]
    pub(super) open: f32,
    #[serde(rename = "h", deserialize_with = "de_string_to_f32")]
    pub(super) high: f32,
    #[serde(rename = "l", deserialize_with = "de_string_to_f32")]
    pub(super) low: f32,
    #[serde(rename = "c", deserialize_with = "de_string_to_f32")]
    pub(super) close: f32,
    #[serde(rename = "v", deserialize_with = "de_string_to_f32")]
    pub(super) volume: f32,
    #[serde(rename = "V", deserialize_with = "de_string_to_f32")]
    pub(super) taker_buy_base_asset_volume: f32,
    #[serde(rename = "i")]
    pub(super) interval: String,
}

#[derive(Deserialize, Debug, Clone)]
pub(super) struct SonicKlineWrap {
    #[serde(rename = "s")]
    pub(super) symbol: String,
    #[serde(rename = "k")]
    pub(super) kline: SonicKline,
}

#[derive(Deserialize, Debug)]
pub(super) struct SonicTrade {
    #[serde(rename = "T")]
    pub(super) time: u64,
    #[serde(rename = "p", deserialize_with = "de_string_to_f32")]
    pub(super) price: f32,
    #[serde(rename = "q", deserialize_with = "de_string_to_f32")]
    pub(super) qty: f32,
    #[serde(rename = "m")]
    pub(super) is_sell: bool,
}
pub(super) enum SonicDepth {
    Spot(SpotDepth),
    Perp(PerpDepth),
}

#[derive(Deserialize)]
pub(super) struct SpotDepth {
    #[serde(rename = "E")]
    pub(super) time: u64,
    #[serde(rename = "U")]
    pub(super) first_id: u64,
    #[serde(rename = "u")]
    pub(super) final_id: u64,
    #[serde(rename = "b")]
    pub(super) bids: Vec<DeOrder>,
    #[serde(rename = "a")]
    pub(super) asks: Vec<DeOrder>,
}

#[derive(Deserialize)]
pub(super) struct PerpDepth {
    #[serde(rename = "T")]
    pub(super) time: u64,
    #[serde(rename = "U")]
    pub(super) first_id: u64,
    #[serde(rename = "u")]
    pub(super) final_id: u64,
    #[serde(rename = "pu")]
    pub(super) prev_final_id: u64,
    #[serde(rename = "b")]
    pub(super) bids: Vec<DeOrder>,
    #[serde(rename = "a")]
    pub(super) asks: Vec<DeOrder>,
}

pub(super) enum StreamData {
    Trade(SonicTrade),
    Depth(SonicDepth),
    Kline(Ticker, SonicKline),
}

pub(super) enum StreamWrapper {
    Trade,
    Depth,
    Kline,
}

impl StreamWrapper {
    fn from_stream_type(stream_type: &FastStr) -> Option<Self> {
        stream_type
            .split('@')
            .nth(1)
            .and_then(|after_at| match after_at {
                s if s.starts_with("de") => Some(StreamWrapper::Depth),
                s if s.starts_with("ag") => Some(StreamWrapper::Trade),
                s if s.starts_with("kl") => Some(StreamWrapper::Kline),
                _ => None,
            })
    }
}

pub(super) fn feed_de(slice: &[u8], market: MarketKind) -> Result<StreamData, AdapterError> {
    let exchange = exchange_from_market_type(market);

    let mut stream_type: Option<StreamWrapper> = None;
    let iter: sonic_rs::ObjectJsonIter = sonic_rs::to_object_iter(slice);

    for elem in iter {
        let (k, v) = elem.map_err(|e| AdapterError::ParseError(e.to_string()))?;

        if k == "stream" {
            if let Some(s) = StreamWrapper::from_stream_type(&v.as_raw_faststr()) {
                stream_type = Some(s);
            }
        } else if k == "data" {
            match stream_type {
                Some(StreamWrapper::Trade) => {
                    let trade: SonicTrade = sonic_rs::from_str(&v.as_raw_faststr())
                        .map_err(|e| AdapterError::ParseError(e.to_string()))?;

                    return Ok(StreamData::Trade(trade));
                }
                Some(StreamWrapper::Depth) => match market {
                    MarketKind::Spot => {
                        let depth: SpotDepth = sonic_rs::from_str(&v.as_raw_faststr())
                            .map_err(|e| AdapterError::ParseError(e.to_string()))?;

                        return Ok(StreamData::Depth(SonicDepth::Spot(depth)));
                    }
                    MarketKind::LinearPerps | MarketKind::InversePerps => {
                        let depth: PerpDepth = sonic_rs::from_str(&v.as_raw_faststr())
                            .map_err(|e| AdapterError::ParseError(e.to_string()))?;

                        return Ok(StreamData::Depth(SonicDepth::Perp(depth)));
                    }
                },
                Some(StreamWrapper::Kline) => {
                    let kline_wrap: SonicKlineWrap = sonic_rs::from_str(&v.as_raw_faststr())
                        .map_err(|e| AdapterError::ParseError(e.to_string()))?;

                    return Ok(StreamData::Kline(
                        Ticker::new(&kline_wrap.symbol, exchange),
                        kline_wrap.kline,
                    ));
                }
                _ => {
                    log::error!("Unknown stream type");
                }
            }
        } else {
            log::error!("Unknown data: {:?}", k);
        }
    }

    Err(AdapterError::ParseError(
        "Failed to parse ws data".to_string(),
    ))
}

pub(super) fn new_depth_cache(depth: &SonicDepth, contract_size: Option<f32>) -> DepthPayload {
    let (time, final_id, bids, asks) = match depth {
        SonicDepth::Spot(de) => (de.time, de.final_id, &de.bids, &de.asks),
        SonicDepth::Perp(de) => (de.time, de.final_id, &de.bids, &de.asks),
    };

    let size_in_quote_ccy = volume_size_unit() == SizeUnit::Quote;

    DepthPayload {
        last_update_id: final_id,
        time,
        bids: bids
            .iter()
            .map(|x| DeOrder {
                price: x.price,
                qty: calc_qty(x.qty, x.price, contract_size, size_in_quote_ccy),
            })
            .collect(),
        asks: asks
            .iter()
            .map(|x| DeOrder {
                price: x.price,
                qty: calc_qty(x.qty, x.price, contract_size, size_in_quote_ccy),
            })
            .collect(),
    }
}

// One Binance kline array, parsed positionally: every element needs a field even when the
// close time, quote volume, trade count or taker quote volume (6, 7, 8, 10, 11) go unread.
#[derive(Deserialize, Debug, Clone)]
#[allow(dead_code)]
pub(super) struct FetchedKlines(
    pub(super) u64,
    #[serde(deserialize_with = "de_string_to_f32")] pub(super) f32,
    #[serde(deserialize_with = "de_string_to_f32")] pub(super) f32,
    #[serde(deserialize_with = "de_string_to_f32")] pub(super) f32,
    #[serde(deserialize_with = "de_string_to_f32")] pub(super) f32,
    #[serde(deserialize_with = "de_string_to_f32")] pub(super) f32,
    pub(super) u64,
    pub(super) String,
    pub(super) u32,
    #[serde(deserialize_with = "de_string_to_f32")] pub(super) f32,
    pub(super) String,
    pub(super) String,
);

impl From<FetchedKlines> for Kline {
    fn from(fetched: FetchedKlines) -> Self {
        let sell_volume = fetched.5 - fetched.9;

        Self {
            time: fetched.0,
            open: Price::from_f32(fetched.1),
            high: Price::from_f32(fetched.2),
            low: Price::from_f32(fetched.3),
            close: Price::from_f32(fetched.4),
            volume: crate::VolumeSplit::BuySell {
                buy: f64::from(fetched.9),
                sell: f64::from(sell_volume),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeOpenInterest {
    #[serde(rename = "timestamp")]
    pub(super) time: u64,
    #[serde(rename = "sumOpenInterest", deserialize_with = "de_string_to_f32")]
    pub(super) sum: f32,
}

#[derive(Debug, Deserialize)]
pub(super) struct DeFundingRate {
    #[serde(rename = "fundingTime")]
    pub(super) funding_time: u64,
    #[serde(rename = "fundingRate", deserialize_with = "de_string_to_f32")]
    pub(super) funding_rate: f32,
}
