//! Voices: the microphone out as Opus, and the call in through a small jitter buffer.
//!
//! Everything is 48 kHz mono in 20 ms frames of [`FRAME`] samples. Meet sends each speaker on one of a few
//! streams, as Opus or as RED (RFC 2198: older frames before the new one).
#![expect(
  clippy::as_conversions,
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  clippy::cast_precision_loss,
  reason = "sample and level arithmetic"
)]

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use bytes::Bytes;

/// Samples in a frame: 20 ms at 48 kHz.
pub const FRAME: usize = 960;
/// One frame of sound.
pub type Frame = Vec<f32>;

/// The payload type Meet sends RED under.
const RED: u8 = 63;
/// How many packets a stream holds before it starts: from the fewest, up to the most as its packets come late.
const LEAST_DEPTH: usize = 3;
const MOST_DEPTH: usize = 12;
/// After this many packets in time (10 seconds), a stream needs to hold one fewer.
const STEADY: u32 = 500;
/// A stream that holds this many packets more than it needs skips ahead, whatever is being said.
const BEHIND: usize = 10;
/// After this many turns with no packet and none waiting, a stream is quiet until its next one.
const QUIET_AFTER: u32 = 3;
/// After this many turns with no packet while later ones wait, the stream goes on from the oldest it holds.
const LOST_AFTER: u32 = 5;

/// The microphone's encoder: full-band Opus for speech, with error correction for a lossy path.
pub struct Encoder {
  opus: opus::Encoder,
  packet: Vec<u8>,
}

impl Encoder {
  /// An encoder at 64 kbit/s.
  pub fn new() -> Result<Self> {
    let mut opus = opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip)?;
    opus.set_bitrate(opus::Bitrate::Bits(64_000))?;
    opus.set_inband_fec(true)?;
    opus.set_packet_loss_perc(10)?;
    Ok(Self { opus, packet: vec![0; 1500] })
  }

  /// One frame as a packet's payload, and its loudness.
  pub fn encode(&mut self, frame: &[f32]) -> Result<(Bytes, Level)> {
    let size = self.opus.encode_float(frame, &mut self.packet)?;
    Ok((
      Bytes::copy_from_slice(self.packet.get(..size).unwrap_or_default()),
      Level::of(frame),
    ))
  }
}

/// How loud a frame is, as the RTP extension says it: decibels below full scale, 0 (loudest) to 127.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level(pub u8);

impl Level {
  /// The loudness of `frame`.
  pub fn of(frame: &[f32]) -> Self {
    let power = frame.iter().map(|sample| sample * sample).sum::<f32>() / frame.len().max(1) as f32;
    Self((-10.0 * power.max(1e-13).log10()).round().clamp(0.0, 127.0) as u8)
  }

  /// Loud enough to be someone speaking.
  pub const fn speech(self) -> bool {
    self.0 < 50
  }
}

/// The frames of a RED payload, newest first: each with how many samples before the newest it was said, and its Opus
/// data. The older ones are copies of what the packets before carried.
pub fn red_frames(payload: &Bytes) -> Option<Vec<(usize, Bytes)>> {
  let (mut at, mut older) = (0, Vec::new());
  while *payload.get(at)? & 0x80 != 0 {
    let (high, middle, low) = (*payload.get(at + 1)?, *payload.get(at + 2)?, *payload.get(at + 3)?);
    let offset = (usize::from(high) << 6) | usize::from(middle >> 2);
    older.push((offset, (usize::from(middle & 0x03) << 8) | usize::from(low)));
    at += 4;
  }
  at += 1;
  let mut frames = Vec::with_capacity(older.len() + 1);
  for (offset, size) in older {
    let end = at + size;
    if end > payload.len() {
      return None;
    }
    frames.push((offset, payload.slice(at..end)));
    at = end;
  }
  if at > payload.len() {
    return None;
  }
  frames.push((0, payload.slice(at..)));
  frames.reverse();
  Some(frames)
}

/// One stream being played: its packets by sequence number, waiting for their turn.
struct Stream {
  decoder: opus::Decoder,
  waiting: HashMap<u16, Bytes>,
  /// The sequence number whose turn is next.
  next: u16,
  started: bool,
  /// Turns its first packet has waited for the stream to start.
  held: usize,
  /// Turns in a row with no packet.
  missed: u32,
  /// Turns in a row with nothing waiting at all.
  dry: usize,
  /// How many packets it holds before it starts, and tries to stay at.
  depth: usize,
  /// Packets in time since `depth` last changed.
  steady: u32,
  /// The newest packet's sequence number and timestamp.
  newest: (u16, u32),
}

/// What a player has done, for the log.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
  /// Packets decoded in their turn.
  pub played: u64,
  /// Missing packets rebuilt from the next one's error correction.
  pub rebuilt: u64,
  /// Missing packets the decoder guessed.
  pub guessed: u64,
  /// Packets dropped to catch up.
  pub skipped: u64,
  /// Packets that came after their turn.
  pub late: u64,
}

/// Plays the call: every 20 ms [`Player::turn`] decodes the next packet of each stream and mixes them.
///
/// - A lost packet is taken from the copy the next one carries (RED), rebuilt from its error correction, or guessed.
/// - A stream with nothing waiting is late, not lost: the decoder fills in and the stream waits, so what was said is
///   still heard. It then holds as much more as it lacked, and less again after a while in time.
/// - A stream that holds more than it needs catches up where nobody speaks.
#[derive(Default)]
pub struct Player {
  streams: BTreeMap<u32, Stream>,
  /// What was done so far.
  pub counts: Counts,
}

impl Player {
  /// Takes a voice packet: its stream, sequence number, timestamp, payload type, and payload.
  pub fn push(&mut self, ssrc: u32, sequence: u16, timestamp: u32, kind: u8, payload: &Bytes) -> Result<()> {
    let frames = if kind == RED {
      red_frames(payload).unwrap_or_default()
    } else {
      vec![(0, payload.clone())]
    };
    let mut frames = frames.into_iter();
    let Some((_, payload)) = frames.next().filter(|(_, payload)| !payload.is_empty()) else {
      return Ok(());
    };
    let stream = match self.streams.entry(ssrc) {
      std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
      std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Stream {
        decoder: opus::Decoder::new(48000, opus::Channels::Mono)?,
        waiting: HashMap::new(),
        next: sequence,
        started: false,
        held: 0,
        missed: 0,
        dry: 0,
        depth: LEAST_DEPTH,
        steady: 0,
        newest: (sequence, timestamp),
      }),
    };
    stream.arrived(sequence, timestamp);
    let resting = !stream.started && stream.waiting.is_empty();
    if resting {
      stream.next = sequence;
      stream.held = 0;
    } else if before(sequence, stream.next) {
      if stream.started {
        self.counts.late += 1;
        return Ok(());
      }
      stream.next = sequence;
    }
    stream.waiting.insert(sequence, payload);
    // A stream at rest may have played the frames before this one already.
    if !resting {
      for (offset, copy) in frames {
        let Ok(back) = u16::try_from(offset / FRAME) else {
          continue;
        };
        let older = sequence.wrapping_sub(back);
        if back > 0 && offset.is_multiple_of(FRAME) && !copy.is_empty() && !before(older, stream.next) {
          stream.waiting.entry(older).or_insert(copy);
        }
      }
    }
    Ok(())
  }

  /// The next 20 ms of the call, or `None` while nobody is heard.
  pub fn turn(&mut self) -> Option<Frame> {
    let mut mix = vec![0.0_f32; FRAME];
    let mut any = false;
    for stream in self.streams.values_mut() {
      if let Some(decoded) = stream.turn(&mut self.counts) {
        for (out, sample) in mix.iter_mut().zip(decoded) {
          *out += sample;
        }
        any = true;
      }
    }
    any.then(|| {
      for sample in &mut mix {
        *sample = sample.clamp(-1.0, 1.0);
      }
      mix
    })
  }
}

/// Whether the packet `sequence` comes before `other`, across the number's wrap.
const fn before(sequence: u16, other: u16) -> bool {
  sequence.wrapping_sub(other).cast_signed() < 0
}

impl Stream {
  /// Learns from when a packet came how much the stream has to hold.
  fn arrived(&mut self, sequence: u16, timestamp: u32) {
    let (newest, at) = self.newest;
    let ahead = sequence.wrapping_sub(newest);
    if ahead == 0 || before(sequence, newest) {
      return;
    }
    // Sent right after the one before it, by its timestamp, yet the stream ran dry: it was late. After a pause the
    // sender made, the timestamp is further on.
    let without_pause = timestamp.wrapping_sub(at) == u32::from(ahead) * FRAME as u32;
    if self.dry > 0 && without_pause {
      self.depth = (self.depth + self.dry).min(MOST_DEPTH);
      self.steady = 0;
    } else {
      self.steady += 1;
      if self.steady >= STEADY {
        self.depth = (self.depth - 1).max(LEAST_DEPTH);
        self.steady = 0;
      }
    }
    self.dry = 0;
    self.newest = (sequence, timestamp);
  }

  /// This stream's next frame, when it has one.
  fn turn(&mut self, counts: &mut Counts) -> Option<Frame> {
    if self.waiting.is_empty() {
      self.dry += 1;
    }
    if !self.started {
      if self.waiting.is_empty() {
        return None;
      }
      self.held += 1;
      if self.waiting.len() < self.depth && self.held <= self.depth {
        return None;
      }
      self.started = true;
      self.missed = 0;
    }
    if self.waiting.len() > self.depth + BEHIND || (self.missed >= LOST_AFTER && !self.waiting.is_empty()) {
      while self.waiting.len() > self.depth || !self.waiting.contains_key(&self.next) {
        if self.waiting.remove(&self.next).is_some() {
          counts.skipped += 1;
        }
        self.next = self.next.wrapping_add(1);
      }
    }
    let frame = self.decode(counts)?;
    // More than it needs is waiting: a frame nobody speaks in is left out.
    if self.waiting.len() > self.depth && self.waiting.contains_key(&self.next) && !Level::of(&frame).speech() {
      counts.skipped += 1;
      return self.decode(counts);
    }
    Some(frame)
  }

  /// Decodes the packet whose turn it is, or makes up for it.
  fn decode(&mut self, counts: &mut Counts) -> Option<Frame> {
    // A packet may hold up to 120 ms; a rebuilt or guessed frame is asked for as 20 ms.
    let mut pcm = vec![0.0_f32; FRAME * 6];
    let decoded = if let Some(data) = self.waiting.remove(&self.next) {
      self.missed = 0;
      counts.played += 1;
      self.next = self.next.wrapping_add(1);
      self.decoder.decode_float(&data, &mut pcm, false)
    } else if self.waiting.is_empty() {
      if self.missed >= QUIET_AFTER {
        self.started = false;
        return None;
      }
      // Late, as far as anyone can tell: its turn stays.
      self.missed += 1;
      counts.guessed += 1;
      self.decoder.decode_float(&[], pcm.get_mut(..FRAME)?, false)
    } else {
      self.missed += 1;
      self.next = self.next.wrapping_add(1);
      let one = pcm.get_mut(..FRAME)?;
      if let Some(after) = self.waiting.get(&self.next) {
        counts.rebuilt += 1;
        self.decoder.decode_float(after, one, true)
      } else {
        counts.guessed += 1;
        self.decoder.decode_float(&[], one, false)
      }
    };
    pcm.truncate(decoded.ok()?.min(FRAME));
    Some(pcm)
  }
}

#[cfg(test)]
mod tests {
  use bytes::Bytes;

  use super::{Encoder, FRAME, Level, MOST_DEPTH, Player, RED, red_frames};

  fn tone(frames: usize) -> Vec<Vec<f32>> {
    (0..frames)
      .map(|frame| {
        (0..FRAME)
          .map(|at| (((frame * FRAME + at) as f32) * 0.06).sin() * 0.5)
          .collect()
      })
      .collect()
  }

  #[test]
  fn loudness_is_decibels_below_full_scale() {
    assert_eq!(Level::of(&[1.0; FRAME]), Level(0));
    assert_eq!(Level::of(&[0.0; FRAME]), Level(127));
    assert_eq!(Level::of(&[0.1; FRAME]), Level(20));
    assert!(Level(20).speech() && !Level(70).speech());
  }

  #[test]
  fn red_gives_its_newest_frame_and_the_copies() {
    // One older block of 2 bytes, 960 samples back (14-bit offset, 10-bit length), then the primary's header.
    let payload = Bytes::from_static(&[0x80 | 0x6f, 0x0f, 0x00, 0x02, 111, 0xaa, 0xbb, 0x01, 0x02, 0x03]);
    let frames = red_frames(&payload).unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!((frames[0].0, &frames[0].1[..]), (0, &[0x01, 0x02, 0x03][..]));
    assert_eq!((frames[1].0, &frames[1].1[..]), (960, &[0xaa, 0xbb][..]));
    // No older block: only the primary's header.
    assert_eq!(red_frames(&Bytes::from_static(&[111, 0x09])).unwrap().len(), 1);
    assert!(red_frames(&Bytes::from_static(&[0x80 | 0x6f, 0x00])).is_none());
    assert!(red_frames(&Bytes::from_static(&[0x80 | 0x6f, 0x0f, 0x00, 0x09, 111, 0x01])).is_none());
  }

  /// Plays `packets` (when each comes in ms, its sequence number, its payload type, and its payload), a turn every
  /// 20 ms for `turns`.
  fn play(packets: &[(u32, u16, u8, Bytes)], turns: u32) -> Player {
    let mut player = Player::default();
    for turn in 0..turns {
      for (at, sequence, kind, payload) in packets {
        if at / 20 == turn {
          let timestamp = u32::from(*sequence) * FRAME as u32;
          player.push(1, *sequence, timestamp, *kind, payload).unwrap();
        }
      }
      player.turn();
    }
    player
  }

  #[test]
  fn late_packets_are_heard_and_the_stream_learns_to_wait() {
    let mut encoder = Encoder::new().unwrap();
    let mut packets = Vec::new();
    // Every second the network holds what is sent for 160 ms, then delivers it at once, as busy Wi-Fi does.
    for (index, frame) in tone(500).iter().enumerate() {
      let sent = u32::try_from(index).unwrap() * 20;
      let at = if sent % 1000 >= 840 {
        sent - sent % 1000 + 1000
      } else {
        sent
      };
      packets.push((at, u16::try_from(index).unwrap(), 111, encoder.encode(frame).unwrap().0));
    }
    let player = play(&packets, 520);
    assert_eq!(player.counts.late, 0);
    assert_eq!(player.counts.skipped, 0);
    assert_eq!(player.counts.played, 500);
    // Only the first holdups are heard as gaps, and the three frames after the end.
    assert!(player.counts.guessed <= 9, "{:?}", player.counts);
    assert!(player.streams[&1].depth <= MOST_DEPTH);
  }

  #[test]
  fn a_lost_packet_is_played_from_its_copy() {
    let mut encoder = Encoder::new().unwrap();
    let mut packets: Vec<(u32, u16, u8, Bytes)> = Vec::new();
    let mut last = Bytes::new();
    for (index, frame) in tone(50).iter().enumerate() {
      let (data, _) = encoder.encode(frame).unwrap();
      let size = u16::try_from(last.len()).unwrap().to_be_bytes();
      let mut red = vec![0x80 | 0x6f, 0x0f, size[0], size[1], 111];
      red.extend_from_slice(&last);
      red.extend_from_slice(&data);
      // One in ten is lost.
      if index % 10 != 5 {
        packets.push((
          u32::try_from(index).unwrap() * 20,
          u16::try_from(index).unwrap(),
          RED,
          red.into(),
        ));
      }
      last = data;
    }
    let player = play(&packets, 60);
    assert_eq!(player.counts.played, 50);
    assert_eq!(player.counts.rebuilt, 0);
  }

  #[test]
  fn a_pause_of_the_sender_is_not_lateness() {
    let mut encoder = Encoder::new().unwrap();
    let mut player = Player::default();
    for (index, frame) in tone(20).iter().enumerate() {
      let index = u16::try_from(index).unwrap();
      // Half a second passes, by the sender's own clock, before the eleventh.
      let pause = if index >= 10 { 25 } else { 0 };
      if index == 10 {
        for _ in 0..25 {
          player.turn();
        }
      }
      let timestamp = (u32::from(index) + pause) * FRAME as u32;
      player
        .push(1, index, timestamp, 111, &encoder.encode(frame).unwrap().0)
        .unwrap();
      player.turn();
    }
    assert_eq!(player.streams[&1].depth, super::LEAST_DEPTH);
  }

  #[test]
  fn packets_play_in_order_and_a_gap_is_filled() {
    let mut encoder = Encoder::new().unwrap();
    let mut player = Player::default();
    let frames = tone(12);
    for (index, frame) in frames.iter().enumerate() {
      // The fifth packet is lost; the seventh and eighth come swapped.
      let sequence = match index {
        4 => continue,
        6 => 7,
        7 => 6,
        other => other,
      };
      let (payload, _) = encoder.encode(frames.get(sequence).unwrap_or(frame)).unwrap();
      player
        .push(1, 1000 + u16::try_from(sequence).unwrap(), 0, 111, &payload)
        .unwrap();
    }
    let mut heard = 0;
    while let Some(frame) = player.turn() {
      assert_eq!(frame.len(), FRAME);
      heard += 1;
    }
    // Every turn from the first packet to the last gave a frame, then three more guessed before the quiet.
    assert_eq!(heard, 15);
    assert_eq!(player.counts.played, 11);
    assert_eq!(player.counts.rebuilt + player.counts.guessed, 4);
    assert_eq!(player.counts.late, 0);
  }

  #[test]
  fn a_packet_after_its_turn_is_late() {
    let mut encoder = Encoder::new().unwrap();
    let mut player = Player::default();
    let frames = tone(5);
    for (index, frame) in frames.iter().enumerate().skip(1) {
      let (payload, _) = encoder.encode(frame).unwrap();
      player.push(9, u16::try_from(index).unwrap(), 0, 111, &payload).unwrap();
    }
    assert!(player.turn().is_some());
    let (payload, _) = encoder.encode(frames.first().unwrap()).unwrap();
    player.push(9, 0, 0, 111, &payload).unwrap();
    assert_eq!(player.counts.late, 1);
  }
}
