//! Everything drawn on screen. State changes go through `Action`s applied after drawing.

use crate::app::{Action, App, PickTarget, UpdateChoice, View};
use crate::config::{AgentPreset, Config};
use crate::git::{self, Worktree};
use crate::head;
use crate::term::{self, now_ms, Attention, Kind};
use eframe::egui::{self, Color32, Key, RichText};
use std::path::{Path, PathBuf};

// Palette: black and white. Meaning is carried by shape and brightness, never by hue.
pub const BG: Color32 = Color32::from_rgb(0x0a, 0x0a, 0x0a);
pub const SURFACE: Color32 = Color32::from_rgb(0x17, 0x17, 0x17);
pub const LINE: Color32 = Color32::from_rgb(0x26, 0x26, 0x26);
pub const FG: Color32 = Color32::from_rgb(0xfa, 0xfa, 0xfa);
pub const MUTED: Color32 = Color32::from_rgb(0xa3, 0xa3, 0xa3);
pub const IDLE: Color32 = Color32::from_rgb(0x73, 0x73, 0x73);
pub const DIM: Color32 = Color32::from_rgb(0x40, 0x40, 0x40);

/// How an agent or worktree is doing, drawn as a dot.
#[derive(Clone, Copy, PartialEq)]
pub enum Dot {
    Working,   // solid white
    Attention, // white ring: finished or asking, waiting for you
    Idle,      // grey
    Off,       // dim
    Paused,    // hollow grey
}

pub fn draw_dot(ui: &mut egui::Ui, dot: Dot) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, ui.spacing().interact_size.y), egui::Sense::hover());
    let c = r.center() + egui::vec2(0.0, 1.0);
    let p = ui.painter();
    match dot {
        Dot::Working => {
            p.circle_filled(c, 3.5, FG);
        }
        Dot::Attention => {
            p.circle_stroke(c, 3.6, egui::Stroke::new(1.6_f32, FG));
        }
        Dot::Idle => {
            p.circle_filled(c, 3.0, IDLE);
        }
        Dot::Off => {
            p.circle_filled(c, 2.5, DIM);
        }
        Dot::Paused => {
            // two short bars: a pause sign
            for dx in [-1.8_f32, 1.8] {
                p.line_segment([c + egui::vec2(dx, -3.0), c + egui::vec2(dx, 3.0)], egui::Stroke::new(1.6_f32, IDLE));
            }
        }
    };
}

fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(Color32::BLACK).strong()).fill(FG)
}

fn section(ui: &mut egui::Ui, title: &str, sub: &str) {
    ui.add_space(26.0);
    ui.label(RichText::new(title).size(15.0).strong().color(FG));
    if !sub.is_empty() {
        ui.label(RichText::new(sub).color(MUTED));
    }
    ui.add_space(10.0);
}

/// A centred, readable column for full-page views.
fn page(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false; 2]).show(ui, |ui| {
        let w = ui.available_width().min(760.0);
        let pad = ((ui.available_width() - w) / 2.0).max(24.0);
        egui::Frame::none().inner_margin(egui::Margin { left: pad, right: pad, top: 28.0, bottom: 40.0 }).show(ui, |ui| {
            ui.set_max_width(w);
            add(ui);
        });
    });
}

pub fn draw(app: &mut App, ctx: &egui::Context, actions: &mut Vec<Action>) {
    if app.tour.is_some() {
        // the tour owns the keyboard: a focused terminal would otherwise get Enter/Esc too
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }
    egui::SidePanel::left("sidebar").resizable(true).default_width(260.0).width_range(200.0..=480.0).show(ctx, |ui| {
        sidebar(app, ui, actions);
    });

    let central = egui::Frame::none().fill(BG);
    match app.view {
        View::Worktree => {
            if let Some((_, wt)) = app.selected.clone() {
                if app.show_changes {
                    egui::SidePanel::right("changes").resizable(true).default_width(380.0).width_range(240.0..=900.0).show(ctx, |ui| {
                        changes_panel(app, ui, &wt, actions);
                    });
                }
            }
            egui::CentralPanel::default().frame(central).show(ctx, |ui| worktree_view(app, ui, actions));
        }
        View::Board => {
            egui::CentralPanel::default().frame(central).show(ctx, |ui| board_view(app, ui, actions));
        }
        View::Head => {
            egui::CentralPanel::default().frame(central).show(ctx, |ui| head_view(app, ui, actions));
        }
        View::Settings => {
            egui::CentralPanel::default().frame(central).show(ctx, |ui| settings_view(app, ui, actions));
        }
        View::AddProject => {
            egui::CentralPanel::default().frame(central).show(ctx, |ui| add_project_view(app, ui, actions));
        }
    }

    new_wt_dialog(app, ctx);
    remove_wt_dialog(app, ctx);
    remove_repo_dialog(app, ctx, actions);
    if app.tour.is_some() {
        tour(app, ctx, actions);
    } else if app.update_offer.is_some() {
        update_prompt(app, ctx, actions);
    } else if app.restart_offer == Some(true) {
        restart_prompt(ctx, actions);
    } else {
        star_prompt(app, ctx, actions);
    }
    toast(app, ctx);
}

// ---- sidebar ----------------------------------------------------------------------------------

fn nav_item(ui: &mut egui::Ui, selected: bool, dot: Option<Dot>, label: &str, badge: &str) -> egui::Response {
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        match dot {
            Some(d) => draw_dot(ui, d),
            None => {
                ui.add_space(10.0);
            }
        }
        let r = ui.selectable_label(selected, label);
        if !badge.is_empty() {
            ui.label(RichText::new(badge).small().color(MUTED));
        }
        r
    })
    .inner
}

fn sidebar(app: &App, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(RichText::new("Jetboost").strong().size(15.0).color(FG));
    });
    ui.add_space(8.0);

    let head_dot = app.head_id.map(|id| app.term_dot(id));
    let head_badge = match &app.harnesses {
        None => String::new(),
        Some(_) => app.head_harness().map(|h| head::display_name(&h).to_string()).unwrap_or_else(|| "no harness".into()),
    };
    let head_nav = nav_item(ui, app.view == View::Head, head_dot.or(Some(Dot::Off)), "Head agent", &head_badge);
    anchor(ui, "head", head_nav.rect);
    if head_nav.on_hover_text("An agent that manages Jetboost for you").clicked() {
        actions.push(Action::Show(View::Head));
    }
    let board_dot = if app.pinned.iter().any(|id| app.term_dot(*id) == Dot::Working) {
        Dot::Working
    } else if app.pinned.iter().any(|id| app.term_dot(*id) == Dot::Attention) {
        Dot::Attention
    } else {
        Dot::Off
    };
    let n = app.pinned.len();
    let board_nav = nav_item(ui, app.view == View::Board, Some(board_dot), "Board", &if n > 0 { n.to_string() } else { String::new() });
    anchor(ui, "board", board_nav.rect);
    if board_nav.on_hover_text("Agents side by side, from any project (Ctrl/Cmd+Shift+B)").clicked() {
        actions.push(Action::Show(View::Board));
    }
    let browser_dot = if app.browser.is_some() { Dot::Idle } else { Dot::Off };
    let browser_nav = nav_item(ui, false, Some(browser_dot), "Browser", "");
    anchor(ui, "browser", browser_nav.rect);
    if browser_nav.on_hover_text("Read the web, highlight and take notes, then send them to an agent (Ctrl/Cmd+Shift+O)").clicked() {
        actions.push(Action::Browse(String::new()));
    }

    ui.add_space(10.0);
    let projects_row = ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(RichText::new("PROJECTS").small().color(IDLE));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("+").on_hover_text("Add a project: open, create or clone").clicked() {
                actions.push(Action::Show(View::AddProject));
            }
        });
    });
    anchor(ui, "projects", projects_row.response.rect);

    let bottom_h = 40.0;
    egui::ScrollArea::vertical().auto_shrink([false; 2]).max_height(ui.available_height() - bottom_h).show(ui, |ui| {
        if app.cfg.repos.is_empty() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                if ui.button("Add a project").clicked() {
                    actions.push(Action::Show(View::AddProject));
                }
            });
        }
        // dragging a project's name moves it; `blocks` are the projects' extents, top to bottom
        let mut blocks: Vec<egui::Rect> = vec![];
        let mut drag: Option<(PathBuf, bool)> = None;
        let mut first_wt = true;
        let count = app.cfg.repos.len();
        for (idx, repo) in app.cfg.repos.iter().enumerate() {
            let top = ui.cursor().top();
            let name = repo.path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| repo.path.display().to_string());
            let collapsed = app.collapsed.contains(&repo.path);
            ui.add_space(4.0);
            let header = ui.horizontal(|ui| {
                let (ar, ar_resp) = ui.allocate_exact_size(egui::vec2(12.0, 16.0), egui::Sense::click());
                chevron(ui.painter(), ar.center(), !collapsed, MUTED);
                let r = ui.add(egui::Label::new(RichText::new(name.as_str()).strong().color(FG)).sense(egui::Sense::click_and_drag()));
                if ar_resp.clicked() || r.clicked() {
                    actions.push(Action::ToggleCollapse(repo.path.clone()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // "⋯" project menu
                    let (rect, more) = ui.allocate_exact_size(egui::vec2(20.0, 18.0), egui::Sense::click());
                    let more = more.on_hover_text("Project options");
                    if more.hovered() {
                        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    for dx in [-4.0, 0.0, 4.0] {
                        ui.painter().circle_filled(rect.center() + egui::vec2(dx, 0.0), 1.3, if more.hovered() { FG } else { MUTED });
                    }
                    let popup = ui.make_persistent_id(("project-menu", &repo.path));
                    if more.clicked() {
                        ui.memory_mut(|m| m.toggle_popup(popup));
                    }
                    egui::popup::popup_below_widget(ui, popup, &more, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                        ui.set_min_width(170.0);
                        project_menu(ui, &repo.path, idx, count, actions);
                    });
                    if ui.small_button("+").on_hover_text("New worktree (Ctrl/Cmd+Shift+N)").clicked() {
                        actions.push(Action::NewWtDialog(repo.path.clone()));
                    }
                });
                r
            });
            let r = header.inner;
            if r.dragged() {
                drag = Some((repo.path.clone(), false));
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else if r.drag_stopped() {
                drag = Some((repo.path.clone(), true));
            }
            let hover = format!("{}\nDrag to reorder", pretty_path(&repo.path));
            r.on_hover_text(hover).context_menu(|ui| project_menu(ui, &repo.path, idx, count, actions));
            if !collapsed {
                match app.worktrees.get(&repo.path) {
                    None => {
                        ui.label(RichText::new("      loading…").color(MUTED));
                    }
                    Some(wts) => {
                        for wt in wts {
                            let before = ui.cursor().top();
                            worktree_row(app, ui, &repo.path, wt, actions);
                            if first_wt {
                                first_wt = false;
                                let r = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), before..=ui.min_rect().bottom());
                                anchor(ui, "worktree", r);
                            }
                        }
                    }
                }
            }
            blocks.push(egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.min_rect().bottom()));
        }
        if let (Some((path, released)), Some(p)) = (drag, ui.ctx().pointer_latest_pos()) {
            let to = blocks.iter().position(|b| p.y < b.center().y).unwrap_or(blocks.len());
            if released {
                actions.push(Action::MoveRepo(path, to));
            } else {
                let y = match blocks.get(to) {
                    Some(b) => b.top() + 2.0,
                    None => blocks.last().map_or(0.0, |b| b.bottom() + 2.0),
                };
                let x = ui.max_rect().x_range();
                ui.painter().line_segment([egui::pos2(x.min + 4.0, y), egui::pos2(x.max - 4.0, y)], egui::Stroke::new(2.0_f32, FG));
            }
        }
    });

    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.add_space(8.0);
        let settings_nav = nav_item(ui, app.view == View::Settings, None, "Settings", "");
        anchor(ui, "settings", settings_nav.rect);
        if settings_nav.clicked() {
            actions.push(Action::Show(if app.view == View::Settings { View::Worktree } else { View::Settings }));
        }
    });
}

fn worktree_row(app: &App, ui: &mut egui::Ui, repo: &Path, wt: &Worktree, actions: &mut Vec<Action>) {
    let selected = app.view == View::Worktree && app.selected.as_ref().is_some_and(|(_, w)| *w == wt.path);
    // the badge counts agents; plain shells don't count
    let live = app.terms.iter().filter(|t| t.wt == wt.path && t.kind == Kind::Agent).count();
    let paused = app.paused.iter().filter(|p| p.wt == wt.path).count();
    let mut dot = app.wt_dot(&wt.path);
    if dot == Dot::Off && paused > 0 {
        dot = Dot::Paused;
    }
    let needs_input = app.terms.iter().any(|t| t.wt == wt.path && t.attention == Some(Attention::NeedsInput));
    let tip = match dot {
        Dot::Working => "agent working",
        Dot::Attention if needs_input => "an agent needs your input",
        Dot::Attention => "an agent finished",
        Dot::Idle => "idle",
        Dot::Paused => "paused; opens again when you select it",
        Dot::Off => "no agents",
    };
    let label = if wt.branch.is_empty() { wt.head.clone() } else { wt.branch.clone() };
    let resp = ui
        .horizontal(|ui| {
            ui.add_space(10.0);
            draw_dot(ui, dot);
            let mut rt = RichText::new(label);
            if dot == Dot::Attention {
                rt = rt.strong().color(FG);
            }
            let resp = ui.selectable_label(selected, rt);
            if wt.is_main {
                ui.label(RichText::new("root").small().color(IDLE));
            }
            if live + paused > 0 {
                ui.label(RichText::new((live + paused).to_string()).small().color(MUTED));
            }
            resp
        })
        .inner
        .on_hover_text(format!("{}\n{tip}", pretty_path(&wt.path)));
    if resp.clicked() {
        actions.push(Action::Select(repo.to_path_buf(), wt.path.clone()));
    }
    resp.context_menu(|ui| {
        for a in &app.cfg.agents {
            if ui.button(format!("New {}", a.name)).clicked() {
                actions.push(Action::Select(repo.to_path_buf(), wt.path.clone()));
                actions.push(Action::NewTerm { wt: wt.path.clone(), preset: Some(a.name.clone()), prompt: None });
                ui.close_menu();
            }
        }
        ui.separator();
        if ui.button("Open in editor").clicked() {
            actions.push(Action::OpenEditor(wt.path.clone()));
            ui.close_menu();
        }
        if ui.button("Open folder").clicked() {
            actions.push(Action::OpenFolder(wt.path.clone()));
            ui.close_menu();
        }
        if !wt.is_main {
            ui.separator();
            if ui.button("Remove worktree…").clicked() {
                actions.push(Action::RemoveWtDialog(repo.to_path_buf(), wt.clone()));
                ui.close_menu();
            }
        }
    });
}

// ---- worktree view ----------------------------------------------------------------------------

struct Tab {
    id: u64,
    title: String,
    preset: Option<String>,
    dot: Dot,
    paused: bool,
    pinned: bool,
}

/// An agent's title, cut to fit a tab: chat names can be long.
fn short_title(title: &str) -> String {
    const MAX: usize = 32;
    if title.chars().count() <= MAX {
        return title.to_string();
    }
    let cut: String = title.chars().take(MAX - 1).collect();
    format!("{}…", cut.trim_end())
}

fn tabs_for(app: &App, wt: &Path) -> Vec<Tab> {
    let mut tabs: Vec<Tab> = app
        .terms
        .iter()
        .filter(|t| t.wt == wt && t.kind != Kind::Head)
        .map(|t| Tab { id: t.id, title: t.title.clone(), preset: t.preset.clone(), dot: app.term_dot(t.id), paused: false, pinned: app.pinned.contains(&t.id) })
        .chain(app.paused.iter().filter(|p| p.wt == wt).map(|p| Tab {
            id: p.id,
            title: p.title.clone(),
            preset: p.preset.clone(),
            dot: Dot::Paused,
            paused: true,
            pinned: app.pinned.contains(&p.id),
        }))
        .collect();
    tabs.sort_by_key(|t| t.id);
    tabs
}

fn worktree_view(app: &mut App, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let Some((repo, wt)) = app.selected.clone() else {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("Select a worktree, or add a project with +").color(MUTED).size(15.0));
        });
        return;
    };
    // toolbar
    egui::Frame::none().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(10.0, 6.0)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let branch = app.worktrees.get(&repo).and_then(|l| l.iter().find(|w| w.path == wt)).map(|w| w.branch.clone()).unwrap_or_default();
            ui.label(RichText::new(branch).strong().color(FG));
            ui.label(RichText::new(pretty_path(&wt)).small().color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = app.status.get(&wt).map(|s| s.1.len()).unwrap_or(0);
                if ui.selectable_label(app.show_changes, format!("Changes {n}")).on_hover_text("Ctrl/Cmd+Shift+D").clicked() {
                    app.show_changes = !app.show_changes;
                }
                if ui.button("Folder").clicked() {
                    actions.push(Action::OpenFolder(wt.clone()));
                }
                if ui.button("Editor").clicked() {
                    actions.push(Action::OpenEditor(wt.clone()));
                }
                ui.menu_button("+ New agent", |ui| {
                    for a in &app.cfg.agents {
                        if ui.button(a.name.as_str()).clicked() {
                            actions.push(Action::NewTerm { wt: wt.clone(), preset: Some(a.name.clone()), prompt: None });
                            ui.close_menu();
                        }
                    }
                });
            });
        });
    });

    let tabs = tabs_for(app, &wt);
    let active = app.active.get(&wt).copied().filter(|a| tabs.iter().any(|x| x.id == *a)).or(tabs.last().map(|x| x.id));
    if tabs.is_empty() {
        empty_worktree(app, ui, &wt, actions);
        return;
    }
    egui::Frame::none().fill(BG).inner_margin(egui::Margin::symmetric(8.0, 4.0)).show(ui, |ui| {
        ui.horizontal(|ui| {
            for t in &tabs {
                draw_dot(ui, t.dot);
                let mut label = RichText::new(short_title(&t.title));
                if t.paused {
                    label = label.color(IDLE).italics();
                }
                let r = ui.selectable_label(Some(t.id) == active, label);
                if r.clicked() {
                    actions.push(Action::Activate(wt.clone(), t.id));
                }
                let hint = if t.paused { "Paused to save resources: click to reopen with its conversation" } else { "Right-click for options" };
                r.on_hover_text(format!("{} · {}\n{hint}", t.preset.as_deref().unwrap_or("Shell"), t.title))
                    .context_menu(|ui| {
                        if ui.button(if t.pinned { "Unpin from board" } else { "Pin to board" }).clicked() {
                            actions.push(Action::TogglePin(t.id));
                            ui.close_menu();
                        }
                        if ui.button("Close").clicked() {
                            actions.push(Action::CloseTerm(t.id));
                            ui.close_menu();
                        }
                    });
                if t.pinned {
                    ui.label(RichText::new("pinned").small().color(IDLE));
                }
                if ui.small_button("×").on_hover_text("Close (Ctrl/Cmd+Shift+W)").clicked() {
                    actions.push(Action::CloseTerm(t.id));
                }
                ui.add_space(6.0);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(t) = tabs.iter().find(|t| Some(t.id) == active) {
                    let label = if t.pinned { "Unpin" } else { "Pin to board" };
                    if ui.small_button(label).on_hover_text("Show this agent on the Board, next to agents from other projects").clicked() {
                        actions.push(Action::TogglePin(t.id));
                    }
                }
            });
        });
    });

    let focus = app.focus;
    let font_size = app.cfg.font_size;
    if let Some(t) = app.terms.iter_mut().find(|t| Some(t.id) == active) {
        let focus_now = focus == Some(t.id);
        t.ui(ui, font_size, focus_now);
        app.grid = t.grid();
        if focus_now {
            app.focus = None;
        }
    } else if let Some(id) = active {
        paused_card(ui, id, actions);
    }
}

fn paused_card(ui: &mut egui::Ui, id: u64, actions: &mut Vec<Action>) {
    ui.add_space((ui.available_height() * 0.3).max(20.0));
    ui.vertical_centered(|ui| {
        ui.label(RichText::new("Paused").size(17.0).color(FG));
        ui.label(RichText::new("Its terminal is closed to save resources. Its conversation is kept.").color(MUTED));
        ui.add_space(12.0);
        if ui.add(primary("Resume").min_size(egui::vec2(96.0, 30.0))).clicked() {
            actions.push(Action::Resume(id));
        }
    });
}

fn empty_worktree(app: &App, ui: &mut egui::Ui, wt: &Path, actions: &mut Vec<Action>) {
    ui.add_space((ui.available_height() * 0.3).max(40.0));
    ui.vertical_centered(|ui| {
        ui.label(RichText::new("No agents in this worktree").size(18.0).color(FG));
        ui.add_space(4.0);
        ui.label(RichText::new("Start one to begin working on this branch.").color(MUTED));
        ui.add_space(16.0);
        let row_w: f32 = app.cfg.agents.len() as f32 * 96.0;
        ui.allocate_ui(egui::vec2(row_w.min(ui.available_width()), 36.0), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (i, a) in app.cfg.agents.iter().enumerate() {
                    let btn = if i == 0 { primary(&a.name) } else { egui::Button::new(RichText::new(a.name.as_str()).size(14.0)) };
                    if ui.add(btn.min_size(egui::vec2(84.0, 32.0))).clicked() {
                        actions.push(Action::NewTerm { wt: wt.to_path_buf(), preset: Some(a.name.clone()), prompt: None });
                    }
                }
            });
        });
        ui.add_space(20.0);
        ui.label(RichText::new("Ctrl/Cmd+Shift+T: shell · Ctrl/Cmd+Shift+N: new worktree · Ctrl/Cmd+Shift+B: board").small().color(MUTED));
    });
}

// ---- board ------------------------------------------------------------------------------------

fn board_view(app: &mut App, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let ids: Vec<u64> = app.pinned.iter().copied().filter(|id| app.terms.iter().any(|t| t.id == *id) || app.paused.iter().any(|p| p.id == *id)).collect();
    if ids.is_empty() {
        ui.add_space((ui.available_height() * 0.32).max(40.0));
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("Board").size(18.0).color(FG));
            ui.add_space(4.0);
            ui.label(RichText::new("Put agents side by side, from any project.").color(MUTED));
            ui.label(RichText::new("Open an agent and choose Pin to board, or right-click its tab.").color(MUTED));
        });
        return;
    }
    let n = ids.len();
    let cols = match n {
        1 => 1,
        2 | 4 => 2,
        _ => 3,
    };
    let rows = n.div_ceil(cols);
    let area = ui.available_rect_before_wrap();
    ui.allocate_rect(area, egui::Sense::hover());
    let gap = 1.0;
    let w = (area.width() - gap * (cols as f32 - 1.0)) / cols as f32;
    let h = (area.height() - gap * (rows as f32 - 1.0)) / rows as f32;
    let focus = app.focus;
    let font_size = (app.cfg.font_size - if n > 2 { 1.5 } else { 0.0 }).max(9.0);
    for (i, id) in ids.iter().enumerate() {
        let (r, c) = (i / cols, i % cols);
        let rect = egui::Rect::from_min_size(area.min + egui::vec2(c as f32 * (w + gap), r as f32 * (h + gap)), egui::vec2(w, h));
        ui.painter().rect_filled(rect, 0.0, term::DEFAULT_BG);
        let mut pane = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(("pane", *id)));
        pane.set_clip_rect(rect);
        board_pane(app, &mut pane, *id, focus, font_size, actions);
    }
    // pane borders
    for c in 1..cols {
        let x = area.left() + c as f32 * (w + gap) - gap / 2.0;
        ui.painter().vline(x, area.y_range(), egui::Stroke::new(1.0_f32, LINE));
    }
    for r in 1..rows {
        let y = area.top() + r as f32 * (h + gap) - gap / 2.0;
        ui.painter().hline(area.x_range(), y, egui::Stroke::new(1.0_f32, LINE));
    }
}

fn board_pane(app: &mut App, ui: &mut egui::Ui, id: u64, focus: Option<u64>, font_size: f32, actions: &mut Vec<Action>) {
    let (wt, title, paused) = match app.terms.iter().find(|t| t.id == id) {
        Some(t) => (t.wt.clone(), t.title.clone(), false),
        None => match app.paused.iter().find(|p| p.id == id) {
            Some(p) => (p.wt.clone(), p.title.clone(), true),
            None => return,
        },
    };
    let (project, branch) = app.label_for(&wt);
    let dot = if paused { Dot::Paused } else { app.term_dot(id) };
    egui::Frame::none().fill(BG).inner_margin(egui::Margin::symmetric(10.0, 5.0)).show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_dot(ui, dot);
            ui.label(RichText::new(short_title(&title)).strong().color(FG));
            ui.label(RichText::new(if branch.is_empty() { project.clone() } else { format!("{project} · {branch}") }).small().color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").on_hover_text("Unpin from board").clicked() {
                    actions.push(Action::TogglePin(id));
                }
                if ui.small_button("Open").on_hover_text("Open in its project").clicked() {
                    if let Some(repo) = app.cfg.repos.iter().map(|r| r.path.clone()).find(|r| app.worktrees.get(r).is_some_and(|l| l.iter().any(|w| w.path == wt))) {
                        actions.push(Action::Select(repo, wt.clone()));
                        actions.push(Action::Activate(wt.clone(), id));
                    }
                }
            });
        });
    });
    if paused {
        paused_card(ui, id, actions);
        return;
    }
    if let Some(t) = app.terms.iter_mut().find(|t| t.id == id) {
        let focus_now = focus == Some(id);
        t.ui(ui, font_size, focus_now);
        if focus_now {
            app.focus = None;
        }
    }
}

// ---- head agent -------------------------------------------------------------------------------

const HEAD_SUGGESTIONS: &[&str] = &[
    "Make sure my agents keep working. Answer routine questions, and notify me about anything risky.",
    "What are my agents doing right now?",
    "Create a new project called ",
    "Clone one of my GitHub repos and start an agent on it",
];

fn head_view(app: &mut App, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let Some(found) = app.harnesses.clone() else {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("Looking for installed agent harnesses…").color(MUTED));
        });
        return;
    };
    let Some(harness) = app.head_harness() else {
        page(ui, "head-empty", |ui| {
            ui.label(RichText::new("Head agent").size(22.0).strong().color(FG));
            ui.add_space(6.0);
            ui.label(RichText::new("The head agent runs on a coding agent you already have. None was found on your PATH.").color(MUTED));
            ui.add_space(14.0);
            for (cmd, name, _) in head::HARNESSES {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(*name).color(FG));
                    ui.label(RichText::new(format!("`{cmd}`")).monospace().color(IDLE));
                });
            }
            ui.add_space(14.0);
            ui.label(RichText::new("Install one, then restart Jetboost.").color(MUTED));
        });
        return;
    };
    egui::Frame::none().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(10.0, 6.0)).show(ui, |ui| {
        ui.horizontal(|ui| {
            if let Some(id) = app.head_id {
                draw_dot(ui, app.term_dot(id));
            }
            ui.label(RichText::new("Head agent").strong().color(FG));
            ui.label(RichText::new(format!("on {}", head::display_name(&harness))).small().color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Restart").clicked() {
                    actions.push(Action::RestartHead);
                }
                if found.len() > 1 {
                    let mut choice = harness.clone();
                    egui::ComboBox::from_id_salt("harness").selected_text(head::display_name(&choice).to_string()).show_ui(ui, |ui| {
                        for h in &found {
                            ui.selectable_value(&mut choice, h.clone(), head::display_name(h));
                        }
                    });
                    if choice != harness {
                        app.cfg.head_harness = choice;
                        app.cfg.save();
                        actions.push(Action::RestartHead);
                    }
                }
            });
        });
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Try").small().color(IDLE));
            for s in HEAD_SUGGESTIONS {
                let short: String = s.split(['.', ',']).next().unwrap_or(s).trim().to_string();
                if ui.small_button(short).on_hover_text(*s).clicked() {
                    if let Some(t) = app.head_id.and_then(|id| app.terms.iter_mut().find(|t| t.id == id)) {
                        if s.ends_with(' ') {
                            t.write(s.as_bytes()); // let the user finish the sentence
                        } else {
                            t.send_line(s);
                        }
                        app.focus = Some(t.id);
                    }
                }
            }
        });
    });
    let focus = app.focus;
    let font_size = app.cfg.font_size;
    if let Some(t) = app.head_id.and_then(|id| app.terms.iter_mut().find(|t| t.id == id)) {
        let focus_now = focus == Some(t.id);
        t.ui(ui, font_size, focus_now);
        if focus_now {
            app.focus = None;
        }
    }
}

// ---- add project ------------------------------------------------------------------------------

fn add_project_view(app: &mut App, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let projects_dir = app.cfg.projects_dir.clone();
    page(ui, "add-project", |ui| {
        ui.label(RichText::new("Add a project").size(22.0).strong().color(FG));
        ui.label(RichText::new(format!("New and cloned projects go in {}. Change it in Settings.", pretty_path(&projects_dir))).color(MUTED));

        section(ui, "Open a folder", "Any git repository on this computer.");
        ui.horizontal(|ui| {
            if app.picking {
                ui.spinner();
                ui.label(RichText::new("Choose a folder in the dialog…").color(MUTED));
            } else if ui.add(primary("Choose folder…")).clicked() {
                actions.push(Action::Pick(PickTarget::Project));
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("or type a path").small().color(IDLE));
            let r = ui.add(egui::TextEdit::singleline(&mut app.add_path).hint_text("~/code/my-project").desired_width(360.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (ui.add_enabled(!app.add_path.trim().is_empty(), egui::Button::new("Open")).clicked() || enter) && !app.add_path.trim().is_empty() {
                actions.push(Action::AddFolder(app.add_path.clone()));
            }
        });

        section(ui, "New project", "An empty git repository with a README, ready for an agent.");
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut app.new_name).hint_text("my-new-app").desired_width(300.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if !app.new_name.trim().is_empty() {
                ui.label(RichText::new(pretty_path(&projects_dir.join(app.new_name.trim()))).small().color(IDLE));
            }
            if (ui.add_enabled(!app.new_name.trim().is_empty(), egui::Button::new("Create")).clicked() || enter) && !app.new_name.trim().is_empty() {
                actions.push(Action::CreateProject(app.new_name.clone()));
            }
        });

        section(ui, "Clone from GitHub", "Your repositories, through the GitHub CLI (gh).");
        match &app.repos {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Loading your repositories…").color(MUTED));
                });
            }
            Some(Err(e)) => {
                if e.contains("auth login") || e.contains("not logged") {
                    ui.label(RichText::new("You're not signed in to the GitHub CLI. Run `gh auth login` in a terminal, then retry.").color(MUTED));
                } else {
                    ui.label(RichText::new(e.as_str()).color(MUTED));
                }
                ui.add_space(4.0);
                if ui.button("Retry").clicked() {
                    actions.push(Action::LoadRepos);
                }
            }
            Some(Ok(list)) => {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut app.repo_filter).hint_text("Filter").desired_width(300.0));
                    ui.label(RichText::new(format!("{} repositories", list.len())).small().color(IDLE));
                    if app.repos_loading {
                        ui.spinner();
                    } else if ui.small_button("Refresh").clicked() {
                        actions.push(Action::LoadRepos);
                    }
                });
                ui.add_space(6.0);
                let f = app.repo_filter.to_lowercase();
                let present: Vec<String> = app.cfg.repos.iter().filter_map(|r| r.path.file_name().map(|n| n.to_string_lossy().to_lowercase())).collect();
                for r in list.iter().filter(|r| f.is_empty() || r.name_with_owner.to_lowercase().contains(&f)).take(80) {
                    egui::Frame::none().inner_margin(egui::Margin::symmetric(0.0, 3.0)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            // leave room on the right for the Clone button; long descriptions wrap
                            let text_w = (ui.available_width() - 96.0).max(120.0);
                            ui.allocate_ui_with_layout(egui::vec2(text_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.set_width(text_w);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(r.name_with_owner.as_str()).color(FG));
                                    if r.is_private {
                                        ui.label(RichText::new("private").small().color(IDLE));
                                    }
                                });
                                if let Some(d) = r.description.as_deref().filter(|d| !d.is_empty()) {
                                    ui.add(egui::Label::new(RichText::new(d).small().color(MUTED)).wrap());
                                }
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let short = r.name_with_owner.rsplit('/').next().unwrap_or("").to_lowercase();
                                if app.cloning.contains(&r.name_with_owner) {
                                    ui.spinner();
                                } else if present.contains(&short) {
                                    ui.label(RichText::new("added").small().color(IDLE));
                                } else if ui.button("Clone").clicked() {
                                    actions.push(Action::Clone(r.name_with_owner.clone()));
                                }
                            });
                        });
                    });
                    ui.separator();
                }
            }
        }
    });
}

// ---- settings ---------------------------------------------------------------------------------

fn settings_view(app: &mut App, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let before = serde_json::to_string(&app.cfg).unwrap_or_default();
    let harnesses = app.harnesses.clone().unwrap_or_default();
    let picking = app.picking;
    let s = &mut app.cfg;
    page(ui, "settings", |ui| {
        ui.label(RichText::new("Settings").size(22.0).strong().color(FG));
        ui.label(RichText::new("Changes are saved as you make them.").color(MUTED));

        let row = |ui: &mut egui::Ui, label: &str, help: &str, add: &mut dyn FnMut(&mut egui::Ui)| {
            ui.add_space(4.0);
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(190.0, 24.0), egui::Sense::hover());
                ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.0), FG);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| add(ui));
                    if !help.is_empty() {
                        ui.add(egui::Label::new(RichText::new(help).small().color(IDLE)).wrap());
                    }
                });
            });
            ui.add_space(6.0);
        };
        let pick = std::cell::Cell::new(None);
        let path_field = |ui: &mut egui::Ui, p: &mut PathBuf, target: PickTarget| {
            let mut t = pretty_path(p);
            if ui.add(egui::TextEdit::singleline(&mut t).desired_width(360.0)).changed() {
                *p = expand_tilde(&t);
            }
            if ui.add_enabled(!picking, egui::Button::new("Choose…").small()).clicked() {
                pick.set(Some(target));
            }
            if ui.small_button("Open").clicked() {
                let _ = std::fs::create_dir_all(&*p);
                open_folder(p);
            }
        };

        section(ui, "Folders", "");
        row(ui, "Projects folder", "Where new and cloned projects are created.", &mut |ui| path_field(ui, &mut s.projects_dir, PickTarget::ProjectsDir));
        row(ui, "Worktrees folder", "New worktrees go in <folder>/<project>/<branch>.", &mut |ui| path_field(ui, &mut s.workspace_dir, PickTarget::WorktreesDir));

        if let Some(t) = pick.take() {
            actions.push(Action::Pick(t));
        }

        section(ui, "Agents", "");
        row(ui, "Notifications", "", &mut |ui| {
            ui.checkbox(&mut s.notify, "Notify me when an agent finishes or needs input");
        });
        row(ui, "Pause idle agents after", "Closes the terminal of an agent that sat idle, unless it runs background jobs. It reopens with its conversation when you come back. 0 = never.", &mut |ui| {
            ui.add(egui::DragValue::new(&mut s.pause_after_min).range(0..=1440).suffix(" min"));
        });
        row(ui, "Head agent runs on", "", &mut |ui| {
            let label = if s.head_harness == "auto" { "Automatic".to_string() } else { head::display_name(&s.head_harness).to_string() };
            egui::ComboBox::from_id_salt("head-harness").selected_text(label).show_ui(ui, |ui| {
                ui.selectable_value(&mut s.head_harness, "auto".to_string(), "Automatic");
                for h in &harnesses {
                    ui.selectable_value(&mut s.head_harness, h.clone(), head::display_name(h));
                }
            });
        });

        section(ui, "Terminal", "");
        row(ui, "Shell", "", &mut |ui| {
            ui.add(egui::TextEdit::singleline(&mut s.shell).hint_text(if cfg!(windows) { "powershell.exe" } else { "$SHELL" }).desired_width(360.0));
        });
        row(ui, "Font size", "", &mut |ui| {
            ui.add(egui::Slider::new(&mut s.font_size, 9.0..=24.0));
        });
        row(ui, "Scrollback", "", &mut |ui| {
            ui.add(egui::DragValue::new(&mut s.scrollback).range(500..=200_000).suffix(" lines"));
        });
        row(ui, "Editor command", "Used by Open in editor.", &mut |ui| {
            ui.add(egui::TextEdit::singleline(&mut s.editor).desired_width(360.0));
        });

        section(ui, "Updates", "");
        let version_help = format!("You have Jetboost {}.", crate::update::current());
        row(ui, "Jetboost", &version_help, &mut |ui| {
            ui.checkbox(&mut s.check_updates, "Check for updates automatically");
            if ui.small_button("Check now").clicked() {
                actions.push(Action::Update(UpdateChoice::Check));
            }
        });
        section(ui, "Help", "");
        row(ui, "Tour", "A short walk through Jetboost's main parts.", &mut |ui| {
            if ui.button("Take the tour").clicked() {
                actions.push(Action::Tour(Some(0)));
            }
        });

        section(
            ui,
            "Agent presets",
            "Command runs in the worktree. With a task, {prompt} is replaced by the quoted task. Resume reopens a paused agent.",
        );
        let mut remove = None;
        egui::Grid::new("agents").num_columns(5).spacing([8.0, 6.0]).show(ui, |ui| {
            for h in ["Name", "Command", "With a task", "Resume"] {
                ui.label(RichText::new(h).small().color(IDLE));
            }
            ui.end_row();
            for (i, a) in s.agents.iter_mut().enumerate() {
                ui.add_sized([90.0, 24.0], egui::TextEdit::singleline(&mut a.name));
                ui.add_sized([130.0, 24.0], egui::TextEdit::singleline(&mut a.command));
                ui.add_sized([190.0, 24.0], egui::TextEdit::singleline(&mut a.prompt_template));
                ui.add_sized([170.0, 24.0], egui::TextEdit::singleline(&mut a.resume_command));
                if ui.small_button("×").on_hover_text("Remove").clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = remove {
            s.agents.remove(i);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("+ Add preset").clicked() {
                s.agents.push(AgentPreset { name: "Agent".into(), command: String::new(), prompt_template: String::new(), resume_command: String::new() });
            }
            if ui.button("Restore default presets").clicked() {
                s.agents = Config::default().agents;
            }
        });

        section(ui, "About", "");
        ui.label(RichText::new(format!("Jetboost {}", env!("CARGO_PKG_VERSION"))).color(MUTED));
        ui.hyperlink_to("github.com/ReallyFloppyPenguin/jetboost", "https://github.com/ReallyFloppyPenguin/jetboost");
        ui.label(RichText::new(format!("Settings file: {}", pretty_path(&crate::config::dir().join("config.json")))).small().color(IDLE));
    });
    if serde_json::to_string(&app.cfg).unwrap_or_default() != before {
        app.cfg.save();
    }
}

// ---- changes panel ----------------------------------------------------------------------------

fn changes_panel(app: &App, ui: &mut egui::Ui, wt: &Path, actions: &mut Vec<Action>) {
    let (branch, files) = match app.status.get(wt) {
        Some((b, f)) => (b.as_str(), f.as_slice()),
        None => ("", &[][..]),
    };
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Changes").strong());
        ui.label(RichText::new(files.len().to_string()).color(MUTED));
    });
    if !branch.is_empty() {
        ui.label(RichText::new(branch).small().color(MUTED));
    }
    ui.separator();
    let selected_file = app.diff.as_ref().filter(|d| d.0 == wt).map(|d| d.1.as_str());
    let list_h = (ui.available_height() * 0.35).max(80.0);
    egui::ScrollArea::vertical().id_salt("files").max_height(list_h).auto_shrink([false, true]).show(ui, |ui| {
        if files.is_empty() {
            ui.label(RichText::new("Working tree clean").color(MUTED));
        }
        for f in files {
            let c = if f.code.contains('D') { IDLE } else { MUTED };
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{:>2}", f.code.trim())).monospace().color(c));
                if ui.selectable_label(selected_file == Some(f.path.as_str()), f.path.as_str()).clicked() {
                    actions.push(Action::ShowDiff(f.path.clone(), f.code == "??"));
                }
            });
        }
    });
    ui.separator();
    if let Some((_, file, text)) = app.diff.as_ref().filter(|d| d.0 == wt) {
        ui.label(RichText::new(file).small().strong());
        egui::ScrollArea::both().id_salt("diff").auto_shrink([false; 2]).show(ui, |ui| {
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = f32::INFINITY;
            let font = egui::FontId::monospace(12.0);
            for line in text.lines().take(5000) {
                // added: bright on a raised band; removed: dim; context: mid grey
                let (color, band) = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
                    (IDLE, Color32::TRANSPARENT)
                } else if line.starts_with('+') {
                    (FG, Color32::from_rgb(0x1f, 0x1f, 0x1f))
                } else if line.starts_with('-') {
                    (IDLE, Color32::TRANSPARENT)
                } else {
                    (MUTED, Color32::TRANSPARENT)
                };
                let fmt = egui::TextFormat { background: band, ..egui::TextFormat::simple(font.clone(), color) };
                job.append(line, 0.0, fmt.clone());
                job.append("\n", 0.0, fmt);
            }
            ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend));
        });
    } else {
        ui.label(RichText::new("Select a file to see its diff").color(MUTED));
    }
}

// ---- dialogs ----------------------------------------------------------------------------------

fn new_wt_dialog(app: &mut App, ctx: &egui::Context) {
    let repos: Vec<PathBuf> = app.cfg.repos.iter().map(|r| r.path.clone()).collect();
    let Some(d) = &mut app.new_wt else { return };
    let mut open = true;
    let mut create = false;
    let repo_name = d.repo.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let dest = app.cfg.workspace_dir.join(&repo_name).join(git::sanitize_branch(&d.branch));
    egui::Window::new(format!("New worktree · {repo_name}")).open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        egui::Grid::new("nwt").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
            ui.label("Project");
            let mut switch_to = None;
            egui::ComboBox::from_id_salt("nwt-project").width(360.0).selected_text(repo_name.as_str()).show_ui(ui, |ui| {
                for r in &repos {
                    let name = r.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    if ui.selectable_label(*r == d.repo, name).clicked() && *r != d.repo {
                        switch_to = Some(r.clone());
                    }
                }
            });
            if let Some(r) = switch_to {
                d.set_repo(r);
            }
            ui.end_row();

            ui.label("Branch");
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut d.branch).hint_text("new or existing branch").desired_width(266.0));
                if d.branch.is_empty() && !r.has_focus() && !ui.ctx().memory(|m| m.any_popup_open()) {
                    r.request_focus();
                }
                let free: Vec<&String> = d.branches.local.iter().filter(|b| !d.branches.in_use.contains(b)).collect();
                let remote: Vec<&String> = d
                    .branches
                    .remote
                    .iter()
                    .filter(|b| b.split_once('/').is_some_and(|(_, n)| !d.branches.local.iter().any(|l| l == n)))
                    .collect();
                let mut chosen: Option<(String, String)> = None;
                egui::ComboBox::from_id_salt("nwt-existing").width(86.0).selected_text("Existing").show_ui(ui, |ui| {
                    ui.set_min_width(260.0);
                    if free.is_empty() && remote.is_empty() {
                        ui.label(RichText::new("No branches without a worktree").color(MUTED));
                    }
                    for b in &free {
                        if ui.selectable_label(false, b.as_str()).clicked() {
                            chosen = Some(((*b).clone(), String::new()));
                        }
                    }
                    if !remote.is_empty() {
                        ui.separator();
                        for b in &remote {
                            if ui.selectable_label(false, b.as_str()).clicked() {
                                let name = b.split_once('/').map(|(_, n)| n.to_string()).unwrap_or_default();
                                chosen = Some((name, (*b).clone()));
                            }
                        }
                    }
                });
                if let Some((branch, base)) = chosen {
                    d.branch = branch;
                    d.base = base;
                }
            });
            ui.end_row();

            let existing = d.branches.local.iter().any(|b| b == d.branch.trim());
            ui.label("Start from");
            if existing {
                ui.label(RichText::new("the existing branch").color(MUTED));
            } else {
                let current = if d.branches.head.is_empty() || d.branches.head == "HEAD" { "HEAD".to_string() } else { d.branches.head.clone() };
                let shown = if d.base.is_empty() { format!("{current} (current)") } else { d.base.clone() };
                egui::ComboBox::from_id_salt("nwt-base").width(360.0).selected_text(shown).show_ui(ui, |ui| {
                    ui.selectable_value(&mut d.base, String::new(), format!("{current} (current)"));
                    for b in d.branches.local.iter().filter(|b| **b != current) {
                        ui.selectable_value(&mut d.base, b.clone(), b.as_str());
                    }
                    if !d.branches.remote.is_empty() {
                        ui.separator();
                        for b in &d.branches.remote {
                            ui.selectable_value(&mut d.base, b.clone(), b.as_str());
                        }
                    }
                });
            }
            ui.end_row();
            ui.label("Agent");
            let name = d.agent.clone().unwrap_or_else(|| "None".into());
            egui::ComboBox::from_id_salt("agent").selected_text(name).show_ui(ui, |ui| {
                ui.selectable_value(&mut d.agent, None, "None");
                for a in &app.cfg.agents {
                    ui.selectable_value(&mut d.agent, Some(a.name.clone()), a.name.as_str());
                }
            });
            ui.end_row();
            ui.label("Task");
            ui.add(egui::TextEdit::multiline(&mut d.prompt).hint_text("Optional: what should the agent do?").desired_rows(4).desired_width(360.0));
            ui.end_row();
        });
        ui.label(RichText::new(format!("Location: {}", pretty_path(&dest))).small().color(MUTED));
        ui.add_space(6.0);
        let ok = !d.branch.trim().is_empty();
        if ui.add_enabled(ok, primary("Create worktree")).clicked() {
            create = true;
        }
    });
    if create {
        let d = app.new_wt.take().unwrap();
        let launch = d.agent.map(|a| (a, d.prompt.clone()));
        git::create_worktree(
            git::CreateReq { repo: d.repo, branch: d.branch.trim().to_string(), base: d.base, dest, launch, reply: None },
            app.tx.clone(),
            ctx.clone(),
        );
    } else if !open {
        app.new_wt = None;
    }
}

fn project_menu(ui: &mut egui::Ui, repo: &Path, idx: usize, count: usize, actions: &mut Vec<Action>) {
    let mut item = |ui: &mut egui::Ui, label: &str, enabled: bool, action: Action| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            actions.push(action);
            ui.close_menu();
        }
    };
    item(ui, "New worktree…", true, Action::NewWtDialog(repo.to_path_buf()));
    item(ui, "Open folder", true, Action::OpenFolder(repo.to_path_buf()));
    item(ui, "Refresh", true, Action::Refresh(repo.to_path_buf()));
    ui.separator();
    item(ui, "Move up", idx > 0, Action::MoveRepo(repo.to_path_buf(), idx.saturating_sub(1)));
    item(ui, "Move down", idx + 1 < count, Action::MoveRepo(repo.to_path_buf(), idx + 2));
    ui.separator();
    item(ui, "Remove project…", true, Action::RemoveRepoDialog(repo.to_path_buf()));
}

fn remove_repo_dialog(app: &mut App, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let Some(repo) = app.remove_repo.clone() else { return };
    let name = repo.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ids = app.project_term_ids(&repo);
    let shells = app.terms.iter().filter(|t| t.kind == Kind::Shell && ids.contains(&t.id)).count();
    let agents = ids.len() - shells;
    let mut open = true;
    egui::Window::new("Remove project").open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_max_width(360.0);
        ui.label(RichText::new(format!("Remove {name} from Jetboost?")).strong().color(FG));
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(format!("Nothing is deleted: the folder at {} and its worktrees stay on disk, and you can add it again later.", pretty_path(&repo))).color(MUTED)).wrap());
        let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
        let closing = match (agents, shells) {
            (0, 0) => String::new(),
            (a, 0) => format!("{} in this project will be closed.", plural(a, "agent")),
            (0, s) => format!("{} in this project will be closed.", plural(s, "shell")),
            (a, s) => format!("{} and {} in this project will be closed.", plural(a, "agent"), plural(s, "shell")),
        };
        if !closing.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(closing).color(FG));
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.add(primary("Remove")).clicked() {
                actions.push(Action::RemoveRepo(repo.clone()));
            }
            if ui.button("Cancel").clicked() {
                app.remove_repo = None;
            }
        });
    });
    if !open {
        app.remove_repo = None;
    }
}

fn remove_wt_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(d) = &mut app.remove_wt else { return };
    let mut open = true;
    let mut confirm = false;
    let running = app.terms.iter().filter(|t| t.wt == d.path).count();
    egui::Window::new("Remove worktree").open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.label(format!("Remove {} ?", pretty_path(&d.path)));
        if running > 0 {
            ui.label(RichText::new(format!("{running} terminal(s) in it will be closed.")).color(FG).strong());
        }
        ui.checkbox(&mut d.force, "Force (discard uncommitted changes)");
        if !d.branch.is_empty() && d.branch != "(detached)" {
            ui.checkbox(&mut d.delete_branch, format!("Also delete branch '{}'", d.branch));
        }
        ui.add_space(6.0);
        if ui.button(RichText::new("Remove").strong()).clicked() {
            confirm = true;
        }
    });
    if confirm {
        let d = app.remove_wt.take().unwrap();
        let ids: Vec<u64> = app.terms.iter().map(|t| (t.id, &t.wt)).chain(app.paused.iter().map(|p| (p.id, &p.wt))).filter(|(_, w)| **w == d.path).map(|(id, _)| id).collect();
        for id in ids {
            app.close_term(id);
        }
        let branch = d.delete_branch.then_some(d.branch);
        git::remove_worktree(d.repo, d.path, d.force, branch, app.tx.clone(), ctx.clone());
    } else if !open {
        app.remove_wt = None;
    }
}

fn update_prompt(app: &App, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let Some(rel) = &app.update_offer else { return };
    egui::Window::new("update").title_bar(false).collapsible(false).resizable(false).anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0]).show(ctx, |ui| {
        ui.set_max_width(320.0);
        ui.label(RichText::new(format!("Jetboost {} is available", rel.version())).strong().color(FG));
        ui.add_space(2.0);
        ui.label(RichText::new(format!("You have {}. Would you like to update?", crate::update::current())).color(MUTED));
        ui.add(egui::Label::new(RichText::new(crate::update::describe(crate::update::install_kind())).small().color(IDLE)).wrap());
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if app.updating {
                ui.spinner();
                ui.label(RichText::new("Updating…").color(MUTED));
                return;
            }
            if ui.add(primary("Update")).clicked() {
                actions.push(Action::Update(UpdateChoice::Install));
            }
            if ui.button("Later").clicked() {
                actions.push(Action::Update(UpdateChoice::Later));
            }
            if ui.button("Skip this version").clicked() {
                actions.push(Action::Update(UpdateChoice::Skip));
            }
        });
        if !app.updating && ui.add(egui::Label::new(RichText::new("What's new").small().underline().color(MUTED)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            open_folder(Path::new(&rel.html_url));
        }
    });
}

/// After a package manager has updated Jetboost underneath us.
fn restart_prompt(ctx: &egui::Context, actions: &mut Vec<Action>) {
    egui::Window::new("restart").title_bar(false).collapsible(false).resizable(false).anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0]).show(ctx, |ui| {
        ui.set_max_width(320.0);
        ui.label(RichText::new("A new version of Jetboost is installed").strong().color(FG));
        ui.add_space(2.0);
        ui.label(RichText::new("Restart to use it. Everything in your terminals keeps running.").color(MUTED));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.add(primary("Restart")).clicked() {
                actions.push(Action::Restart(true));
            }
            if ui.button("Later").clicked() {
                actions.push(Action::Restart(false));
            }
        });
    });
}

fn star_prompt(app: &App, ctx: &egui::Context, actions: &mut Vec<Action>) {
    if !app.ask_star {
        return;
    }
    egui::Window::new("star").title_bar(false).collapsible(false).resizable(false).anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0]).show(ctx, |ui| {
        ui.set_max_width(320.0);
        ui.label(RichText::new("Would you like to give Jetboost a star?").strong().color(FG));
        ui.add_space(2.0);
        ui.label(RichText::new("It helps other people find it. Jetboost uses your signed-in GitHub CLI, and will only ask once.").color(MUTED));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.add(primary("Star on GitHub")).clicked() {
                actions.push(Action::Star(true));
            }
            if ui.button("No thanks").clicked() {
                actions.push(Action::Star(false));
            }
        });
    });
}

// ---- tour ---------------------------------------------------------------------------------------

/// Remember where a part of the UI was drawn this frame, so the tour can point at it.
fn anchor(ui: &egui::Ui, key: &'static str, rect: egui::Rect) {
    let rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), rect.y_range());
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(("tour-anchor", key)), rect));
}

/// (what to point at, title, text). An empty key, or a part not on screen, centres the card.
const TOUR: &[(&str, &str, &str)] = &[
    (
        "",
        "Welcome to Jetboost",
        "Jetboost runs coding agents like Claude Code, Codex and Gemini CLI side by side, each in its own git worktree, so they never step on each other. This takes about a minute.",
    ),
    (
        "projects",
        "Projects",
        "Add a project with +: open a folder, create a new repository, or clone one from your GitHub account. Drag a project's name to change the order, or use its three-dot menu.",
    ),
    (
        "worktree",
        "Worktrees",
        "Each row is a git worktree with its own branch. Open one to run agents in it. The + next to a project makes a new worktree from any branch.",
    ),
    (
        "",
        "Status at a glance",
        "A solid dot means an agent is working. A ring means it finished or is waiting for you, and you get a notification. Grey is idle. Two bars mean Jetboost paused an idle agent to save resources; it resumes its conversation when you come back.",
    ),
    (
        "board",
        "Board",
        "Pin agents from any project to the board to watch them side by side.",
    ),
    (
        "browser",
        "Browser",
        "Open web pages, highlight passages and take notes as you read. Notes are saved per page, and you can send them to any of your agents.",
    ),
    (
        "head",
        "Head agent",
        "An agent that runs Jetboost for you, using the coding agent you have installed. Ask it things like \"make sure my agents keep working\" or \"create a new project\".",
    ),
    (
        "settings",
        "Settings",
        "Choose your projects folder, agent commands, auto-pause time and updates. You can take this tour again from here.",
    ),
];

fn tour(app: &App, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let Some(step) = app.tour else { return };
    let step = step.min(TOUR.len() - 1);
    let (key, title, text) = TOUR[step];
    let last = step + 1 == TOUR.len();
    let screen = ctx.screen_rect();
    let hole = (!key.is_empty())
        .then(|| ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(("tour-anchor", key)))))
        .flatten()
        .filter(|r| screen.contains_rect(*r))
        .map(|r| r.expand2(egui::vec2(-2.0, 3.0)));

    // shade everything but the highlighted part, and swallow clicks meant for what's beneath
    egui::Area::new(egui::Id::new("tour-shade")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        ui.allocate_rect(screen, egui::Sense::click_and_drag());
        let shade = Color32::from_black_alpha(185);
        let p = ui.painter();
        match hole {
            Some(h) => {
                p.rect_filled(egui::Rect::from_min_max(screen.min, egui::pos2(screen.max.x, h.top())), 0.0, shade);
                p.rect_filled(egui::Rect::from_min_max(egui::pos2(screen.min.x, h.bottom()), screen.max), 0.0, shade);
                p.rect_filled(egui::Rect::from_min_max(egui::pos2(screen.min.x, h.top()), egui::pos2(h.left(), h.bottom())), 0.0, shade);
                p.rect_filled(egui::Rect::from_min_max(egui::pos2(h.right(), h.top()), egui::pos2(screen.max.x, h.bottom())), 0.0, shade);
                p.rect_stroke(h, 6.0, egui::Stroke::new(1.5_f32, FG));
            }
            None => {
                p.rect_filled(screen, 0.0, shade);
            }
        }
    });

    let width = 340.0;
    let card_h = 190.0;
    let mut area = egui::Area::new(egui::Id::new("tour-card")).order(egui::Order::Tooltip);
    area = match hole {
        Some(h) => {
            let x = (h.right() + 16.0).min(screen.right() - width - 16.0);
            let y = h.top().min(screen.bottom() - card_h - 16.0).max(screen.top() + 16.0);
            area.fixed_pos(egui::pos2(x, y))
        }
        None => area.anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO),
    };
    area.show(ctx, |ui| {
        egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(16.0)).show(ui, |ui| {
            ui.set_width(width);
            ui.label(RichText::new(format!("{} of {}", step + 1, TOUR.len())).small().color(IDLE));
            ui.add_space(2.0);
            ui.label(RichText::new(title).size(15.0).strong().color(FG));
            ui.add_space(4.0);
            ui.label(RichText::new(text).color(MUTED));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if !last && ui.add(egui::Button::new(RichText::new("Skip tour").color(MUTED)).frame(false)).clicked() {
                    actions.push(Action::Tour(None));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary(if last { "Done" } else { "Next" })).clicked() {
                        actions.push(Action::Tour(if last { None } else { Some(step + 1) }));
                    }
                    if step > 0 && ui.button("Back").clicked() {
                        actions.push(Action::Tour(Some(step - 1)));
                    }
                });
            });
        });
    });

    let (next, back, skip) = ctx.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::NONE, Key::Enter) || i.consume_key(egui::Modifiers::NONE, Key::ArrowRight),
            i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft),
            i.consume_key(egui::Modifiers::NONE, Key::Escape),
        )
    });
    if skip || (next && last) {
        actions.push(Action::Tour(None));
    } else if next {
        actions.push(Action::Tour(Some(step + 1)));
    } else if back && step > 0 {
        actions.push(Action::Tour(Some(step - 1)));
    }
}

fn toast(app: &mut App, ctx: &egui::Context) {
    let Some((msg, at, err)) = &app.toast else { return };
    if now_ms().saturating_sub(*at) > 5_000 {
        app.toast = None;
        return;
    }
    let (msg, err) = (msg.clone(), *err);
    egui::Area::new(egui::Id::new("toast")).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -18.0]).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.label(RichText::new(if err { format!("Error: {msg}") } else { msg }).color(FG));
        });
    });
    ctx.request_repaint_after(std::time::Duration::from_millis(5_100));
}

// ---- helpers ----------------------------------------------------------------------------------

/// Show paths under the home directory as ~/...
pub fn pretty_path(p: &Path) -> String {
    match dirs::home_dir().and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => p.display().to_string(),
    }
}

pub fn expand_tilde(p: &str) -> PathBuf {
    match p.strip_prefix("~") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(p),
    }
}

pub fn open_with(cmd: &str, path: &Path) {
    let mut parts = cmd.split_whitespace();
    let Some(prog) = parts.next() else { return };
    let args: Vec<&str> = parts.collect();
    let mut c = if cfg!(windows) {
        // so `code` resolves to code.cmd
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").arg(prog);
        c
    } else {
        std::process::Command::new(prog)
    };
    let _ = c.args(args).arg(path).spawn();
}

pub fn open_folder(path: &Path) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener).arg(path).spawn();
}

/// Small disclosure triangle: pointing down when open, right when collapsed.
fn chevron(p: &egui::Painter, c: egui::Pos2, open: bool, color: Color32) {
    let s = 3.5;
    let pts = if open {
        vec![c + egui::vec2(-s, -s * 0.6), c + egui::vec2(s, -s * 0.6), c + egui::vec2(0.0, s * 0.8)]
    } else {
        vec![c + egui::vec2(-s * 0.6, -s), c + egui::vec2(s * 0.8, 0.0), c + egui::vec2(-s * 0.6, s)]
    };
    p.add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
}

pub fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.override_text_color = None;
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.faint_bg_color = SURFACE;
    v.extreme_bg_color = Color32::from_rgb(0x00, 0x00, 0x00);
    v.window_stroke = egui::Stroke::new(1.0_f32, LINE);
    v.window_shadow = egui::epaint::Shadow { offset: egui::vec2(0.0, 8.0), blur: 24.0, spread: 0.0, color: Color32::from_black_alpha(90) };
    v.popup_shadow = egui::epaint::Shadow { offset: egui::vec2(0.0, 4.0), blur: 12.0, spread: 0.0, color: Color32::from_black_alpha(80) };
    v.window_rounding = egui::Rounding::same(10.0);
    v.menu_rounding = egui::Rounding::same(8.0);
    v.selection.bg_fill = LINE;
    v.selection.stroke = egui::Stroke::new(1.0_f32, FG);
    v.hyperlink_color = FG;
    v.text_cursor.stroke = egui::Stroke::new(2.0_f32, FG);

    // flat widgets: no borders, quiet fills, a slightly brighter hover
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, LINE);
    w.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, MUTED);
    w.inactive.bg_fill = SURFACE;
    w.inactive.weak_bg_fill = SURFACE;
    w.inactive.bg_stroke = egui::Stroke::NONE;
    w.inactive.fg_stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(0xd4, 0xd4, 0xd4));
    w.hovered.bg_fill = Color32::from_rgb(0x26, 0x26, 0x26);
    w.hovered.weak_bg_fill = Color32::from_rgb(0x26, 0x26, 0x26);
    w.hovered.bg_stroke = egui::Stroke::NONE;
    w.hovered.fg_stroke = egui::Stroke::new(1.0_f32, FG);
    w.hovered.expansion = 0.0;
    w.active.bg_fill = DIM;
    w.active.weak_bg_fill = DIM;
    w.active.bg_stroke = egui::Stroke::NONE;
    w.active.fg_stroke = egui::Stroke::new(1.0_f32, FG);
    w.active.expansion = 0.0;
    w.open.weak_bg_fill = SURFACE;
    w.open.bg_stroke = egui::Stroke::NONE;
    for s in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        s.rounding = egui::Rounding::same(6.0);
    }
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.menu_margin = egui::Margin::same(6.0);
        s.spacing.window_margin = egui::Margin::same(16.0);
        s.interaction.selectable_labels = false;
    });
}
