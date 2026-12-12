use serde::{Deserialize, Serialize};

/// Persistent device identity fields independent of [`AppInfo`](crate::AppInfo) and session
/// credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    #[serde(default)]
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
