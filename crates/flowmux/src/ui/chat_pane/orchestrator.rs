// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use runtime::{Orchestrator, OrchestratorCatalog};

struct Role {
    model: Picker,
    effort: Picker,
    efforts: RefCell<HashMap<String, Menu>>,
}

impl Role {
    fn new(section: &gtk::Box, name: &str) -> Rc<Self> {
        let role = Rc::new(Self {
            model: picker(&format!("{name} model")),
            effort: picker(&format!("{name} effort")),
            efforts: RefCell::default(),
        });
        section.append(&label(name));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        role.model.widget.set_hexpand(true);
        row.append(&role.model.widget);
        row.append(&label("Effort"));
        row.append(&role.effort.widget);
        section.append(&row);
        let weak = Rc::downgrade(&role);
        role.model.widget.connect_selected_notify(move |_| {
            if let Some(role) = weak.upgrade() {
                role.update_effort(None);
            }
        });
        role
    }

    fn update_effort(&self, retain: Option<&str>) {
        if let Some(id) = take_id(&self.model) {
            if let Some(menu) = self.efforts.borrow().get(&id) {
                fill(&self.effort, menu, "Effort", retain);
            }
        }
    }

    fn setup(
        &self,
        catalog: &OrchestratorCatalog,
        models: &Menu,
        model: Option<&str>,
        retain: Option<&str>,
    ) {
        let old = take_id(&self.effort);
        let retain = retain.or(old.as_deref());
        let selected = models.choices.iter().find(|choice| {
            catalog
                .efforts
                .get(&choice.id)
                .is_some_and(|menu| menu.choices.iter().any(|c| Some(c.id.as_str()) == retain))
        });
        *self.efforts.borrow_mut() = models
            .choices
            .iter()
            .filter_map(|c| Some((c.id.clone(), catalog.efforts.get(&c.id)?.clone())))
            .collect();
        fill(
            &self.model,
            models,
            "Model",
            selected.map(|c| c.id.as_str()).or(model),
        );
        self.update_effort(retain);
    }
}

pub(in crate::ui) struct OrchestratorPickers {
    pub(super) section: gtk::Box,
    planner: Rc<Role>,
    executor: Rc<Role>,
}

impl OrchestratorPickers {
    pub(in crate::ui) fn new(parent: &gtk::Box) -> Self {
        let section = gtk::Box::new(gtk::Orientation::Vertical, 6);
        parent.append(&section);
        Self {
            planner: Role::new(&section, "Planner"),
            executor: Role::new(&section, "Executor"),
            section,
        }
    }

    // The outer menu groups agy's planner-specific model IDs into one Orchestrator row.
    pub(in crate::ui) fn setup(
        &self,
        catalog: &Catalog,
        model: Option<&str>,
        retain: Option<&Orchestrator>,
    ) -> Menu {
        let roles = &catalog.orchestrator;
        self.planner.setup(
            roles,
            &roles.planners,
            model,
            retain.map(|r| r.planner.as_str()),
        );
        self.executor.setup(
            roles,
            &roles.executors,
            None,
            retain.map(|r| r.executor.as_str()),
        );
        let mut models = catalog.models.clone();
        let mut grouped = false;
        let chosen = model
            .or(models.current.as_deref())
            .filter(|id| self.is_planner(id));
        models.choices.retain_mut(|choice| {
            if !self.is_planner(&choice.id) {
                return true;
            }
            if grouped || chosen.is_some_and(|id| id != choice.id) {
                return false;
            }
            grouped = true;
            choice.label = "Orchestrator".into();
            true
        });
        models
    }

    fn is_planner(&self, id: &str) -> bool {
        self.planner
            .model
            .ids
            .borrow()
            .iter()
            .any(|item| item == id)
    }

    pub(in crate::ui) fn show_for(&self, model: Option<&str>) {
        self.section
            .set_visible(model.is_some_and(|id| self.is_planner(id)));
    }

    pub(in crate::ui) fn model(&self, outer: Option<String>) -> Option<String> {
        if self.section.get_visible() {
            take_id(&self.planner.model)
        } else {
            outer
        }
    }

    pub(in crate::ui) fn selected(&self) -> Option<Box<Orchestrator>> {
        if !self.section.get_visible() {
            return None;
        }
        Some(Box::new(Orchestrator {
            planner: take_id(&self.planner.effort)?,
            executor: take_id(&self.executor.effort)?,
        }))
    }
}
