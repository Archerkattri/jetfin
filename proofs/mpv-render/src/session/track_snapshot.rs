//! One track-list node plus aid and sid. "selected" alone cannot distinguish
//! automatic, disabled and secondary subtitle selections.

use super::{
    MAX_TRACK_COUNT, MAX_TRACK_TEXT_BYTES, MPV_FORMAT_FLAG, MPV_FORMAT_INT64, MPV_FORMAT_NODE,
    MPV_FORMAT_NODE_ARRAY, MPV_FORMAT_NODE_MAP, MPV_FORMAT_NONE, MPV_FORMAT_STRING,
    MpvEventProperty, MpvNode, RawTrack, TrackInventory, TrackInventoryError as Error,
    parse_track_inventory,
};
use std::ffi::{CStr, c_char};

const MAX_FIELDS: usize = 128;

#[derive(Clone, Copy)]
pub(super) enum Part {
    Tracks,
    Audio,
    Subtitle,
}

impl Part {
    pub(super) const ALL: [Self; 3] = [Self::Tracks, Self::Audio, Self::Subtitle];

    pub(super) fn property(self) -> (&'static CStr, i32) {
        match self {
            Self::Tracks => (c"track-list", MPV_FORMAT_NODE),
            Self::Audio => (c"aid", MPV_FORMAT_STRING),
            Self::Subtitle => (c"sid", MPV_FORMAT_STRING),
        }
    }
}

pub(super) struct Snapshot {
    session: u64,
    generation: u64,
    remaining: usize,
    tracks: Vec<RawTrack>,
    audio: Option<String>,
    subtitle: Option<String>,
}

impl Snapshot {
    pub(super) fn new(session: u64, generation: u64) -> Self {
        Self {
            session,
            generation,
            remaining: Part::ALL.len(),
            tracks: Vec::new(),
            audio: None,
            subtitle: None,
        }
    }

    /// Each part is removed from the outstanding request table before delivery.
    /// The caller must hold a live libmpv event for the duration of this call.
    pub(super) unsafe fn receive(
        &mut self,
        generation: u64,
        part: Part,
        code: i32,
        reply: Option<&MpvEventProperty>,
    ) -> Result<bool, Error> {
        if generation != self.generation {
            return Err(Error::StaleSnapshot);
        }
        let (name, format) = part.property();
        let property = || name.to_string_lossy().into_owned();
        if let Some(reply) =
            reply.filter(|p| code >= 0 && p.format != MPV_FORMAT_NONE && !p.data.is_null())
        {
            if reply.format != format {
                return Err(Error::UnexpectedPropertyFormat {
                    property: property(),
                    format: reply.format,
                });
            }
            match part {
                Part::Tracks => {
                    // SAFETY: A live, non-null node reply was checked above.
                    self.tracks = unsafe { tracks(&*reply.data.cast::<MpvNode>())? };
                }
                Part::Audio | Part::Subtitle => {
                    // SAFETY: STRING event data points to a borrowed char*.
                    let text =
                        unsafe { string(reply.data.cast::<*const c_char>().read_unaligned()) };
                    if matches!(part, Part::Audio) {
                        self.audio = text;
                    } else {
                        self.subtitle = text;
                    }
                }
            }
        } else if matches!(part, Part::Tracks) {
            return Err(if code < 0 {
                Error::PropertyReadFailed {
                    property: property(),
                    code,
                }
            } else {
                Error::InvalidTrackCount
            });
        }
        self.remaining -= 1;
        Ok(self.remaining == 0)
    }

    pub(super) fn finish(self) -> Result<TrackInventory, Error> {
        parse_track_inventory(
            self.tracks,
            self.audio.as_deref(),
            self.subtitle.as_deref(),
            self.session,
            self.generation,
        )
    }
}

fn malformed() -> Error {
    Error::InvalidPropertyValue {
        property: "track-list".into(),
    }
}

/// Copy only the bounded prefix of a libmpv-owned, NUL-terminated string.
unsafe fn string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut n = 0;
    // SAFETY: libmpv guarantees readable bytes through the first NUL.
    while n < MAX_TRACK_TEXT_BYTES && unsafe { *ptr.add(n) } != 0 {
        n += 1;
    }
    // SAFETY: The loop read exactly this prefix before the event expired.
    let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), n) };
    Some(String::from_utf8_lossy(bytes).into_owned())
}

unsafe fn tracks(root: &MpvNode) -> Result<Vec<RawTrack>, Error> {
    if root.format != MPV_FORMAT_NODE_ARRAY {
        return Err(Error::InvalidTrackCount);
    }
    // SAFETY: The node is borrowed from the current array-valued event.
    let list = unsafe { root.value.list.as_ref() }.ok_or(Error::InvalidTrackCount)?;
    let count = usize::try_from(list.count).map_err(|_| Error::InvalidTrackCount)?;
    if count > MAX_TRACK_COUNT {
        return Err(Error::TooManyTracks {
            count,
            limit: MAX_TRACK_COUNT,
        });
    }
    if count != 0 && list.values.is_null() {
        return Err(malformed());
    }
    (0..count)
        .map(|i| {
            // SAFETY: libmpv supplies count array entries until the next wait.
            unsafe { track(&*list.values.add(i)) }
        })
        .collect()
}

unsafe fn track(node: &MpvNode) -> Result<RawTrack, Error> {
    if node.format != MPV_FORMAT_NODE_MAP {
        return Err(malformed());
    }
    // SAFETY: The checked tag selects a borrowed map.
    let map = unsafe { node.value.list.as_ref() }.ok_or_else(malformed)?;
    let count = usize::try_from(map.count).map_err(|_| malformed())?;
    if count > MAX_FIELDS || (count != 0 && (map.values.is_null() || map.keys.is_null())) {
        return Err(malformed());
    }
    let mut track = RawTrack::default();
    for i in 0..count {
        // SAFETY: The map's parallel arrays have count entries. Keys are
        // libmpv-defined C strings. No pointer escapes this reply.
        let (key, value) = unsafe { (*map.keys.add(i), &*map.values.add(i)) };
        if key.is_null() {
            return Err(malformed());
        }
        // SAFETY: Every union access is guarded by its corresponding format.
        unsafe {
            match (CStr::from_ptr(key).to_bytes(), value.format) {
                (b"id", MPV_FORMAT_INT64) => track.id = Some(value.value.integer),
                (b"type", MPV_FORMAT_STRING) => track.kind = string(value.value.string),
                (b"title", MPV_FORMAT_STRING) => track.title = string(value.value.string),
                (b"lang", MPV_FORMAT_STRING) => track.language = string(value.value.string),
                (b"codec", MPV_FORMAT_STRING) => track.codec = string(value.value.string),
                (b"decoder", MPV_FORMAT_STRING) => track.decoder = string(value.value.string),
                (b"demux-channels", MPV_FORMAT_STRING) => {
                    track.channels = string(value.value.string)
                }
                (b"demux-samplerate", MPV_FORMAT_INT64) => {
                    track.sample_rate_hz = Some(value.value.integer)
                }
                (key, MPV_FORMAT_FLAG) => {
                    let flag = match value.value.flag {
                        0 => Some(false),
                        1 => Some(true),
                        _ => return Err(malformed()),
                    };
                    match key {
                        b"selected" => track.selected = flag,
                        b"external" => track.external = flag,
                        b"default" => track.default = flag,
                        b"forced" => track.forced = flag,
                        b"visual-impaired" => track.visual_impaired = flag,
                        b"hearing-impaired" => track.hearing_impaired = flag,
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    Ok(track)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::{MpvNodeList, MpvNodeValue};
    use std::ptr;

    #[test]
    fn every_reply_order_requires_three_parts_from_the_same_generation() {
        let mut list = MpvNodeList {
            count: 0,
            values: ptr::null_mut(),
            keys: ptr::null_mut(),
        };
        let mut root = MpvNode {
            value: MpvNodeValue { list: &mut list },
            format: MPV_FORMAT_NODE_ARRAY,
        };
        let event = MpvEventProperty {
            _name: c"track-list".as_ptr(),
            format: MPV_FORMAT_NODE,
            data: (&mut root as *mut MpvNode).cast(),
        };
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            for changed_at in 0..=3 {
                let mut snapshot = Snapshot::new(1, 10);
                for (n, i) in order.iter().copied().enumerate() {
                    let part = Part::ALL[i];
                    let reply = matches!(part, Part::Tracks).then_some(&event);
                    let generation = if n == changed_at { 11 } else { 10 };
                    // SAFETY: The empty node and its list remain live throughout the loop.
                    let state = unsafe { snapshot.receive(generation, part, 0, reply) };
                    if n == changed_at {
                        assert_eq!(state, Err(Error::StaleSnapshot));
                        break;
                    }
                    assert_eq!(state, Ok(n == 2));
                }
                if changed_at == 3 {
                    assert!(snapshot.finish().unwrap().tracks().is_empty());
                }
            }
        }
    }

    #[test]
    fn rejects_invalid_lengths_and_null_arrays_before_traversing_them() {
        for count in [
            -1,
            1,
            MAX_TRACK_COUNT as i32,
            MAX_TRACK_COUNT as i32 + 1,
            i32::MAX,
        ] {
            let mut list = MpvNodeList {
                count,
                values: ptr::null_mut(),
                keys: ptr::null_mut(),
            };
            let mut node = MpvNode {
                value: MpvNodeValue { list: &mut list },
                format: MPV_FORMAT_NODE_ARRAY,
            };
            // SAFETY: The list is live, with deliberately absent arrays.
            assert!(unsafe { tracks(&node) }.is_err());
            node.format = MPV_FORMAT_NODE_MAP;
            assert!(unsafe { track(&node) }.is_err());
        }
    }
}
