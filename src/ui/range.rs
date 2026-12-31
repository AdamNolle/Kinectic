use super::*;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Guide {
    history: VecDeque<(Instant, u16)>,
    fx: f32,
    pub(super) vertical_span: f32,
}

impl Guide {
    pub(super) fn observe(&mut self, now: Instant, distance: Option<u16>, fx: f32) {
        self.fx = fx;
        let Some(mm) = distance.filter(|&d| d > 0) else {
            self.history.clear();
            return;
        };
        if self.history.back().is_some_and(|&(t, last)| {
            now.duration_since(t).as_millis() > 300 || last.abs_diff(mm) > 180
        }) {
            self.history.clear();
        }
        self.history.push_back((now, mm));
        while self
            .history
            .front()
            .is_some_and(|&(t, _)| now.duration_since(t).as_millis() > 550)
        {
            self.history.pop_front();
        }
    }

    fn trend(&self) -> i32 {
        let h = &self.history;
        let n = h.len();
        if n < 4 || h[n - 1].0.duration_since(h[0].0).as_millis() < 230 {
            return 0;
        }
        let count = (n / 3).max(2);
        let mean = |start| {
            h.iter()
                .skip(start)
                .take(count)
                .map(|p| i32::from(p.1))
                .sum::<i32>()
                / count as i32
        };
        let delta = mean(n - count) - mean(0);
        if delta.abs() < (mean(0) / 70).max(25) {
            0
        } else {
            delta
        }
    }

    pub(super) fn show(&self, ui: &mut Ui, settings: Settings, body_scan: bool) {
        let mut range = None;
        let status = if let Some(&(_, mm)) = self.history.back() {
            range = Some(mm);
            if mm < settings.near.saturating_add(50) {
                "Back up slightly"
            } else if mm > settings.far.saturating_sub(50) {
                "Move closer"
            } else {
                match self.trend() {
                    ..=-1 => "Getting closer",
                    1.. => "Moving farther",
                    _ => "In range",
                }
            }
        } else if body_scan {
            "Find the torso"
        } else {
            "No center depth"
        };
        ui.horizontal(|ui| {
            let value =
                range.map_or_else(|| "—".into(), |d| format!("{:.2} m", f32::from(d) / 1000.));
            ui.label(RichText::new(value).font(title(23.)).color(PALE));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(status).size(14.).color(LILAC));
            });
        });
        let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 12.), Sense::hover());
        let line = r.shrink2(vec2(4., 4.));
        ui.painter().rect_filled(line, 2., LINE);
        if let Some(d) = range {
            let x = remap_clamp(
                f32::from(d),
                f32::from(settings.near)..=f32::from(settings.far),
                line.x_range(),
            );
            let center = pos2(x, line.center().y);
            ui.painter()
                .line_segment([line.left_center(), center], Stroke::new(4_f32, ROYAL));
            ui.painter().circle_filled(center, 5., LILAC);
        }
        response.on_hover_text(format!("Depth limits  {}–{} mm. Sample spacing estimates the width of one depth pixel on a flat surface facing the camera. It does not describe measurement accuracy.",settings.near, settings.far));
        if range.is_none() && settings.detail {
            note(
                ui,
                "Center a matte area. Back up slightly or change the viewing angle.",
            );
        }
        if let Some(d) = range.filter(|_| self.fx > 0.) {
            if body_scan && self.vertical_span.is_finite() && self.vertical_span > 0. {
                let height = f32::from(d) * 0.001 * self.vertical_span;
                note(
                    ui,
                    &format!("About {height:.2} m fits vertically at this distance."),
                );
            }
            let target = if body_scan { "Torso" } else { "Center" };
            note(
                ui,
                &format!(
                    "{target}  ·  {:.1} mm per depth pixel",
                    f32::from(d) / self.fx
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn steady_range_jitter_new_targets_and_dropouts_do_not_report_a_sweep() {
        let mut guide = Guide::default();
        let mut now = Instant::now();
        for step in [0_i32, -16, 16] {
            for i in 0..12 {
                let z = 1450 + step * i + if i % 2 == 0 { 7 } else { -7 };
                guide.observe(now, Some(z as u16), 580.);
                now += Duration::from_millis(50);
            }
            assert_eq!(guide.trend().signum(), step.signum());
        }
        guide.observe(now, Some(2800), 580.);
        assert_eq!(guide.trend(), 0);
        guide.observe(now, None, 580.);
        assert!(guide.history.is_empty());
    }
}
