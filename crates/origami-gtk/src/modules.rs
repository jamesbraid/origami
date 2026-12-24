//! The Modules page of a machine's settings: the bricks or enclosures it is
//! made of, their node boards, and the cables between them.

use adw::prelude::*;
use origami_core::facade::UiString;
use origami_core::{ModuleEdit, ModuleSettings};
use origami_machine::Module;
use std::rc::Rc;

/// A button that takes the thing in its row out of the machine.
fn remove_button(what: &str, running: bool) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name("list-remove-symbolic")
        .tooltip_text(UiString::Remove.text())
        .valign(gtk::Align::Center)
        .sensitive(!running)
        .css_classes(["flat"])
        .build();
    b.update_property(&[gtk::accessible::Property::Label(&format!("Remove {what}"))]);
    b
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

/// What a change of the modules is handed to.
type Edit = Rc<dyn Fn(Vec<ModuleEdit>)>;

/// The modules a machine is made of, and the cables between them, in `page`.
pub fn fill(
    page: &adw::PreferencesPage,
    dialog: &adw::Dialog,
    settings: &ModuleSettings,
    running: bool,
    edit: Edit,
) {
    let g = adw::PreferencesGroup::builder().title("Modules").build();
    for module in &settings.modules {
        let row = adw::ActionRow::builder()
            .title(origami_core::describe_module(module))
            .activatable(!running)
            .build();
        row.set_widget_name(&format!("module.row.{}", module.at));
        let b = remove_button(&module.at, running);
        b.set_widget_name(&format!("module.remove.{}", module.at));
        let (remove, at) = (edit.clone(), module.at.clone());
        b.connect_clicked(move |_| remove(vec![ModuleEdit::Remove(at.clone())]));
        row.add_suffix(&b);
        let (edit, parent, all) = (edit.clone(), dialog.clone(), settings.clone());
        let module = module.clone();
        row.connect_activated(move |_| module_dialog(&parent, &all, Some(&module), edit.clone()));
        g.add(&row);
    }
    let add = action_row("module.add", "Add a module", "list-add-symbolic", running);
    {
        let (edit, parent, all) = (edit.clone(), dialog.clone(), settings.clone());
        add.connect_activated(move |_| module_dialog(&parent, &all, None, edit.clone()));
    }
    g.add(&add);
    page.add(&g);

    let g = adw::PreferencesGroup::builder().title("Cables").build();
    for cable in &settings.cables {
        let [one, other] = &cable.ends;
        let row = adw::ActionRow::builder()
            .title(format!("{one} to {other}"))
            .build();
        let b = remove_button(&format!("the cable from {one} to {other}"), running);
        let (edit, ends) = (edit.clone(), cable.ends.clone());
        b.connect_clicked(move |_| edit(vec![ModuleEdit::Disconnect(ends.clone())]));
        row.add_suffix(&b);
        g.add(&row);
    }
    let ports = settings.ports();
    let used = |port: &String| {
        settings
            .cables
            .iter()
            .any(|cable| cable.ends.contains(port))
    };
    let free: Vec<String> = ports.into_iter().filter(|port| !used(port)).collect();
    let add = action_row("cable.add", "Add a cable", "list-add-symbolic", running);
    {
        let (edit, parent) = (edit.clone(), dialog.clone());
        add.connect_activated(move |_| cable_dialog(&parent, &free, edit.clone()));
    }
    g.add(&add);
    if !settings.standard_cables {
        let title = "Use the standard cables";
        let row = action_row("cable.standard", title, "edit-undo-symbolic", running);
        row.connect_activated(move |_| edit(vec![ModuleEdit::StandardCables]));
        g.add(&row);
    }
    page.add(&g);
}

/// A small dialog over the settings, with its `Add` or `Save` button.
fn edit_dialog(
    parent: &adw::Dialog,
    title: &str,
    button: &str,
    group: &adw::PreferencesGroup,
    done: impl Fn() + 'static,
) -> gtk::Button {
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(420)
        .build();
    let page = adw::PreferencesPage::new();
    page.add(group);
    let add = gtk::Button::builder()
        .label(button)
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

/// Add a module, or change or move `module`.
fn module_dialog(
    parent: &adw::Dialog,
    settings: &ModuleSettings,
    module: Option<&Module>,
    edit: Edit,
) {
    let types: Vec<_> = match module {
        // One type is not changed into another.
        Some(module) => settings
            .types
            .iter()
            .filter(|t| t.name == module.kind)
            .cloned()
            .collect(),
        None => settings.types.clone(),
    };
    let g = adw::PreferencesGroup::new();
    let names: Vec<&str> = types.iter().map(|t| t.description.as_str()).collect();
    let kind = adw::ComboRow::builder()
        .title(UiString::TypeLabel.text())
        .model(&gtk::StringList::new(&names))
        .build();
    let at = adw::EntryRow::builder()
        .title("Location, such as 001c04")
        .build();
    let counts = adw::EntryRow::builder()
        .title("Processors on each node board, such as 4,4")
        .build();
    if let Some(module) = module {
        at.set_text(&module.at);
        let boards = module.nodes.iter().map(|board| board.to_string());
        counts.set_text(&boards.collect::<Vec<_>>().join(","));
    }
    let show_counts = {
        let (counts, types) = (counts.clone(), types.clone());
        move |kind: &adw::ComboRow| {
            let kind = types.get(kind.selected() as usize);
            counts.set_visible(kind.is_some_and(|kind| kind.nodes > 0));
        }
    };
    show_counts(&kind);
    kind.connect_selected_notify(show_counts);
    for (row, name) in [
        (kind.upcast_ref::<gtk::Widget>(), "module.type"),
        (at.upcast_ref(), "module.at"),
        (counts.upcast_ref(), "module.processors"),
    ] {
        row.set_widget_name(name);
    }
    g.add(&kind);
    g.add(&at);
    g.add(&counts);

    let entered = {
        let (kind, at, counts, old) = (kind, at.clone(), counts.clone(), module.cloned());
        move || {
            let kind = types.get(kind.selected() as usize)?;
            let place = at.text().trim().to_string();
            let nodes = match kind.nodes {
                0 => vec![],
                _ => counts
                    .text()
                    .split(',')
                    .map(|count| count.trim().parse::<u32>().ok())
                    .collect::<Option<Vec<_>>>()?,
            };
            let new = Module {
                at: place,
                kind: kind.name.clone(),
                nodes,
                partition: old.as_ref().and_then(|module| module.partition),
            };
            (!new.at.is_empty()).then_some(new)
        }
    };
    let entered = Rc::new(entered);
    let from = module.map(|module| module.at.clone());
    let (title, button) = match module {
        Some(module) => (format!("Module {}", module.at), "Save"),
        None => ("Add a module".into(), UiString::Add.text()),
    };
    let done = {
        let entered = entered.clone();
        move || {
            let Some(module) = entered() else { return };
            let to = module.at.clone();
            let moved = from.clone().filter(|from| *from != to);
            let moved = moved.map(|from| ModuleEdit::Move { from, to });
            edit(moved.into_iter().chain([ModuleEdit::Set(module)]).collect());
        }
    };
    let add = edit_dialog(parent, &title, button, &g, done);
    add.set_sensitive(entered().is_some());
    for entry in [at, counts] {
        let (add, entered) = (add.clone(), entered.clone());
        entry.connect_changed(move |_| add.set_sensitive(entered().is_some()));
    }
}

fn cable_dialog(parent: &adw::Dialog, ports: &[String], edit: Edit) {
    let g = adw::PreferencesGroup::new();
    let names: Vec<&str> = ports.iter().map(String::as_str).collect();
    let end = |name: &str, title: &str| {
        let row = adw::ComboRow::builder()
            .title(title)
            .enable_search(true)
            .model(&gtk::StringList::new(&names))
            .build();
        row.set_widget_name(name);
        g.add(&row);
        row
    };
    let (one, other) = (end("cable.from", "From"), end("cable.to", "To"));
    let ports = ports.to_vec();
    let done = move || {
        let port = |row: &adw::ComboRow| ports.get(row.selected() as usize).cloned();
        if let (Some(one), Some(other)) = (port(&one), port(&other)) {
            edit(vec![ModuleEdit::Connect([one, other])]);
        }
    };
    edit_dialog(parent, "Add a cable", UiString::Add.text(), &g, done);
}
