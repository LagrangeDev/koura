use byteorder::{BigEndian, ByteOrder};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use tokio::io;
use tokio_util::codec::{Decoder, Encoder};

pub(crate) const MAX_FRAME: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) struct Packet(pub(crate) Bytes);

#[derive(Debug, Default)]
pub(crate) struct LengthCodec;

impl Encoder<Packet> for LengthCodec {
    type Error = io::Error;

    fn encode(&mut self, item: Packet, dst: &mut BytesMut) -> Result<(), Self::Error> {
        let data = item.0;
        let len = data
            .len()
            .checked_add(4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "frame length overflow"))?;
        if len > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "frame length exceeds maximum",
            ));
        }
        let len_u32 = u32::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame length overflow"))?;
        dst.reserve(len);
        dst.put_u32(len_u32);
        dst.put_slice(data.as_ref());
        Ok(())
    }
}

impl Decoder for LengthCodec {
    type Item = Packet;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        if src.len() < 4 {
            return Ok(None);
        }

        let length = BigEndian::read_u32(src) as usize;
        if length < 4 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too short frame length",
            ));
        } else if length > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too big frame length",
            ));
        }

        if src.len() < length {
            src.reserve(length - src.len());
            return Ok(None);
        }

        src.advance(4);
        let data = src.split_to(length - 4).freeze();
        Ok(Some(Packet(data)))
    }
}

#[cfg(test)]
mod tests {
    use bytes::{BufMut, Bytes, BytesMut};
    use tokio::io;
    use tokio_util::codec::{Decoder, Encoder};

    use super::{LengthCodec, MAX_FRAME, Packet};

    #[test]
    fn decodes_partial_coalesced_and_rejects_invalid_frames() {
        let mut codec = LengthCodec;
        let mut encoded = BytesMut::new();
        codec
            .encode(Packet(Bytes::from_static(b"hello")), &mut encoded)
            .unwrap();
        codec
            .encode(Packet(Bytes::from_static(b"world!")), &mut encoded)
            .unwrap();

        // Feed partial bytes first, then the rest containing coalesced frames.
        let mut recv = BytesMut::new();
        recv.put_slice(&encoded[..2]);
        assert_eq!(codec.decode(&mut recv).unwrap(), None);
        recv.put_slice(&encoded[2..6]);
        assert_eq!(codec.decode(&mut recv).unwrap(), None);
        recv.put_slice(&encoded[6..]);

        assert_eq!(
            codec.decode(&mut recv).unwrap(),
            Some(Packet(Bytes::from_static(b"hello")))
        );
        assert_eq!(
            codec.decode(&mut recv).unwrap(),
            Some(Packet(Bytes::from_static(b"world!")))
        );
        assert_eq!(codec.decode(&mut recv).unwrap(), None);

        // Reject invalid lengths (< 4 and > MAX_FRAME).
        for bad_len in [3u32, (MAX_FRAME + 1) as u32] {
            let mut buf = BytesMut::new();
            buf.put_u32(bad_len);
            assert_eq!(
                codec.decode(&mut buf).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
