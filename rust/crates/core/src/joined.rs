//! Several cameras in one picture, as the window that runs the cameras and the plugin that draws the picture tell each other about it.
//! In the Cameras window the picture is one more thing the first virtual camera can show.

use crate::media::PipelineFrame;
use crate::ui::UiSpec;
use std::sync::Arc;

/// Event::Custom name for a change in what Host::cameras lists.
pub const CAMERAS_CHANGED: &str = "cameras.changed";

/// UiEvent.ui and callback for sending a source's stream on, or no longer (Plugin::stream_sender).
pub const SENDER: &str = "sender";
pub const SEND: &str = "send";

/// A plugin that sends single streams on to other programs, the other way out for a camera with no virtual camera (Plugin::stream_sender).
#[derive(Clone, Debug, PartialEq)]
pub struct StreamSender {
    /// "PipeWire output", already in the person's language.
    pub name: String,
    pub icon: String,
}

/// The stream the picture goes out on, as that camera's picture was before the others were drawn in.
pub type OwnPicture = Arc<dyn Fn() -> Option<PipelineFrame> + Send + Sync>;

/// What a plugin that puts several cameras in one picture hands the window (Plugin::joined_picture).
#[derive(Clone)]
pub struct PictureSpec {
    /// The id its editor goes by in UiEvent.ui and set_ui_props. The window adds "shown" and "closed" to its callbacks, and "put-on",
    /// "take-off" and "layout-picked" (with the layout's name) for what a person does with the picture outside the editor.
    pub id: String,
    /// The editor, which the Cameras window shows in place of its grid.
    pub ui: UiSpec,
    /// "One picture", for a badge and the editor's title.
    pub short: String,
    pub icon: String,
    pub own: OwnPicture,
}

/// The picture as it is now (HostUi::show_picture).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PictureNow {
    /// It goes out in place of a single camera.
    pub on: bool,
    /// The cameras in the layout that goes out: (source id, the name it was put in under).
    pub cameras: Vec<(String, String)>,
    pub layouts: Vec<String>,
    /// The saved layout it is now, "" when it was changed since.
    pub layout: String,
    /// The editor holds a picture that doesn't go out, and whether there's anything in that.
    pub unseen: bool,
    pub can_show: bool,
}

/// A source's icon by its name, what it comes from (SourceAbout::system) and the colour a person gave it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceLook {
    pub icon: String,
    pub system: String,
    pub colour: String,
}

/// One source there is to put in the picture (HostSources::cameras).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraInfo {
    pub id: String,
    pub name: String,
    pub look: SourceLook,
    /// The virtual camera it has for itself, as apps list it. "" for one that has none.
    pub place: String,
    /// It has a place in the Cameras window, with or without a virtual camera, and isn't there only for the picture.
    pub placed: bool,
    /// It's one of the cameras in the Cameras window or streams already.
    pub used: bool,
    pub running: bool,
    /// It can start: a phone that's connected, a webcam that's plugged in.
    pub there: bool,
    /// The picture goes out on this one and no other camera could carry it, so it can't be taken out.
    pub needed: bool,
}
