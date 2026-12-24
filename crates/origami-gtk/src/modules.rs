//! The Modules page of a machine's settings: the bricks or enclosures it is
//! made of, their node boards, and the cables between them.

use adw::prelude::*;
use origami_core::facade::{
    AlertKind, ModuleAction, ModuleEntry, ModuleKind, ModulePane, ModuleRow, UiString,
};
use std::cell::RefCell;
use std::rc::Rc;

/// A button that takes the thing in its row out of the machine.
fn remove_button(label: &str, running: bool) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name("list-remove-symbolic")
        .tooltip_text(UiString::Remove.text())
        .valign(gtk::Align::Center)
        .sensitive(!running)
        .css_classes(["flat"])
        .build();
    b.update_property(&[gtk::accessible::Property::Label(label)]);
    b
}

/// A row that says `detail` under its title, in red where it is a refusal.
fn detail_row(title: &str, detail: &str, refused: bool) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(detail)
        .use_markup(false)
        .build();
    if refused {
        row.add_css_class("error");
    }
    row
}

/// A row that adds something, or goes back to the usual ones.
fn action_row(name: &str, title: &str, icon: &str, running: bool) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .activatable(!running)
        .sensitive(!running)
        .build();
    row.set_widget_name(name);
    row.add_prefix(&gtk::Image::from_icon_name(icon));
    row
}

/// Makes a change, and calls back with the page of a refused one, or none
/// where it could not be made at all.
type Change = Box<dyn Fn(ModuleAction, Box<dyn FnOnce(Option<ModulePane>)>)>;

pub struct Page {
    pub page: adw::PreferencesPage,
    pub app: Rc<crate::app::App>,
    pub dialog: adw::Dialog,
    pub running: bool,
    pub change: Change,
    pub groups: RefCell<Vec<adw::PreferencesGroup>>,
}

impl Page {
    fn change(self: &Rc<Self>, action: ModuleAction) {
        let page = self.clone();
        // One change at a time.
        self.page.set_sensitive(false);
        let refused = move |pane: Option<ModulePane>| {
            page.page.set_sensitive(true);
            if let Some(pane) = pane {
                page.show(pane);
            }
        };
        (self.change)(action, Box::new(refused));
    }

    /// Show `pane` in place of what the page has.
    pub fn show(self: &Rc<Self>, pane: ModulePane) {
        for group in self.groups.take() {
            self.page.remove(&group);
        }
        if let Some(problem) = &pane.problem {
            let g = adw::PreferencesGroup::new();
            let row = detail_row(problem, "", true);
            row.set_title_lines(0);
            row.set_widget_name("module.problem");
            g.add(&row);
            self.add(g);
        }
        if !pane.notes.is_empty() {
            let g = adw::PreferencesGroup::new();
            for note in &pane.notes {
                let row = detail_row(note, "", false);
                row.set_title_lines(0);
                row.set_widget_name("module.note");
                g.add(&row);
            }
            self.add(g);
        }
        self.add(self.modules(&pane));
        self.add(self.cables(&pane));
    }

    fn add(&self, group: adw::PreferencesGroup) {
        self.page.add(&group);
        self.groups.borrow_mut().push(group);
    }

    fn modules(self: &Rc<Self>, pane: &ModulePane) -> adw::PreferencesGroup {
        let g = adw::PreferencesGroup::builder()
            .title(UiString::Modules.text())
            .build();
        for module in &pane.modules {
            let row = detail_row(&module.title, &module.detail, module.refused);
            row.set_activatable(!self.running);
            row.set_widget_name(&format!("module.row.{}", module.at));
            let b = remove_button(&module.remove, self.running);
            b.set_widget_name(&format!("module.remove.{}", module.at));
            let (page, m) = (self.clone(), module.clone());
            b.connect_clicked(move |_| {
                let kind = AlertKind::RemoveModule {
                    title: m.title.clone(),
                    processors: m.processors,
                    cables: m.cables,
                    remembers: m.remembers,
                };
                let (then, at) = (page.clone(), m.at.clone());
                let remove = move || then.change(ModuleAction::Remove(at));
                crate::alerts::confirm(&page.app, &page.dialog, kind, remove);
            });
            row.add_suffix(&b);
            let (page, module, kinds) = (self.clone(), module.clone(), pane.kinds.clone());
            row.connect_activated(move |_| page.module_dialog(&kinds, Some(&module)));
            g.add(&row);
        }
        let title = UiString::AddAModule.text();
        let add = action_row("module.add", title, "list-add-symbolic", self.running);
        let (page, kinds) = (self.clone(), pane.kinds.clone());
        add.connect_activated(move |_| page.module_dialog(&kinds, None));
        g.add(&add);
        g
    }

    fn cables(self: &Rc<Self>, pane: &ModulePane) -> adw::PreferencesGroup {
        let g = adw::PreferencesGroup::builder()
            .title(UiString::Cables.text())
            .build();
        for cable in &pane.cables {
            let row = detail_row(&cable.title, &cable.detail, cable.refused);
            let b = remove_button(&cable.remove, self.running);
            let (page, ends) = (self.clone(), cable.ends.clone());
            b.connect_clicked(move |_| page.change(ModuleAction::Disconnect(ends.clone())));
            row.add_suffix(&b);
            g.add(&row);
        }
        let title = UiString::AddACable.text();
        let locked = self.running || !pane.can_add_cable;
        let add = action_row("cable.add", title, "list-add-symbolic", locked);
        let (page, ports) = (self.clone(), pane.free_ports.clone());
        add.connect_activated(move |_| page.cable_dialog(&ports));
        g.add(&add);
        if !pane.standard_cables {
            let title = UiString::UseTheStandardCables.text();
            let row = action_row("cable.standard", title, "edit-undo-symbolic", self.running);
            let page = self.clone();
            row.connect_activated(move |_| page.change(ModuleAction::StandardCables));
            g.add(&row);
        }
        g
    }

    /// Add a module, or change or move `module`.
    fn module_dialog(self: &Rc<Self>, kinds: &[ModuleKind], module: Option<&ModuleRow>) {
        // One type is not changed into another.
        let offered = |kind: &&ModuleKind| module.is_none_or(|module| module.kind == kind.id);
        let kinds: Vec<_> = kinds.iter().filter(offered).cloned().collect();
        let g = adw::PreferencesGroup::new();
        let names: Vec<&str> = kinds.iter().map(|kind| kind.name.as_str()).collect();
        let kind = adw::ComboRow::builder()
            .title(UiString::TypeLabel.text())
            .model(&gtk::StringList::new(&names))
            .build();
        let entry = |title: UiString| adw::EntryRow::builder().title(title.text()).build();
        let at = entry(UiString::ModuleLocation);
        let counts = entry(UiString::ProcessorsOnEachNodeBoard);
        if let Some(module) = module {
            at.set_text(&module.at);
            counts.set_text(&module.counts);
        }
        for (row, name) in [
            (kind.upcast_ref::<gtk::Widget>(), "module.type"),
            (at.upcast_ref(), "module.at"),
            (counts.upcast_ref(), "module.processors"),
        ] {
            row.set_widget_name(name);
            g.add(row);
        }

        let from = module.map(|module| module.at.clone());
        let entered = {
            let (kind, at, counts) = (kind.clone(), at.clone(), counts.clone());
            Rc::new(move || {
                let kind = kinds.get(kind.selected() as usize)?;
                counts.set_visible(kind.has_boards);
                let entry = ModuleEntry {
                    from: from.clone(),
                    kind: kind.id.clone(),
                    at: at.text().into(),
                    counts: counts.text().into(),
                };
                kind.complete(&entry).then_some(entry)
            })
        };
        let (title, button) = match module {
            Some(_) => (UiString::ChangeModule, UiString::Save),
            None => (UiString::AddAModule, UiString::Add),
        };
        let done = {
            let (page, entered) = (self.clone(), entered.clone());
            move || {
                if let Some(entry) = entered() {
                    page.change(ModuleAction::Save(entry));
                }
            }
        };
        let add = edit_dialog(&self.dialog, title, button, &g, done);
        let check = Rc::new(move || add.set_sensitive(entered().is_some()));
        check();
        for entry in [at, counts] {
            let check = check.clone();
            entry.connect_changed(move |_| check());
        }
        kind.connect_selected_notify(move |_| check());
    }

    fn cable_dialog(self: &Rc<Self>, ports: &[String]) {
        let g = adw::PreferencesGroup::new();
        let names: Vec<&str> = ports.iter().map(String::as_str).collect();
        let end = |name: &str, title: UiString| {
            let row = adw::ComboRow::builder()
                .title(title.text())
                .enable_search(true)
                .model(&gtk::StringList::new(&names))
                .selected(gtk::INVALID_LIST_POSITION)
                .build();
            row.set_widget_name(name);
            g.add(&row);
            row
        };
        let one = end("cable.from", UiString::CableFrom);
        let other = end("cable.to", UiString::CableTo);
        let (page, ports) = (self.clone(), ports.to_vec());
        let (from, to) = (one.clone(), other.clone());
        let done = move || {
            let port = |row: &adw::ComboRow| ports.get(row.selected() as usize).cloned();
            if let (Some(one), Some(other)) = (port(&one), port(&other)) {
                page.change(ModuleAction::Connect([one, other]));
            }
        };
        let add = edit_dialog(&self.dialog, UiString::AddACable, UiString::Add, &g, done);
        let check = {
            let (from, to) = (from.clone(), to.clone());
            let chosen = |row: &adw::ComboRow| row.selected() != gtk::INVALID_LIST_POSITION;
            Rc::new(move || add.set_sensitive(chosen(&from) && chosen(&to)))
        };
        check();
        for row in [from, to] {
            let check = check.clone();
            row.connect_selected_notify(move |_| check());
        }
    }
}

/// A small dialog over the settings, with its `Add` or `Save` button.
fn edit_dialog(
    parent: &adw::Dialog,
    title: UiString,
    button: UiString,
    group: &adw::PreferencesGroup,
    done: impl Fn() + 'static,
) -> gtk::Button {
    let dialog = adw::Dialog::builder()
        .title(title.text())
        .content_width(420)
        .build();
    let page = adw::PreferencesPage::new();
    page.add(group);
    let add = gtk::Button::builder()
        .label(button.text())
        .name("module.done")
        .css_classes(["suggested-action"])
        .build();
    let header = adw::HeaderBar::new();
    header.pack_end(&add);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&page));
    dialog.set_child(Some(&view));
    let closing = dialog.clone();
    add.connect_clicked(move |_| {
        closing.close();
        done();
    });
    dialog.present(Some(parent));
    add
}
