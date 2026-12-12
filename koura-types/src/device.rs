use serde::{Deserialize, Serialize};

/// Persistent device identity fields independent of [`AppInfo`](crate::AppInfo) and session
/// credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    #[serde(default, with = "guid_serde")]
    pub guid: [u8; 16],
    #[serde(default)]
    pub android_id: String,
    #[serde(default)]
    pub qimei: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub device_type: String,
    #[serde(default)]
    pub os_version: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub vendor_os: String,
}

impl DeviceInfo {
    pub fn random(
        device_type: impl Into<String>,
        os_version: impl Into<String>,
        vendor: impl Into<String>,
        vendor_os: impl Into<String>,
    ) -> Self {
        let android_id: [u8; 8] = rand::random();
        Self {
            guid: rand::random(),
            android_id: hex::encode(android_id),
            qimei: String::new(),
            device_name: format!("Lagrange-{:06X}", rand::random::<u32>()),
            device_type: device_type.into(),
            os_version: os_version.into(),
            vendor: vendor.into(),
            vendor_os: vendor_os.into(),
        }
    }
}

mod guid_serde {
    use std::fmt;

    use serde::{
        Deserialize, Deserializer, Serialize, Serializer,
        de::{self, SeqAccess, Visitor},
    };

    pub fn serialize<S>(guid: &[u8; 16], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if serializer.is_human_readable() {
            serializer.serialize_str(&hex::encode(guid))
        } else {
            guid.serialize(serializer)
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[u8; 16], D::Error>
    where
        D: Deserializer<'de>,
    {
        if !deserializer.is_human_readable() {
            return <[u8; 16]>::deserialize(deserializer);
        }

        struct GuidVisitor;

        impl<'de> Visitor<'de> for GuidVisitor {
            type Value = [u8; 16];

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a 32-character hex string or a 16-byte array")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                let mut out = [0u8; 16];
                hex::decode_to_slice(value, &mut out).map_err(de::Error::custom)?;
                Ok(out)
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut out = [0u8; 16];
                for (i, slot) in out.iter_mut().enumerate() {
                    *slot = seq
                        .next_element()?
                        .ok_or_else(|| de::Error::invalid_length(i, &self))?;
                }
                if seq.next_element::<u8>()?.is_some() {
                    return Err(de::Error::invalid_length(17, &self));
                }
                Ok(out)
            }
        }

        deserializer.deserialize_any(GuidVisitor)
    }
}
