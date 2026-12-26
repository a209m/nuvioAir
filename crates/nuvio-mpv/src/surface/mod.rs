pub mod linux;
pub mod macos;
pub mod windows;

pub use linux::{LinuxBootPlan, LinuxRenderTier, LinuxSessionProbe, XCompositeOverlayState};
pub use macos::{MacVideoBackend, clamp_edr_peak_nits, macos_video_options, split_avfoundation_volume};
pub use windows::{VideoHostMode, build_rtx_vf_chain};
