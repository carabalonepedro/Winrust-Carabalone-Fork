//! Renderer quality presets and automatic frame-time stepping.

/// How far the renderer may simplify glass to keep up with the display.
///
/// Set it with [`Context::quality`](crate::Context::quality). The step in
/// effect is in [`FrameStats::quality`](super::FrameStats::quality).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Quality {
    /// Full quality, a step lower while large frames take longer than
    /// [`Quality::AUTO_BUDGET_MS`] on the GPU, and back up once there is room
    /// again. The default for windows. It needs a GPU that can time frames;
    /// elsewhere it stays at full quality.
    #[default]
    Auto,
    /// Always full quality. [`Headless`](crate::headless::Headless) starts
    /// with it, so renders are the same on every machine.
    Full,
    /// Glass casts no shadow, so it covers only its own body. This saves the
    /// most: glass costs by the pixels it covers.
    Reduced,
    /// The least work: no shadow, no rainbow edges, no light spilled onto
    /// edges, and blur read with plain filtering.
    Low,
}

impl Quality {
    /// GPU time per frame above which [`Quality::Auto`] steps down.
    pub const AUTO_BUDGET_MS: f32 = 14.0;

    pub(super) fn step(self) -> u32 {
        match self {
            Quality::Auto | Quality::Full => 0,
            Quality::Reduced => 1,
            Quality::Low => 2,
        }
    }

    pub(super) fn from_step(step: u32) -> Self {
        match step {
            0 => Quality::Full,
            1 => Quality::Reduced,
            _ => Quality::Low,
        }
    }
}

/// Frames in a row over the budget before [`Quality::Auto`] steps down.
pub(super) const AUTO_OVER: u32 = 3;
/// Frames in a row with room to spare before it steps back up.
pub(super) const AUTO_UNDER: u32 = 120;

/// The automatic quality step: follows the GPU time of frames that redraw a
/// large part of the window.
#[derive(Default)]
pub(super) struct AutoQuality {
    pub(super) step: u32,
    over: u32,
    under: u32,
}

impl AutoQuality {
    /// Takes the time of one frame. Returns true when the step changed.
    pub(super) fn feed(&mut self, ms: f32) -> bool {
        let budget = Quality::AUTO_BUDGET_MS;
        if ms > budget {
            self.under = 0;
            self.over += 1;
            if self.over >= AUTO_OVER && self.step < 2 {
                self.step += 1;
                self.over = 0;
                return true;
            }
        } else if ms * 1.8 < budget {
            // A step up costs more than this frame did; only with room to spare.
            self.over = 0;
            self.under += 1;
            if self.under >= AUTO_UNDER && self.step > 0 {
                self.step -= 1;
                self.under = 0;
                return true;
            }
        } else {
            self.over = 0;
            self.under = 0;
        }
        false
    }
}
