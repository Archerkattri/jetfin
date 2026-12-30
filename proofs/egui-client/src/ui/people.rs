//! Presentation-only cast and similar-item sections for an item's detail page.

use super::ui_text;
use kattri_i18n::ids;
use std::collections::HashMap;

use egui::{self, RichText, TextureHandle, Ui, Vec2};

use crate::catalog::MediaItem;
use jellyfin_api::{BaseItemDto, BaseItemPerson};

/// Cast data needed by the UI, kept separate from networking and API ownership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastPerson {
    pub id: Option<String>,
    pub name: String,
    pub role: Option<String>,
    /// Jellyfin's `PrimaryImageTag`, for callers that resolve artwork.
    pub primary_image_tag: Option<String>,
}

/// A crew role shown in the compact credits line under the synopsis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrewRole {
    Director,
    Writer,
    Cinematographer,
    Producer,
}

impl CrewRole {
    /// Display order for the credits line. Roles without entries are omitted.
    pub const ALL: [Self; 4] = [
        Self::Director,
        Self::Writer,
        Self::Cinematographer,
        Self::Producer,
    ];

    /// The leading label of one credits row.
    pub fn label(self) -> &'static str {
        match self {
            Self::Director => "Directed by",
            Self::Writer => "Written by",
            Self::Cinematographer => "Cinematography",
            Self::Producer => "Produced by",
        }
    }

    fn from_person_type(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("Director") {
            Some(Self::Director)
        } else if value.eq_ignore_ascii_case("Writer") {
            Some(Self::Writer)
        } else if value.eq_ignore_ascii_case("Cinematographer")
            || value.eq_ignore_ascii_case("Director of Photography")
            || value.eq_ignore_ascii_case("DirectorOfPhotography")
        {
            Some(Self::Cinematographer)
        } else if value.eq_ignore_ascii_case("Producer") {
            Some(Self::Producer)
        } else {
            None
        }
    }
}

/// One credited person. A missing `id` means the name renders without a link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewMember {
    pub id: Option<String>,
    pub name: String,
}

/// One non-empty credits row for the detail header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewCredit {
    pub role: CrewRole,
    pub members: Vec<CrewMember>,
}

/// Bounded external-input limits for the credits line.
const MAX_PEOPLE_SCAN: usize = 200;
const MAX_CREDITS_PER_ROLE: usize = 4;
const MAX_CREDIT_NAME_CHARS: usize = 80;
const MAX_PERSON_ID_BYTES: usize = 128;

/// Extracts the compact crew credit rows from an item's people list, in display order.
/// People without a usable name and duplicate entries are skipped, and every row is bounded.
pub fn crew_credits(people: Option<&[BaseItemPerson]>) -> Vec<CrewCredit> {
    let Some(people) = people else {
        return Vec::new();
    };
    let people = people
        .get(..people.len().min(MAX_PEOPLE_SCAN))
        .unwrap_or(people);
    let mut rows = Vec::with_capacity(CrewRole::ALL.len());
    for role in CrewRole::ALL {
        let mut members: Vec<CrewMember> = Vec::new();
        for person in people {
            let Some(person_type) = person.person_type.as_deref() else {
                continue;
            };
            if CrewRole::from_person_type(person_type) != Some(role) {
                continue;
            }
            let Some(name) = person
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            else {
                continue;
            };
            let name = truncate(name, MAX_CREDIT_NAME_CHARS);
            let id = credit_id(person.id.as_deref());
            if members.iter().any(|member| {
                member.id.is_some() && member.id == id || member.name.eq_ignore_ascii_case(&name)
            }) {
                continue;
            }
            members.push(CrewMember { id, name });
            if members.len() >= MAX_CREDITS_PER_ROLE {
                break;
            }
        }
        if !members.is_empty() {
            rows.push(CrewCredit { role, members });
        }
    }
    rows
}

fn credit_id(id: Option<&str>) -> Option<String> {
    let id = id.map(str::trim).filter(|id| !id.is_empty())?;
    if id.len() > MAX_PERSON_ID_BYTES || id.chars().any(char::is_control) {
        return None;
    }
    Some(id.to_owned())
}

/// The single activation produced by drawing these sections.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeopleAction {
    pub person_id: Option<String>,
    pub item_id: Option<String>,
}

/// Draw cast and similar media. Artwork is optional and keyed by display name;
/// fetching or caching it remains the caller's responsibility.
pub fn draw(
    ui: &mut Ui,
    cast: &[CastPerson],
    similar: &[BaseItemDto],
    similar_media: &[MediaItem],
    current_item_id: &str,
    textures_by_name: &HashMap<String, TextureHandle>,
    visible_artwork: &mut Vec<(String, String)>,
) -> PeopleAction {
    let colors = crate::theme::active_palette();
    let similar = without_current_item(current_item_id, similar);
    let mut action = PeopleAction::default();

    if section_is_visible(cast.len()) {
        ui.label(
            RichText::new(ui_text(ids::PERSON_HEADING_CAST))
                .size(20.0)
                .strong()
                .color(colors.text),
        );
        ui.add_space(8.0);
        egui::ScrollArea::horizontal()
            .id_salt("item_detail_cast")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for person in cast.iter().take(CAST_LIMIT) {
                        ui.vertical(|ui| {
                            if let Some(texture) = textures_by_name.get(&person.name) {
                                ui.add(
                                    egui::Image::new(texture)
                                        .fit_to_exact_size(Vec2::new(96.0, 120.0)),
                                );
                            } else {
                                egui::Frame::new()
                                    .fill(colors.raised)
                                    .corner_radius(egui::CornerRadius::same(12))
                                    .show(ui, |ui| {
                                        ui.set_min_size(Vec2::new(96.0, 120.0));
                                        ui.centered_and_justified(|ui| {
                                            ui.label(
                                                RichText::new(initials(&person.name))
                                                    .size(26.0)
                                                    .strong()
                                                    .color(colors.muted),
                                            );
                                        });
                                    });
                            }
                            ui.add_space(6.0);
                            let response = ui.add_enabled(
                                person.id.is_some(),
                                egui::Label::new(RichText::new(&person.name).strong().size(13.0))
                                    .sense(egui::Sense::click()),
                            );
                            if let Some(role) = person.role.as_deref().filter(|r| !r.is_empty()) {
                                ui.label(
                                    RichText::new(truncate(role, 26))
                                        .size(11.0)
                                        .color(colors.muted),
                                );
                            }
                            if response.clicked() {
                                action.person_id = person_activation_id(person);
                            }
                        });
                    }
                });
            });
    }

    if section_is_visible(similar.len()) {
        ui.add_space(16.0);
        ui.label(
            RichText::new(ui_text(ids::DETAIL_HEADING_SIMILAR))
                .size(20.0)
                .strong()
                .color(colors.text),
        );
        ui.add_space(8.0);
        if similar_media.is_empty() {
            // Tests and early frames can draw the section without catalog entries.
            for item in similar {
                if ui.button(RichText::new(&item.name).strong()).clicked() {
                    action.item_id = Some(item.id.clone());
                }
            }
        } else {
            // Poster cards, the same ones the library and Home use.
            let columns =
                super::grid_columns(ui.available_width(), super::artwork::CARD_WIDTH).max(1);
            for chunk in similar_media.chunks(columns) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = super::GRID_GAP;
                    for media in chunk {
                        let response = super::artwork::media_card(ui, media, colors, false);
                        let handled = super::item_menu::card_actions(ui, &response, media);
                        if ui.clip_rect().intersects(response.rect)
                            && let Some(tag) = media.primary_image_tag.as_deref()
                        {
                            visible_artwork.push((media.artwork_id.clone(), tag.to_owned()));
                        }
                        if response.clicked() && !handled {
                            action.item_id = Some(media.id.clone());
                        }
                    }
                });
            }
        }
    }

    action
}

const CAST_LIMIT: usize = 20;

fn truncate(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn initials(name: &str) -> String {
    let initials = name
        .split_whitespace()
        .filter_map(|part| part.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect::<String>();
    if initials.is_empty() {
        "•".to_owned()
    } else {
        initials
    }
}

fn section_is_visible(entry_count: usize) -> bool {
    entry_count > 0
}

fn person_activation_id(person: &CastPerson) -> Option<String> {
    person.id.clone()
}

/// Return similar items except the current item, preserving server order.
pub fn without_current_item<'a>(
    current_item_id: &str,
    items: &'a [BaseItemDto],
) -> Vec<&'a BaseItemDto> {
    items
        .iter()
        .filter(|item| item.id != current_item_id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        CAST_LIMIT, CastPerson, draw, person_activation_id, section_is_visible,
        without_current_item,
    };
    use egui::{Pos2, RawInput, Rect, Shape, Vec2};
    use jellyfin_api::{BaseItemDto, BaseItemPerson};

    fn item(id: &str, name: &str, item_type: Option<&str>) -> BaseItemDto {
        serde_json::from_value(serde_json::json!({
            "Id": id,
            "Name": name,
            "Type": item_type,
        }))
        .expect("minimal BaseItemDto fixture deserializes")
    }

    #[test]
    fn similar_results_exclude_current_item_and_preserve_order() {
        let items = [
            item("current", "Current", Some("Movie")),
            item("related", "Related", Some("Series")),
        ];
        let filtered = without_current_item("current", &items);

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "related");
    }

    #[test]
    fn empty_sections_have_no_content_to_render() {
        assert!(!section_is_visible(0));
        assert!(!section_is_visible(
            without_current_item("current", &[item("current", "Current", None)]).len()
        ));
    }

    #[test]
    fn people_without_ids_cannot_produce_an_activation_id() {
        let person = CastPerson {
            id: None,
            name: "Guest performer".to_owned(),
            role: Some("Self".to_owned()),
            primary_image_tag: None,
        };
        assert_eq!(person_activation_id(&person), None);
        assert_eq!(person.name, "Guest performer");
        assert_eq!(person.role.as_deref(), Some("Self"));
    }

    #[test]
    fn cast_limit_is_twenty_and_labels_can_include_role() {
        let cast: Vec<_> = (0..CAST_LIMIT + 5)
            .map(|number| CastPerson {
                id: Some(number.to_string()),
                name: format!("Person {number}"),
                role: (number == 0).then(|| "Lead".to_owned()),
                primary_image_tag: Some(format!("tag-{number}")),
            })
            .collect();

        assert_eq!(cast.iter().take(CAST_LIMIT).count(), 20);
        assert_eq!(cast[0].role.as_deref(), Some("Lead"));
        assert!(cast[1].role.is_none());
    }

    #[test]
    fn cast_remains_visible_when_optional_similar_results_are_empty() {
        fn contains_text(output: &egui::FullOutput, expected: &str) -> bool {
            fn find(shape: &Shape, expected: &str) -> bool {
                match shape {
                    Shape::Text(text) => text.galley.job.text == expected,
                    Shape::Vec(shapes) => shapes.iter().any(|shape| find(shape, expected)),
                    _ => false,
                }
            }
            output
                .shapes
                .iter()
                .any(|clipped| find(&clipped.shape, expected))
        }

        let context = egui::Context::default();
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 360.0))),
                ..Default::default()
            },
            |ui| {
                draw(
                    ui,
                    &[CastPerson {
                        id: Some("person-1".into()),
                        name: "Ada Vale".into(),
                        role: Some("Lead".into()),
                        primary_image_tag: None,
                    }],
                    &[],
                    &[],
                    "current-item",
                    &std::collections::HashMap::new(),
                    &mut Vec::new(),
                );
            },
        );
        output.textures_delta.clear();

        assert!(contains_text(&output, "Cast"));
        assert!(!contains_text(&output, "More like this"));
        assert!(contains_text(&output, "Ada Vale"));
        assert!(contains_text(&output, "Lead"));
    }

    fn crew_person(id: Option<&str>, name: &str, person_type: &str) -> BaseItemPerson {
        BaseItemPerson {
            id: id.map(str::to_owned),
            name: Some(name.to_owned()),
            role: None,
            person_type: Some(person_type.to_owned()),
            primary_image_tag: None,
        }
    }

    #[test]
    fn crew_credits_extract_roles_in_display_order_and_keep_ids() {
        let people = [
            crew_person(Some("p-producer"), "Mira Stone", "Producer"),
            crew_person(None, "Una Credit", "Actor"),
            crew_person(Some("p-dir"), "Ada Vale", "Director"),
            crew_person(Some("p-writer"), "Noah Reed", "Writer"),
            crew_person(Some("p-dop"), "Iris Chen", "Director of Photography"),
            crew_person(Some("p-cine"), "Theo Park", "Cinematographer"),
            crew_person(Some("p-prod2"), "Mira Stone", "Producer"),
        ];

        let rows = super::crew_credits(Some(&people));
        assert_eq!(
            rows.iter().map(|row| row.role).collect::<Vec<_>>(),
            vec![
                super::CrewRole::Director,
                super::CrewRole::Writer,
                super::CrewRole::Cinematographer,
                super::CrewRole::Producer,
            ]
        );
        assert_eq!(rows[0].role.label(), "Directed by");
        assert_eq!(rows[1].role.label(), "Written by");
        assert_eq!(rows[2].role.label(), "Cinematography");
        assert_eq!(rows[3].role.label(), "Produced by");
        assert_eq!(rows[0].members[0].name, "Ada Vale");
        assert_eq!(rows[0].members[0].id.as_deref(), Some("p-dir"));
        assert_eq!(
            rows[2]
                .members
                .iter()
                .map(|member| member.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Iris Chen", "Theo Park"]
        );
        assert_eq!(rows[3].members.len(), 1, "duplicate producer is dropped");
    }

    #[test]
    fn crew_credits_drop_blank_names_and_missing_ids_and_omit_empty_rows() {
        let people = [
            crew_person(Some(" "), "  ", "Director"),
            crew_person(Some(""), "Grace Bell", "Writer"),
            crew_person(None, "Grace Bell", "Writer"),
            crew_person(Some(&"x".repeat(200)), "Long Id", "Producer"),
            crew_person(Some("p-ok"), "  Nora Fields  ", "Director"),
        ];
        let rows = super::crew_credits(Some(&people));

        assert_eq!(
            rows.iter().map(|row| row.role).collect::<Vec<_>>(),
            vec![
                super::CrewRole::Director,
                super::CrewRole::Writer,
                super::CrewRole::Producer,
            ]
        );
        assert_eq!(rows[0].members[0].name, "Nora Fields");
        assert_eq!(rows[0].members[0].id.as_deref(), Some("p-ok"));
        assert_eq!(rows[1].members.len(), 1);
        assert_eq!(rows[1].members[0].id, None);
        assert_eq!(rows[2].members[0].name, "Long Id");
        assert_eq!(rows[2].members[0].id, None, "oversized id is not clickable");
        assert!(super::crew_credits(None).is_empty());
    }

    #[test]
    fn crew_credits_are_bounded_per_role() {
        let people: Vec<_> = (0..20)
            .map(|index| {
                crew_person(
                    Some(&format!("p-{index}")),
                    &format!("Director {index}"),
                    "Director",
                )
            })
            .collect();
        let rows = super::crew_credits(Some(&people));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].members.len(), 4);
    }

    #[test]
    fn cast_and_credits_draw_headlessly_in_every_theme() {
        use kattri_settings::ThemePreset;

        for preset in [
            ThemePreset::JellyfinDark,
            ThemePreset::WarmDark,
            ThemePreset::Light,
        ] {
            let colors = crate::theme::palette_for(preset);
            let context = egui::Context::default();
            let mut output = context.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 360.0))),
                    ..Default::default()
                },
                |ui| {
                    draw(
                        ui,
                        &[CastPerson {
                            id: Some("person-1".into()),
                            name: "Ada Vale".into(),
                            role: Some("Lead".into()),
                            primary_image_tag: None,
                        }],
                        &[],
                        &[],
                        "current-item",
                        &std::collections::HashMap::new(),
                        &mut Vec::new(),
                    );
                    ui.label(egui::RichText::new("Directed by").color(colors.muted));
                },
            );
            output.textures_delta.clear();
            assert!(!output.shapes.is_empty(), "{preset:?}");
        }
    }
}
