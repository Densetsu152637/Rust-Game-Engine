use crate::{Result, UplinkPacket, VoiceCodec, VoiceError, VoiceLimits};

/// Speaker-side packetizer: encodes fixed-size PCM frames into uplink packets.
pub struct VoiceSender {
    codec: Box<dyn VoiceCodec>,
    limits: VoiceLimits,
    channel: u8,
    sequence: u32,
    timestamp: u32,
    scratch: Vec<u8>,
}
impl VoiceSender {
    /// A sender starting at sequence and timestamp zero.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceError::Invalid`] for invalid limits or a codec frame size outside them.
    pub fn new(codec: Box<dyn VoiceCodec>, limits: VoiceLimits, channel: u8) -> Result<Self> {
        limits.validate()?;
        if codec.frame_samples() == 0 || codec.frame_samples() > limits.max_frame_samples {
            return Err(VoiceError::Invalid("codec frame size outside voice limits"));
        }
        Ok(Self {
            codec,
            limits,
            channel,
            sequence: 0,
            timestamp: 0,
            scratch: Vec::new(),
        })
    }
    /// Channel of the following packets.
    pub fn set_channel(&mut self, channel: u8) {
        self.channel = channel;
    }
    /// Samples `encode_frame` expects.
    pub fn frame_samples(&self) -> usize {
        self.codec.frame_samples()
    }
    /// Advances media time for capture samples that were not sent (mute or overflow).
    /// Sequence numbers advance only for transmitted packets.
    pub fn advance_timestamp(&mut self, samples: u32) {
        self.timestamp = self.timestamp.wrapping_add(samples);
    }
    /// Replaces codec state without restarting packet sequence or media time.
    /// The replacement must use the same negotiated PCM profile.
    ///
    /// # Errors
    ///
    /// Returns [`VoiceError::Invalid`] when the profile differs.
    pub fn replace_codec(&mut self, codec: Box<dyn VoiceCodec>) -> Result<()> {
        if codec.sample_rate() != self.codec.sample_rate()
            || codec.frame_samples() != self.codec.frame_samples()
        {
            return Err(VoiceError::Invalid(
                "replacement codec profile differs from sender",
            ));
        }
        self.scratch.fill(0);
        self.scratch.clear();
        self.codec = codec;
        Ok(())
    }
    /// Encodes one frame. `position` is an optional claim the server may ignore.
    /// Set `end_of_talkspurt` on the final frame before going silent.
    ///
    /// # Errors
    ///
    /// Returns the codec's error, or [`VoiceError::Invalid`] when the payload or position cannot
    /// be packetized. The sequence and timestamp do not advance on error.
    pub fn encode_frame(
        &mut self,
        pcm: &[i16],
        position: Option<[f32; 3]>,
        end_of_talkspurt: bool,
    ) -> Result<Vec<u8>> {
        self.scratch.clear();
        self.codec.encode(pcm, &mut self.scratch)?;
        let packet = UplinkPacket {
            channel: self.channel,
            sequence: self.sequence,
            timestamp: self.timestamp,
            position,
            end_of_talkspurt,
            payload: std::mem::take(&mut self.scratch),
        };
        let bytes = packet.encode(&self.limits)?;
        self.scratch = packet.payload;
        self.sequence = self.sequence.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(pcm.len() as u32);
        Ok(bytes)
    }
}
