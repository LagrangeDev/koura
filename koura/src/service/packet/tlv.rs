use ahash::AHashMap;
use byteorder::{BigEndian, ByteOrder};
use koura_macros::tlv;
use koura_proto::login::v2::{DevInfo, GenInfo, QrExtInfo};
use prost::{Message, bytes::Bytes};

use crate::{
    common::{AppInfo, DeviceInfo},
    plugin::session::SessionData,
    utils::{
        binary::{Prefix, Reader, ReaderError, Writer},
        crypto::tea,
    },
};

pub(crate) struct Tlv<'a> {
    writer: Writer,
    perfixed: bool,
    count: usize,

    app_info: &'a AppInfo,
    device_info: &'a DeviceInfo,
    session: &'a SessionData,
}

impl<'a> Tlv<'a> {
    pub(crate) fn new(
        command: i16,
        app_info: &'a AppInfo,
        device_info: &'a DeviceInfo,
        session: &'a SessionData,
    ) -> Self {
        let mut writer = Writer::with_capacity(1024);
        let mut perfixed = false;
        if command > 0 {
            writer.write_i16(command);
            perfixed = true;
        }
        writer.write_zeros(2);

        Tlv {
            writer,
            perfixed,
            count: 0,
            app_info,
            device_info,
            session,
        }
    }

    pub(crate) fn pack(mut self) -> Bytes {
        let buf = self.writer.as_mut();
        let count_offset = if self.perfixed { 2 } else { 0 };
        BigEndian::write_u16(&mut buf[count_offset..count_offset + 2], self.count as u16);
        self.writer.into_bytes()
    }

    #[tlv(0x18)]
    pub(crate) fn tlv018(&mut self) -> &mut Self {
        writer
            .write_u16(0)
            .write_u32(5u32)
            .write_u32(0u32)
            .write_u32(8001u32) // app client ver
            .write_u32(self.session.uin() as u32)
            .write_u16(0)
            .write_u16(0);
    }

    #[tlv(0x100)]
    pub(crate) fn tlv100(&mut self) -> &mut Self {
        let app_info = self.app_info;
        writer
            .write_u16(0) // db buf ver
            .write_u32(5) // sso ver, dont over 7
            .write_u32(app_info.app_id as u32)
            .write_u32(app_info.sub_app_id as u32)
            .write_u32(app_info.app_client_version as u32)
            .write_u32(app_info.sdk_info.main_sigmap.bits());
    }

    #[tlv(0x106)]
    pub(crate) fn tlv106_encrypted_a1(&mut self) -> &mut Self {
        writer.write_bytes(self.session.sigs.a1.as_ref());
    }

    #[tlv(0x107)]
    pub(crate) fn tlv107(&mut self) -> &mut Self {
        writer
            .write_u16(1u16) // pic type
            .write_u8(0x0du8) // captcha type
            .write_u16(0u16) // pic size
            .write_u8(1u8); // ret type
    }

    #[tlv(0x116)]
    pub(crate) fn tlv116(&mut self) -> &mut Self {
        let app_info = self.app_info;
        writer
            .write_u8(0u8) // version
            .write_u32(app_info.sdk_info.misc_bitmap) // miscBitMap
            .write_u32(app_info.sdk_info.sub_sigmap)
            .write_u8(0u8); // length of subAppId
    }

    #[tlv(0x124)]
    pub(crate) fn tlv124(&mut self) -> &mut Self {
        writer.write_bytes([0u8; 12]);
    }

    #[tlv(0x128)]
    pub(crate) fn tlv128(&mut self) -> &mut Self {
        writer
            .write_u16(0u16)
            .write_u8(0u8) // guid new
            .write_u8(0u8) // guid available
            .write_u8(0u8) // guid changed
            .write_u32(0u32) // guid flag
            .write_str_with_prefix(Prefix::U16, false, self.device_info.device_type.as_str())
            .write_bytes_with_prefix(Prefix::U16, false, self.device_info.guid.as_ref())
            .write_str_with_prefix(Prefix::U16, false, self.device_info.vendor.as_str()); // brand
    }

    #[tlv(0x141)]
    pub(crate) fn tlv141(&mut self) -> &mut Self {
        writer
            .write_u16(0u16)
            .write_str_with_prefix(Prefix::U16, false, "Unknown")
            .write_u32(0u32);
    }

    #[tlv(0x142)]
    pub(crate) fn tlv142(&mut self) -> &mut Self {
        writer.write_u16(0u16).write_str_with_prefix(
            Prefix::U16,
            false,
            self.app_info.package_name.as_str(),
        );
    }

    #[tlv(0x144)]
    pub(crate) fn tlv144(&mut self) -> &mut Self {
        let mut tlv = Tlv::new(-1, self.app_info, self.device_info, self.session);
        tlv.tlv16e().tlv147().tlv128().tlv124();

        let encrypted = tea::encrypt(tlv.pack(), &self.session.sigs.tgtgt_key);
        writer.write_bytes(encrypted.as_ref());
    }

    #[tlv(0x145)]
    pub(crate) fn tlv145(&mut self) -> &mut Self {
        writer.write_bytes(self.device_info.guid.as_ref());
    }

    #[tlv(0x147)]
    pub(crate) fn tlv147(&mut self) -> &mut Self {
        let app_info = self.app_info;
        writer
            .write_u32(app_info.app_id as u32)
            .write_str_with_prefix(Prefix::U16, false, app_info.pt_version.as_str())
            .write_bytes_with_prefix(Prefix::U16, false, app_info.apk_signature_md5.as_ref());
    }

    #[tlv(0x166)]
    pub(crate) fn tlv166(&mut self) -> &mut Self {
        writer.write_u8(5u8);
    }

    #[tlv(0x16a)]
    pub(crate) fn tlv16a(&mut self) -> &mut Self {
        writer.write_bytes(self.session.sigs.no_pic_sig.as_ref());
    }

    #[tlv(0x16e)]
    pub(crate) fn tlv16e(&mut self) -> &mut Self {
        writer.write_str(self.device_info.device_name.as_str());
    }

    #[tlv(0x177)]
    pub(crate) fn tlv177(&mut self) -> &mut Self {
        writer
            .write_u8(1u8)
            .write_u32(self.app_info.sdk_info.sdk_build_time); // sdk build time
        writer.write_str_with_prefix(
            Prefix::U16,
            false,
            self.app_info.sdk_info.sdk_version.as_str(),
        );
    }

    #[tlv(0x191)]
    pub(crate) fn tlv191(&mut self, k: u8) -> &mut Self {
        writer.write_u8(k);
    }

    #[tlv(0x318)]
    pub(crate) fn tlv318(&mut self) -> &mut Self {}

    #[tlv(0x521)]
    pub(crate) fn tlv521(&mut self) -> &mut Self {
        writer
            .write_u32(0x13)
            .write_str_with_prefix(Prefix::U16, false, "basicim");
    }
}

pub(crate) struct TlvQrCode<'a> {
    writer: Writer,
    count: usize,
    app_info: &'a AppInfo,
    device_info: &'a DeviceInfo,
}

impl<'a> TlvQrCode<'a> {
    pub(crate) fn new(app_info: &'a AppInfo, device_info: &'a DeviceInfo) -> Self {
        let mut writer = Writer::with_capacity(300);
        writer.write_zeros(2);
        Self {
            writer,
            count: 0,
            app_info,
            device_info,
        }
    }

    pub(crate) fn pack(mut self) -> Bytes {
        let buf = self.writer.as_mut();
        BigEndian::write_u16(&mut buf[0..2], self.count as u16);
        self.writer.into_bytes()
    }

    #[tlv(0x11)]
    pub(crate) fn tlv11(&mut self, unusual_sig: &[u8]) -> &mut Self {
        writer.write_bytes(unusual_sig);
    }

    #[tlv(0x16)]
    pub(crate) fn tlv16(&mut self) -> &mut Self {
        let app_info = self.app_info;
        writer
            .write_u32(0u32)
            .write_u32(app_info.app_id as u32)
            .write_u32(app_info.sub_app_id as u32)
            .write_bytes(self.device_info.guid.as_slice())
            .write_str_with_prefix(Prefix::U16, false, app_info.package_name.as_str())
            .write_str_with_prefix(Prefix::U16, false, app_info.pt_version.as_str())
            .write_str_with_prefix(Prefix::U16, false, app_info.package_name.as_str());
    }

    #[tlv(0x1b)]
    pub(crate) fn tlv1b(&mut self, size: u32) -> &mut Self {
        writer
            .write_u32(0u32) // micro
            .write_u32(0u32) // version
            .write_u32(size) // size default 3
            .write_u32(4u32) // margin
            .write_u32(72u32) // dpi
            .write_u32(2u32) // eclevel
            .write_u32(2u32) // hint
            .write_u16(0u16); // unknown
    }

    #[tlv(0x1d)]
    pub(crate) fn tlv1d(&mut self) -> &mut Self {
        writer
            .write_u8(1)
            .write_u32(self.app_info.sdk_info.misc_bitmap)
            .write_u32(0u32)
            .write_u8(0u8);
    }

    #[tlv(0x33)]
    pub(crate) fn tlv33(&mut self) -> &mut Self {
        writer.write_bytes(self.device_info.guid.as_slice());
    }

    #[tlv(0x35)]
    pub(crate) fn tlv35(&mut self) -> &mut Self {
        writer.write_u32(self.app_info.sso_version as u32);
    }

    #[tlv(0x66)]
    pub(crate) fn tlv66(&mut self) -> &mut Self {
        writer.write_u32(self.app_info.sso_version as u32);
    }

    #[tlv(0xd1)]
    pub(crate) fn tlvd1(&mut self) -> &mut Self {
        let obj = QrExtInfo {
            dev_info: Some(DevInfo {
                dev_type: self.device_info.device_type.clone().into(),
                dev_name: self.device_info.device_name.clone().into(),
            }),
            gen_info: Some(GenInfo {
                field6: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        };
        writer.write_bytes(obj.encode_to_vec());
    }
}

pub(crate) fn decode_tlv(reader: &mut Reader) -> Result<AHashMap<u16, Bytes>, ReaderError> {
    let count = reader.read_u16()?;
    let mut tlvs = AHashMap::with_capacity(count as usize);

    for _ in 0..count {
        let tag = reader.read_u16()?;
        let length = reader.read_u16()?;
        let data = reader.read_bytes(length as usize)?;
        tlvs.insert(tag, data);
    }
    Ok(tlvs)
}
