use bytes::{BufMut, Bytes, BytesMut};
use prost::Message;

use crate::utils::binary::Prefix;

#[derive(Debug, Default)]
pub struct Writer {
    buffer: BytesMut,
}

impl AsRef<[u8]> for Writer {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.buffer.as_ref()
    }
}

impl AsMut<[u8]> for Writer {
    #[inline]
    fn as_mut(&mut self) -> &mut [u8] {
        self.buffer.as_mut()
    }
}

impl From<Writer> for Bytes {
    #[inline]
    fn from(writer: Writer) -> Self {
        writer.into_bytes()
    }
}

impl Writer {
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buffer: BytesMut::with_capacity(capacity),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.buffer.capacity()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    #[inline]
    pub fn reserve(&mut self, additional: usize) -> &mut Self {
        self.buffer.reserve(additional);
        self
    }

    #[inline]
    pub fn clear(&mut self) -> &mut Self {
        self.buffer.clear();
        self
    }

    #[inline]
    pub fn bytes(&self) -> &[u8] {
        self.buffer.as_ref()
    }

    #[inline]
    pub fn as_bytes_mut(&mut self) -> &mut BytesMut {
        &mut self.buffer
    }

    #[inline]
    pub fn into_bytes(self) -> Bytes {
        self.buffer.freeze()
    }

    #[inline]
    pub fn to_vec(&self) -> Vec<u8> {
        self.buffer.to_vec()
    }

    #[inline]
    pub fn write_u8(&mut self, value: u8) -> &mut Self {
        self.buffer.put_u8(value);
        self
    }

    #[inline]
    pub fn write_i8(&mut self, value: i8) -> &mut Self {
        self.buffer.put_i8(value);
        self
    }

    #[inline]
    pub fn write_u16(&mut self, value: u16) -> &mut Self {
        self.buffer.put_u16(value);
        self
    }

    #[inline]
    pub fn write_i16(&mut self, value: i16) -> &mut Self {
        self.buffer.put_i16(value);
        self
    }

    #[inline]
    pub fn write_u32(&mut self, value: u32) -> &mut Self {
        self.buffer.put_u32(value);
        self
    }

    #[inline]
    pub fn write_i32(&mut self, value: i32) -> &mut Self {
        self.buffer.put_i32(value);
        self
    }

    #[inline]
    pub fn write_u64(&mut self, value: u64) -> &mut Self {
        self.buffer.put_u64(value);
        self
    }

    #[inline]
    pub fn write_i64(&mut self, value: i64) -> &mut Self {
        self.buffer.put_i64(value);
        self
    }

    #[inline]
    fn write_slice(&mut self, data: &[u8]) -> &mut Self {
        self.buffer.put_slice(data);
        self
    }

    #[inline]
    pub fn write_bytes(&mut self, data: impl AsRef<[u8]>) -> &mut Self {
        self.write_slice(data.as_ref())
    }

    #[inline]
    pub fn write_zeros(&mut self, len: usize) -> &mut Self {
        self.buffer.put_bytes(0, len);
        self
    }

    #[inline]
    pub fn write_str(&mut self, value: impl AsRef<str>) -> &mut Self {
        self.write_slice(value.as_ref().as_bytes())
    }

    #[inline]
    fn write_prefix(&mut self, p: Prefix, length: usize) {
        match p {
            Prefix::U8 => {
                let len = u8::try_from(length).expect("prefix length overflows u8");
                self.buffer.put_u8(len);
            }
            Prefix::U16 => {
                let len = u16::try_from(length).expect("prefix length overflows u16");
                self.buffer.put_u16(len);
            }
            Prefix::U32 => {
                let len = u32::try_from(length).expect("prefix length overflows u32");
                self.buffer.put_u32(len);
            }
        }
    }

    fn write_slice_with_prefix(
        &mut self,
        p: Prefix,
        include_prefix: bool,
        data: &[u8],
    ) -> &mut Self {
        let prefix_size = p.size();
        let length = if include_prefix {
            data.len()
                .checked_add(prefix_size)
                .expect("prefixed length overflow")
        } else {
            data.len()
        };

        self.buffer.reserve(prefix_size + data.len());
        self.write_prefix(p, length);
        self.buffer.put_slice(data);
        self
    }

    #[inline]
    pub fn write_bytes_with_prefix(
        &mut self,
        p: Prefix,
        include_prefix: bool,
        data: impl AsRef<[u8]>,
    ) -> &mut Self {
        self.write_slice_with_prefix(p, include_prefix, data.as_ref())
    }

    #[inline]
    pub fn write_str_with_prefix(
        &mut self,
        p: Prefix,
        include_prefix: bool,
        s: impl AsRef<str>,
    ) -> &mut Self {
        self.write_slice_with_prefix(p, include_prefix, s.as_ref().as_bytes())
    }

    pub fn write_prost(&mut self, msg: &impl Message) -> &mut Self {
        self.buffer.reserve(msg.encoded_len());
        msg.encode(&mut self.buffer)
            .expect("BytesMut has sufficient capacity");
        self
    }

    pub fn write_prost_with_prefix(
        &mut self,
        p: Prefix,
        include_prefix: bool,
        msg: &impl Message,
    ) -> &mut Self {
        let prefix_size = p.size();
        let encoded_len = msg.encoded_len();
        let length = if include_prefix {
            encoded_len
                .checked_add(prefix_size)
                .expect("prefixed length overflow")
        } else {
            encoded_len
        };

        self.buffer.reserve(prefix_size + encoded_len);
        self.write_prefix(p, length);
        msg.encode(&mut self.buffer)
            .expect("BytesMut has sufficient capacity");
        self
    }

    pub fn write_with_prefix_add<F>(
        &mut self,
        p: Prefix,
        include_prefix: bool,
        addition: usize,
        f: F,
    ) -> &mut Self
    where
        F: FnOnce(&mut Writer),
    {
        let prefix_size = p.size();
        let barrier = self.buffer.len();
        self.buffer.put_bytes(0, prefix_size);

        f(self);

        let written = self
            .buffer
            .len()
            .checked_sub(barrier)
            .expect("buffer shrunk during write_with_prefix")
            .checked_add(addition)
            .expect("prefixed length overflow");
        let length = if include_prefix {
            written
        } else {
            written - prefix_size
        };

        match p {
            Prefix::U8 => {
                self.buffer[barrier] = u8::try_from(length).expect("prefix length overflows u8");
            }
            Prefix::U16 => {
                let len = u16::try_from(length).expect("prefix length overflows u16");
                self.buffer[barrier..barrier + 2].copy_from_slice(&len.to_be_bytes());
            }
            Prefix::U32 => {
                let len = u32::try_from(length).expect("prefix length overflows u32");
                self.buffer[barrier..barrier + 4].copy_from_slice(&len.to_be_bytes());
            }
        }

        self
    }

    #[inline]
    pub fn write_with_prefix<F>(&mut self, p: Prefix, include_prefix: bool, f: F) -> &mut Self
    where
        F: FnOnce(&mut Writer),
    {
        self.write_with_prefix_add(p, include_prefix, 0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_and_bytes_are_big_endian() {
        let mut w = Writer::new();
        w.write_u8(0xAB)
            .write_i8(-2)
            .write_u16(0x0123)
            .write_i16(-2)
            .write_u32(0x01020304)
            .write_i32(-2)
            .write_u64(0x0102030405060708)
            .write_i64(-2)
            .write_bytes([0xDE, 0xAD]);

        let got = w.to_vec();
        let mut expect = Vec::new();
        expect.extend_from_slice(&[0xAB]);
        expect.extend_from_slice(&(-2i8).to_be_bytes());
        expect.extend_from_slice(&0x0123u16.to_be_bytes());
        expect.extend_from_slice(&(-2i16).to_be_bytes());
        expect.extend_from_slice(&0x01020304u32.to_be_bytes());
        expect.extend_from_slice(&(-2i32).to_be_bytes());
        expect.extend_from_slice(&0x0102030405060708u64.to_be_bytes());
        expect.extend_from_slice(&(-2i64).to_be_bytes());
        expect.extend_from_slice(&[0xDE, 0xAD]);

        assert_eq!(got, expect);
    }

    #[test]
    fn bytes_with_prefix_include_prefix_true() {
        let mut w = Writer::new();
        w.write_bytes_with_prefix(Prefix::U16, true, b"hey");

        // length includes prefix size (2) + payload (3) = 5
        assert_eq!(w.to_vec(), [0x00, 0x05, b'h', b'e', b'y']);
    }

    #[test]
    fn bytes_with_prefix_include_prefix_false() {
        let mut w = Writer::new();
        w.write_bytes_with_prefix(Prefix::U16, false, b"hey");

        // length excludes prefix size, so it's just payload (3)
        assert_eq!(w.to_vec(), [0x00, 0x03, b'h', b'e', b'y']);
    }

    #[test]
    fn write_with_prefix_backfills_value() {
        let mut w = Writer::new();
        w.write_with_prefix(Prefix::U16, false, |w| {
            w.write_u8(0x11).write_u8(0x22).write_u8(0x33);
        });

        // prefix should be 3 (payload only), then payload bytes
        assert_eq!(w.to_vec(), [0x00, 0x03, 0x11, 0x22, 0x33]);
    }

    #[test]
    fn write_with_prefix_add_accounts_for_addition_and_include_prefix() {
        let mut w = Writer::new();
        w.write_with_prefix_add(Prefix::U8, true, 2, |w| {
            w.write_bytes([1u8, 2, 3]);
        });

        // prefix includes prefix (1) + payload (3) + addition (2) = 6
        assert_eq!(w.to_vec(), [6u8, 1, 2, 3]);
    }

    #[test]
    fn write_str_writes_utf8_bytes() {
        let mut w = Writer::new();
        w.write_str("hi");
        assert_eq!(w.to_vec(), [b'h', b'i']);
    }

    #[test]
    fn write_prost_matches_encode_to_vec() {
        let msg = koura_proto::common::v2::SsoSecureInfo {
            sec_sign: Some(Bytes::from_static(b"abc")),
            sec_token: Some(Bytes::from_static(b"12345")),
            sec_extra: None,
        };
        let expected = msg.encode_to_vec();

        let mut w = Writer::new();
        w.write_prost(&msg);
        assert_eq!(w.as_ref(), expected.as_slice());

        let mut wp = Writer::new();
        wp.write_prost_with_prefix(Prefix::U32, true, &msg);
        let mut expected_prefixed = ((expected.len() + 4) as u32).to_be_bytes().to_vec();
        expected_prefixed.extend_from_slice(&expected);
        assert_eq!(wp.into_bytes().as_ref(), expected_prefixed.as_slice());
    }

    #[test]
    #[should_panic(expected = "prefix length overflows u8")]
    fn write_bytes_with_prefix_u8_panics_on_overflow() {
        let mut w = Writer::new();
        w.write_bytes_with_prefix(Prefix::U8, true, vec![0u8; 255]);
    }

    #[test]
    #[should_panic(expected = "prefix length overflows u16")]
    fn write_with_prefix_u16_panics_on_overflow() {
        let mut w = Writer::new();
        w.write_with_prefix(Prefix::U16, false, |w| {
            w.write_zeros(u16::MAX as usize + 1);
        });
    }
}
