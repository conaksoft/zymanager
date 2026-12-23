//! The screens.

use std::rc::Rc;

use crate::ui::window::{Page, PageId};

pub mod access;
pub mod apps;
pub mod caches;
pub mod details;
pub mod history;
pub mod overview;
pub mod performance;
pub mod processes;
pub mod projects;
pub mod services;
pub mod settings;
pub mod startup;
pub mod users;

pub fn make(id: PageId) -> Rc<dyn Page> {
    match id {
        PageId::Access => Rc::new(access::AccessPage::new()),
        PageId::Overview => Rc::new(overview::OverviewPage::new()),
        PageId::Caches => Rc::new(caches::CachesPage::new()),
        PageId::Projects => Rc::new(projects::ProjectsPage::new()),
        PageId::Apps => Rc::new(apps::AppsPage::new()),
        PageId::Performance => Rc::new(performance::PerformancePage::new()),
        PageId::History => Rc::new(history::HistoryPage::new()),
        PageId::Startup => Rc::new(startup::StartupPage::new()),
        PageId::Users => Rc::new(users::UsersPage::new()),
        PageId::Details => Rc::new(details::DetailsPage::new()),
        PageId::Services => Rc::new(services::ServicesPage::new()),
        PageId::Settings => Rc::new(settings::SettingsPage::new()),
        PageId::Processes => Rc::new(processes::ProcessesPage::new()),
    }
}
