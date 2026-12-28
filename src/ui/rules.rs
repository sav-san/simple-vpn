//! Grouping is local to the view. Edit the complete rule array, even when
//! only one section is expanded.
use super::{
    forms::{button, choose},
    Ui, *,
};
use crate::config::YOUTUBE_DOMAINS;
use std::{collections::BTreeSet, path::PathBuf};

/// The service accepts a complete settings snapshot and can only apply one at
/// a time. While it saves, merge subsequent edits into a single follow-up.
#[derive(Default)]
pub(super) struct Edits {
    sent: Option<V>,
    queued: Option<V>,
}

impl Edits {
    pub(super) fn latest(&self) -> Option<&V> {
        self.queued.as_ref().or(self.sent.as_ref())
    }

    pub(super) fn flush(&mut self, send: &mut SendAction<'_>) {
        if self.sent.is_none() {
            if let Some(next) = self.queued.take() {
                self.sent = Some(next.clone());
                send("options", next);
            }
        }
    }

    pub(super) fn acknowledge(&mut self) {
        self.sent = None;
    }
}

struct Section {
    kind: &'static str,
    title: &'static str,
    icon: &'static str,
    actions: &'static [(&'static str, &'static str)],
}

const SECTIONS: &[Section] = &[
    Section {
        kind: "file",
        title: "Программы",
        icon: "application",
        actions: &[("file", "Файл .exe"), ("processes", "Из процессов")],
    },
    Section {
        kind: "folder",
        title: "Папки",
        icon: "folder",
        actions: &[("folder", "Добавить папку")],
    },
    Section {
        kind: "site",
        title: "Сайты",
        icon: "servers",
        actions: &[("site", "Добавить сайт")],
    },
];

#[derive(Default)]
pub(super) struct Groups {
    open: BTreeSet<&'static str>,
    path: Option<PathBuf>,
}

impl Groups {
    pub(super) fn load(path: PathBuf) -> Self {
        let saved: V = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let open = SECTIONS
            .iter()
            .map(|section| section.kind)
            .filter(|kind| list(&saved).iter().any(|key| key == *kind))
            .collect();
        Self {
            open,
            path: Some(path),
        }
    }

    fn toggle(&mut self, kind: &'static str) -> Result<(), String> {
        if !self.open.remove(kind) {
            self.open.insert(kind);
        }
        if let Some(path) = &self.path {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            crate::channel::atomic(path, &json!(self.open))?;
        }
        Ok(())
    }
}

impl Ui {
    pub(super) fn save_routes(&mut self, next: V, send: &mut SendAction<'_>) {
        self.pending = true;
        self.edits.queued = (self.edits.sent.as_ref() != Some(&next)).then_some(next);
        self.edits.flush(send);
    }

    pub(super) fn routing_groups(
        &mut self,
        ui: &mut egui::Ui,
        state: &V,
        rows: &[V],
        t: Theme,
        send: &mut SendAction<'_>,
    ) {
        const ROW: f32 = 64.;
        for section in SECTIONS {
            let entries = rows.iter().filter(|rule| rule["kind"] == section.kind);
            let count = entries.clone().count();
            let header = band(ui, 48.);
            let hit = ui
                .interact(
                    header,
                    ui.id().with(("rule-group", section.kind)),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand);
            if hit.clicked() && self.rule_groups.toggle(section.kind).is_err() {
                self.notify("Не удалось сохранить состояние списков.");
            }
            let open = self.rule_groups.open.contains(section.kind);
            let reveal = motion(ui.ctx(), hit.id.with("reveal"), open);
            let height = ROW * count as f32 + 54.;
            let panel = if reveal > 0. {
                header.union(band(ui, height * reveal))
            } else {
                header
            };
            if hit.clicked() && open {
                // Reveal the actions if the group fits. For a long list keep
                // its header and first entries in view instead of jumping to the end.
                let mut target = header;
                target.max.y += height;
                if target.height() + 8. <= ui.clip_rect().height() {
                    ui.scroll_to_rect(target.expand2(vec2(0., 4.)), None);
                } else {
                    ui.scroll_to_rect(header, Some(Align::TOP));
                }
            }
            draw_group(
                ui,
                &hit,
                panel,
                (section.icon, section.title),
                count,
                open,
                t,
            );
            ui.add_space(8.);
            if reveal <= 0. {
                continue;
            }

            // Keep rows at their real size. Clip both input and paint to the
            // unfolding section so adjacent headers stay clickable.
            let clip = panel.intersect(ui.clip_rect());
            let mut top = header.bottom();
            for rule in entries {
                let row = bounds(panel.left(), top, panel.width(), ROW);
                top += ROW;
                if !clip.intersects(row) {
                    continue;
                }
                let mut child = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("rule", section.kind, s(&rule["path"])))
                        .max_rect(row),
                );
                child.shrink_clip_rect(clip);
                if !open {
                    child.disable();
                }
                self.rule_row(&mut child, state, rule, t, send);
            }
            let area = bounds(panel.left() + 12., top + 7., panel.width() - 24., 36.);
            if !clip.intersects(area) {
                continue;
            }
            let mut footer = ui.new_child(
                UiBuilder::new()
                    .id_salt(("add-rule", section.kind))
                    .max_rect(area),
            );
            footer.shrink_clip_rect(clip);
            if !open {
                footer.disable();
            }
            let n = section.actions.len() as f32;
            let width = (area.width() + 8.) / n - 8.;
            for (i, &(command, title)) in section.actions.iter().enumerate() {
                let rect = bounds(
                    area.left() + i as f32 * (width + 8.),
                    area.top(),
                    width,
                    area.height(),
                );
                if button(&mut footer, rect, title, "plus", "", t) {
                    self.open(command);
                    self.route = if state["defaultRoute"] == "vpn" {
                        "direct"
                    } else {
                        "vpn"
                    }
                    .to_owned();
                    if command == "processes" {
                        self.processes = V::Null;
                        send("processes", V::Null);
                    }
                }
            }
        }
    }

    fn rule_row(
        &mut self,
        ui: &mut egui::Ui,
        state: &V,
        rule: &V,
        t: Theme,
        send: &mut SendAction<'_>,
    ) {
        let rules = list(&state["rules"]);
        let r = ui.max_rect();
        let path = s(&rule["path"]);
        let site = rule["kind"] == "site";
        let bundle = site && rule["youtube"] == true;
        let group_title;
        let (title, detail) = if bundle {
            group_title = format!("YouTube · {} доменов", YOUTUBE_DOMAINS.len());
            (
                group_title.as_str(),
                "youtube.com · видео, обложки и короткие ссылки",
            )
        } else if site {
            (
                path.strip_prefix("https://").unwrap_or(path),
                "Сайт и все его поддомены",
            )
        } else {
            (
                path.trim_end_matches(['\\', '/'])
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(path),
                path,
            )
        };
        let p = ui.painter();
        p.hline(
            r.left() + 13. ..=r.right() - 13.,
            r.top(),
            Stroke::new(1., t.line),
        );
        let x = r.left() + if r.width() < 390. { 26. } else { 43. };
        let title_rect = bounds(x, r.top() + 7., r.right() - x - 184., 28.);
        let detail_rect = bounds(x, r.top() + 37., r.right() - x - 14., 19.);
        limited(p, title_rect, title, 14., t.text);
        limited(p, detail_rect, detail, 11.5, t.muted);
        for (i, area) in [title_rect, detail_rect].into_iter().enumerate() {
            let hover = ui.interact(area, ui.id().with(("info", i)), Sense::hover());
            if bundle {
                hover.on_hover_text(YOUTUBE_DOMAINS.join("\n"));
            } else {
                hover.on_hover_text(path);
            }
        }
        // Keep the last confirmed row positions until the reply. A previous
        // removal can shift the draft indices or a poll can reorder the rows.
        let Some(index) = rules.iter().position(|v| v["path"] == rule["path"]) else {
            left(
                p,
                r.right_center() - vec2(155., 0.),
                "Удаление…",
                13.,
                t.muted,
            );
            return;
        };
        if let Some(route) = choose(
            ui,
            bounds(r.right() - 175., r.top() + 6., 128., 32.),
            s(&rules[index]["action"]),
            None,
            t,
        ) {
            let mut updated = rules.to_vec();
            updated[index]["action"] = json!(route);
            self.edit_routing(state, "rules", V::Array(updated), send);
        }
        if glyph_button(
            ui,
            bounds(r.right() - 40., r.top() + 6., 30., 32.),
            "close",
            "Удалить правило",
            t,
        ) {
            let mut updated = rules.to_vec();
            updated.remove(index);
            self.edit_routing(state, "rules", V::Array(updated), send);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_open_sections_are_saved_and_corrupt_preferences_are_ignored() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("rule-groups.json");
        let mut groups = Groups::load(path.clone());
        assert!(groups.open.is_empty());
        for key in ["site", "file", "folder", "file"] {
            groups.toggle(key).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"["folder","site"]"#
        );
        assert_eq!(Groups::load(path.clone()).open, groups.open);
        std::fs::write(&path, b"[").unwrap();
        assert!(Groups::load(path).open.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
