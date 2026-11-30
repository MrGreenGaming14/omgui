//! Live video for peers (feature `remote-video`): the launcher's toggle, saved in `[surfaces] video`, and the
//! encoder status it shows.

use std::sync::Arc;

use iced::widget::{column, row, space};
use iced::{Center, Element, Task};
use loa_contracts::surface::{Encoding, StreamInfo};
use loa_surfaces::SurfaceHub;
use loa_surfaces::proto::video::{LiveVideo, stream_info};

use super::{Message, State, launcher::section};
use crate::area::Ctx;
use crate::kit::icons::Icon;
use crate::kit::theme::{SpaceRole as Sp, sp};
use crate::surface::decode::encoding_name;
use crate::surface::theme;

/// Live video encoding for viewers across the network; tabs in this app always get the source frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Status {
    pub enabled: bool,
    /// What network viewers get; `None` while the machine's encoders are tried.
    pub encoder: Option<StreamInfo>,
    /// Hardware encoders that work here, e.g. `h264_vaapi`.
    pub hardware: Vec<String>,
}

/// The toggle's state, and the task trying this machine's encoders.
pub(super) fn start(hub: &Arc<SurfaceHub>) -> (Status, Task<Message>) {
    let (status, hub) = (Status { enabled: hub.video().enabled(), ..Status::default() }, Arc::clone(hub));
    (status, Task::perform(async move { hub.video().encoders().await }, Message::Encoders))
}

pub(super) fn set(state: &mut State, enabled: bool, ctx: &mut Ctx) -> Task<Message> {
    if enabled == state.video.enabled {
        return Task::none();
    }
    state.video.enabled = enabled;
    State::save(ctx, |settings| settings.video = enabled);
    let hub = Arc::clone(&state.hub);
    Task::future(async move { hub.video().set_enabled(enabled).await }).discard()
}

/// The encoder the renderer here gets (it decodes H.264) and the hardware encoders that work.
pub(super) fn status(enabled: bool, encoders: &LiveVideo) -> Status {
    let encoder = encoders.choose(&[Encoding::H264]).map(|info| stream_info(&info));
    let hardware = encoders.encoders().iter().filter(|probe| probe.works() && probe.info.accel.is_hardware()).map(|probe| probe.info.name.trim_start_matches("ffmpeg ").to_owned()).collect();
    Status { enabled, encoder, hardware }
}

/// The launcher section: the on/off toggle and the encoder in use.
pub(super) fn section_view(video: &Status) -> Element<'_, Message> {
    let toggle = |label, on| theme::choice(label, video.enabled == on, Some(Message::Video(on)));
    let choices = row![theme::hint("Encode browser and VM frames as video for peers"), space::horizontal(), toggle("On", true), toggle("Off", false)];
    let encoder = match &video.encoder {
        _ if !video.enabled => "Off: peers get frames as their source makes them (raw pixels, JPEG screencast)".to_owned(),
        None => "Trying this machine's encoders…".to_owned(),
        Some(s) if s.hardware => format!("{} with {}, hardware encoded", encoding_name(s.encoding), s.encoder),
        Some(s) => format!("No hardware encoder works here: {} with {}, software encoded", encoding_name(s.encoding), s.encoder),
    };
    let hardware = (video.hardware.len() > 1).then(|| Element::from(theme::hint(format!("Hardware encoders: {}", video.hardware.join(", ")))));
    let status = column![choices.spacing(sp(Sp::Xs)).align_y(Center), theme::hint(encoder), theme::hint("Tabs here show the source frames: no encode or decode in the way")];
    section((Icon::Monitor, "Live video"), status.push(hardware).spacing(sp(Sp::Xs)))
}
