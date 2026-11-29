use adw::subclass::prelude::*;
use gtk::{gio, glib};

mod imp {
    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/jdoiron94/Tidepool/window.ui")]
    pub struct TidepoolWindow {}

    #[glib::object_subclass]
    impl ObjectSubclass for TidepoolWindow {
        const NAME: &'static str = "TidepoolWindow";
        type Type = super::TidepoolWindow;
        type ParentType = adw::ApplicationWindow;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for TidepoolWindow {}
    impl WidgetImpl for TidepoolWindow {}
    impl WindowImpl for TidepoolWindow {}
    impl ApplicationWindowImpl for TidepoolWindow {}
    impl AdwApplicationWindowImpl for TidepoolWindow {}
}

glib::wrapper! {
    pub struct TidepoolWindow(ObjectSubclass<imp::TidepoolWindow>)
        @extends adw::ApplicationWindow, gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
            gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl TidepoolWindow {
    pub fn new(app: &adw::Application) -> Self {
        glib::Object::builder().property("application", app).build()
    }
}
