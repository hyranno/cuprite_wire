//! The warnings the models give ([`DeviceIo::warn`](super::DeviceIo::warn)).

/// The number of different messages of a device that are kept in a run, so that a message with a
/// value in it does not fill the memory in a long run.
const MAX_MESSAGES: usize = 20;

/// The warnings of a device in a run.
#[derive(Debug, Default)]
pub(super) struct DeviceWarnings {
    device: String,
    /// The different messages with the time each was first given at.
    messages: Vec<(String, f64)>,
    /// How many of `messages` are taken ([`DeviceWarnings::take_new`]).
    taken: usize,
    /// How many times another message was given after [`MAX_MESSAGES`].
    omitted: usize,
}

impl DeviceWarnings {
    pub(super) fn new(device: &str) -> Self {
        DeviceWarnings {
            device: device.to_string(),
            ..Self::default()
        }
    }

    /// Keeps and logs `message`, unless it was given before or there are too many.
    pub(super) fn add(&mut self, time: f64, message: &str) {
        if self.messages.iter().any(|(kept, _)| kept == message) {
            return;
        }
        if self.messages.len() == MAX_MESSAGES {
            self.omitted += 1;
            return;
        }
        self.messages.push((message.to_string(), time));
        log::warn!("{}", self.text(self.messages.len() - 1));
    }

    fn text(&self, index: usize) -> String {
        let (message, time) = &self.messages[index];
        format!("the device {:?} at {time:e} s: {message}", self.device)
    }

    /// The warnings given since the last call.
    pub(super) fn take_new(&mut self) -> impl Iterator<Item = String> {
        let new = std::mem::replace(&mut self.taken, self.messages.len())..self.messages.len();
        new.map(|index| self.text(index))
    }

    /// The warning about the messages that were not kept, if any.
    pub(super) fn omitted(&self) -> Option<String> {
        (self.omitted > 0).then(|| {
            format!(
                "the device {:?} gave other warnings {} more times: only the first {MAX_MESSAGES} \
                 different ones are kept",
                self.device, self.omitted
            )
        })
    }
}

/// `reason`, why a run failed, followed by the `warnings` of its models, which may explain it.
pub(super) fn with_warnings(mut reason: String, warnings: &[String]) -> String {
    if !warnings.is_empty() {
        reason.push_str("\nwarnings of the models:");
        for warning in warnings {
            reason.push_str("\n  ");
            reason.push_str(warning);
        }
    }
    reason
}
