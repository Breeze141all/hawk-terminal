use super::super::{Chart, indicator};
use super::KlineChart;
use data::chart::indicator::{Indicator, KlineIndicator};
use exchange::OpenInterest as OIData;

impl KlineChart {
    pub fn insert_open_interest(&mut self, req_id: Option<uuid::Uuid>, oi_data: &[OIData]) {
        if let Some(req_id) = req_id {
            if oi_data.is_empty() {
                self.request_handler
                    .mark_failed(req_id, "No data received".to_string());
            } else {
                self.request_handler.mark_completed(req_id);
            }
        }

        for indi in self.indicators.values_mut().flatten() {
            indi.on_open_interest(oi_data);
        }

        self.liquidation_heatmap
            .add_open_interest(oi_data.iter().map(|oi| (oi.time, oi.value)));
        if self.liquidation_heatmap.config.oi_weighting {
            self.rebuild_liquidation_heatmap();
            self.invalidate(None);
        }
    }

    pub fn insert_funding_rates(
        &mut self,
        req_id: Option<uuid::Uuid>,
        rates: &[exchange::FundingRate],
    ) {
        if let Some(req_id) = req_id {
            if rates.is_empty() {
                self.request_handler
                    .mark_failed(req_id, "No funding rate data received".to_string());
            } else {
                self.request_handler.mark_completed(req_id);
            }
        }

        if let Some(indi) = self.indicators[KlineIndicator::MarketPulse].as_mut() {
            indi.on_funding_rates(rates);
        }
    }

    pub fn insert_spot_klines(
        &mut self,
        req_id: Option<uuid::Uuid>,
        klines: &[exchange::SpotKline],
    ) {
        if let Some(req_id) = req_id {
            if klines.is_empty() {
                self.request_handler
                    .mark_failed(req_id, "No spot kline data received".to_string());
            } else {
                self.request_handler.mark_completed(req_id);
            }
        }

        if let Some(indi) = self.indicators[KlineIndicator::MarketPulse].as_mut() {
            indi.on_spot_klines(klines);
        }
        if let Some(indi) = self.indicators[KlineIndicator::CvdDivergence].as_mut() {
            indi.on_spot_klines(klines);
        }
    }

    pub fn insert_net_oi_data(
        &mut self,
        req_id: Option<uuid::Uuid>,
        data: &[exchange::NetOiDataPoint],
    ) {
        if let Some(req_id) = req_id {
            if data.is_empty() {
                self.request_handler
                    .mark_failed(req_id, "No Net OI data received".to_string());
            } else {
                self.request_handler.mark_completed(req_id);
            }
        }

        if let Some(indi) = self.indicators[KlineIndicator::NetOi].as_mut() {
            indi.on_net_oi_data(data);
        }
    }

    pub fn insert_depth(&mut self, time: u64, depth: &exchange::depth::Depth) {
        if let Some(indi) = self.indicators[KlineIndicator::DepthImbalance].as_mut() {
            indi.on_depth(time, depth);
        }
    }

    pub fn active_panel_indicators_count(&self) -> usize {
        let market = self.chart.ticker_info.market_type();
        let builtin_count = self
            .indicators
            .iter()
            .filter(|(kind, val)| {
                kind.is_panel()
                    && (*kind != KlineIndicator::RollingVwap || self.config.rolling_vwap_show_panel)
                    && (*kind != KlineIndicator::Volume || self.config.volume_show_panel)
                    && (*kind != KlineIndicator::Cvd || self.config.cvd_show_panel)
                    && (*kind != KlineIndicator::OpenInterest
                        || self.config.open_interest_show_panel)
                    && (*kind != KlineIndicator::Vwap || self.config.vwap_show_panel)
                    && (*kind != KlineIndicator::CvdDivergence
                        || self.config.cvd_divergence_show_panel)
                    && KlineIndicator::for_market(market).contains(kind)
                    && val.is_some()
            })
            .count();
        let script_count = self
            .indicator_instances
            .instances()
            .iter()
            .filter(|inst| {
                let def = inst.kind.definition();
                inst.effective_attachment_mode()
                    == data::chart::kline::indicators::IndicatorAttachmentMode::Panel
                    && (def.supported_markets.is_empty() || def.supported_markets.contains(&market))
            })
            .count();
        builtin_count + script_count
    }

    pub fn recalculate_scripted_indicators(&mut self) {
        let active_ids = self
            .indicator_instances
            .instances()
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>();
        if active_ids.is_empty() {
            return;
        }
        for id in &active_ids {
            self.script_panel_caches.entry(*id).or_default();
        }
        let min_tick = Some(self.chart.tick_size.to_f32_lossy() as f64);
        let frames = data::chart::kline::indicators::plot_data_to_indicator_frames(
            &self.data_source,
            None,
            min_tick,
            true,
        );
        self.indicator_host
            .recalculate(&active_ids, &self.indicator_instances, &frames);
    }

    pub fn recalculate_scripted_indicators_replay(&mut self) {
        let active_ids = self
            .indicator_instances
            .instances()
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>();
        if active_ids.is_empty() {
            return;
        }
        let cutoff = self
            .replay
            .as_ref()
            .filter(|r| r.active)
            .map(|r| r.cutoff_time)
            .unwrap_or(0);
        let min_tick = Some(self.chart.tick_size.to_f32_lossy() as f64);
        let mut frames = data::chart::kline::indicators::plot_data_to_indicator_frames(
            &self.data_source,
            None,
            min_tick,
            true,
        );
        if cutoff > 0 {
            frames.retain(|f| (f.time as u64) <= cutoff);
        }
        self.indicator_host
            .recalculate(&active_ids, &self.indicator_instances, &frames);
    }

    fn sync_panel_splits(&mut self, prev_panel_count: usize) {
        let current_panel_count = self.active_panel_indicators_count();
        if prev_panel_count != current_panel_count {
            if current_panel_count == 0 {
                self.chart.layout.splits.clear();
            } else {
                let main_split = self.chart.layout.splits.first().copied().unwrap_or(0.8);
                self.chart.layout.splits = data::util::calc_panel_splits(
                    main_split,
                    current_panel_count,
                    Some(prev_panel_count),
                );
            }
        }
    }

    pub fn add_scripted_indicator(
        &mut self,
        kind: data::chart::kline::indicators::registry::IndicatorId,
    ) -> data::chart::kline::indicators::IndicatorInstanceId {
        let prev_panel_count = self.active_panel_indicators_count();
        let id = self.indicator_instances.create(kind);
        self.script_panel_caches.entry(id).or_default();
        self.recalculate_scripted_indicators();
        self.sync_panel_splits(prev_panel_count);
        self.invalidate_all();
        id
    }

    pub fn remove_scripted_indicator(
        &mut self,
        id: data::chart::kline::indicators::IndicatorInstanceId,
    ) -> bool {
        let prev_panel_count = self.active_panel_indicators_count();
        let instances = self
            .indicator_instances
            .instances()
            .iter()
            .filter(|i| i.id != id)
            .cloned()
            .collect();
        self.indicator_instances =
            data::chart::kline::indicators::IndicatorInstanceStore::from_instances(
                instances,
                self.chart.basis,
            );
        self.script_panel_caches.remove(&id);
        self.recalculate_scripted_indicators();
        self.sync_panel_splits(prev_panel_count);
        self.invalidate_all();
        true
    }

    pub fn set_scripted_indicator_attachment(
        &mut self,
        id: data::chart::kline::indicators::IndicatorInstanceId,
        mode: Option<data::chart::kline::indicators::IndicatorAttachmentMode>,
    ) -> bool {
        let prev_panel_count = self.active_panel_indicators_count();
        let mut modified = false;
        let mut instances = self.indicator_instances.instances().to_vec();
        for inst in &mut instances {
            if inst.id == id {
                inst.attachment_override = mode;
                modified = true;
                break;
            }
        }
        if modified {
            self.indicator_instances =
                data::chart::kline::indicators::IndicatorInstanceStore::from_instances(
                    instances,
                    self.chart.basis,
                );
            self.sync_panel_splits(prev_panel_count);
            self.invalidate_all();
        }
        modified
    }

    pub fn toggle_indicator(&mut self, indicator: KlineIndicator) {
        let prev_panel_count = self.active_panel_indicators_count();

        if self.indicators[indicator].is_some() {
            self.indicators[indicator] = None;
            if self.expanded_indicator == Some(indicator) {
                self.expanded_indicator = None;
            }
            if indicator == KlineIndicator::LiquidationHeatmap {
                self.liquidation_heatmap.config.enabled = false;
                self.liquidation_heatmap.clear();
            }
        } else {
            let mut box_indi = indicator::kline::make_empty(indicator);
            if indicator == KlineIndicator::PositionFlow
                && let Some(any) = box_indi.as_any_mut()
                && let Some(pf) = any.downcast_mut::<crate::chart::indicator::kline::position_flow::PositionFlowIndicator>()
            {
                pf.set_colors(self.config.position_flow_colors);
            }
            if indicator == KlineIndicator::RollingVwap
                && let Some(any) = box_indi.as_any_mut()
                && let Some(rv) = any.downcast_mut::<crate::chart::indicator::kline::rolling_vwap::RollingVwapIndicator>()
            {
                rv.set_colors(self.config.rolling_vwap_colors);
                rv.set_window_hours(self.config.rolling_vwap_window_hours, &self.data_source);
            }
            if indicator == KlineIndicator::LiquidationHeatmap {
                self.liquidation_heatmap.config.enabled = true;
                self.rebuild_liquidation_heatmap();
            }
            crate::chart::indicator::kline::apply_chart_config(box_indi.as_mut(), &self.config);
            box_indi.rebuild_from_source(&self.data_source);
            self.indicators[indicator] = Some(box_indi);
        }

        self.invalidate(None);

        self.sync_panel_splits(prev_panel_count);
    }

    pub fn toggle_indicator_settings(&mut self, indicator: KlineIndicator) {
        if self.expanded_indicator == Some(indicator) {
            self.expanded_indicator = None;
        } else {
            self.expanded_indicator = Some(indicator);
        }
    }

    pub fn config(&self) -> data::chart::kline::Config {
        self.config
    }

    pub fn set_visual_config(&mut self, config: data::chart::kline::Config) {
        let prev_panel_count = self.active_panel_indicators_count();
        self.config = config;
        data::chart::kline::set_user_default_kline_config(config);

        let current_panel_count = self.active_panel_indicators_count();
        if prev_panel_count != current_panel_count {
            if current_panel_count == 0 {
                self.chart.layout.splits.clear();
            } else {
                let main_split = self.chart.layout.splits.first().copied().unwrap_or(0.8);
                self.chart.layout.splits = data::util::calc_panel_splits(
                    main_split,
                    current_panel_count,
                    Some(prev_panel_count),
                );
            }
        }

        if let Some(indi) = self.indicators[KlineIndicator::PositionFlow].as_mut()
            && let Some(any) = indi.as_any_mut()
            && let Some(pf) = any.downcast_mut::<crate::chart::indicator::kline::position_flow::PositionFlowIndicator>()
        {
            pf.set_colors(config.position_flow_colors);
        }

        if let Some(indi) = self.indicators[KlineIndicator::RollingVwap].as_mut()
            && let Some(any) = indi.as_any_mut()
            && let Some(rv) = any
                .downcast_mut::<crate::chart::indicator::kline::rolling_vwap::RollingVwapIndicator>(
                )
        {
            rv.set_colors(config.rolling_vwap_colors);
            rv.set_window_hours(config.rolling_vwap_window_hours, &self.data_source);
        }

        for indi in self.indicators.values_mut().flatten() {
            crate::chart::indicator::kline::apply_chart_config(indi.as_mut(), &config);
        }

        if self.liquidation_heatmap.config.oi_weighting != config.liq_weight_by_oi {
            self.liquidation_heatmap.config.oi_weighting = config.liq_weight_by_oi;
            self.rebuild_liquidation_heatmap();
        }

        self.invalidate(None);
    }
}
