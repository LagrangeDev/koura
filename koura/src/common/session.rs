use std::{collections::BTreeMap, path::Path, sync::Arc};

use ahash::AHashMap;
use arc_swap::ArcSwap;
use bytes::Bytes;
use md5::{Digest, Md5};
use rand::{
    RngExt,
    distr::{Distribution, StandardUniform},
};
use serde::{Deserialize, Serialize};
use tokio::fs;

use crate::{
    common::{Bot, SsoAuth},
    utils::crypto::ecdh::EcdhClient,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    #[serde(skip)]
    pub(crate) p256: Arc<EcdhClient>,
    pub(crate) state: State,
    pub(crate) channel_state: ChannelState,

    pub(crate) bot_info: Arc<ArcSwap<BotInfo>>,
    pub(crate) wlogin_sigs: Arc<ArcSwap<WLoginSigs>>,

    pub guid: [u8; 16],
    pub android_id: String,
    pub qimei: String,
    pub device_name: String,

    #[serde(default)]
    pub(crate) extras: Arc<ArcSwap<BTreeMap<String, Bytes>>>,

    #[serde(skip)]
    sso_auth: Arc<ArcSwap<SsoAuth>>,
}

impl Session {
    pub fn new() -> Self {
        rand::random()
    }

    pub fn uin(&self) -> i64 {
        self.bot_info.load().uin
    }

    pub fn uid(&self) -> String {
        self.bot_info.load().uid.clone()
    }

    pub fn sso_auth_snapshot(&self) -> SsoAuth {
        let bot_info = self.bot_info.load();
        let wlogin_sigs = self.wlogin_sigs.load();
        SsoAuth {
            uin: bot_info.uin,
            uid: bot_info.uid.clone(),
            guid: self.guid,
            a2: wlogin_sigs.a2.clone(),
            d2: wlogin_sigs.d2.clone(),
            d2_key: wlogin_sigs.d2_key,
        }
    }

    pub fn sso_auth_store(&self) -> Arc<ArcSwap<SsoAuth>> {
        self.sso_auth.clone()
    }

    pub fn sync_sso_auth(&self) {
        self.sso_auth.rcu(|_| Arc::new(self.sso_auth_snapshot()));
    }

    pub fn get_extra(&self, key: &str) -> Option<Bytes> {
        self.extras.load().get(key).cloned()
    }

    pub fn set_extra(&self, key: impl Into<String>, value: Bytes) {
        let key = key.into();
        self.extras.rcu(|current| {
            let mut next = (**current).clone();
            next.insert(key.clone(), value.clone());
            Arc::new(next)
        });
    }

    pub fn remove_extra(&self, key: &str) -> Option<Bytes> {
        let mut removed = None;
        self.extras.rcu(|current| {
            let mut next = (**current).clone();
            removed = next.remove(key);
            Arc::new(next)
        });
        removed
    }

    pub fn extras(&self) -> Arc<BTreeMap<String, Bytes>> {
        self.extras.load_full()
    }

    pub(crate) fn update_bot_info<F>(&self, f: F) -> anyhow::Result<()>
    where
        F: Fn(&mut BotInfo) -> anyhow::Result<()>,
    {
        let mut result = Ok(());
        self.bot_info.rcu(|current| {
            let mut next = (**current).clone();
            match f(&mut next) {
                Ok(()) => {
                    result = Ok(());
                    Arc::new(next)
                }
                Err(err) => {
                    result = Err(err);
                    Arc::clone(current)
                }
            }
        });
        result?;
        self.sync_sso_auth();
        Ok(())
    }

    pub(crate) fn update_wlogin_sigs<F>(&self, f: F) -> anyhow::Result<()>
    where
        F: Fn(&mut WLoginSigs) -> anyhow::Result<()>,
    {
        let mut result = Ok(());
        self.wlogin_sigs.rcu(|current| {
            let mut next = (**current).clone();
            match f(&mut next) {
                Ok(()) => {
                    result = Ok(());
                    Arc::new(next)
                }
                Err(err) => {
                    result = Err(err);
                    Arc::clone(current)
                }
            }
        });
        result?;
        self.sync_sso_auth();
        Ok(())
    }

    pub fn reset(&self) {
        self.bot_info.store(Arc::new(BotInfo::default()));
        self.wlogin_sigs.store(Arc::new(WLoginSigs::default()));
        self.sync_sso_auth();
    }

    pub async fn save(&self, path: impl AsRef<Path>) -> anyhow::Result<()> {
        let data = rmp_serde::to_vec(&self)?;
        let hash: [u8; 16] = *Md5::digest(data.as_slice()).as_ref();
        let mut ser = Vec::with_capacity(hash.len() + data.len());
        ser.extend(hash);
        ser.extend(data);
        fs::write(path, &ser).await?;
        Ok(())
    }

    pub async fn load(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let dec = fs::read(path).await?;
        let hash = dec
            .get(..16)
            .ok_or_else(|| anyhow::Error::msg("invalid session"))?;
        let data = dec
            .get(16..)
            .ok_or_else(|| anyhow::Error::msg("invalid session"))?;
        if hash != Md5::digest(data).as_slice() {
            anyhow::bail!("invalid session");
        };
        let session = rmp_serde::from_slice::<Self>(data).map_err(|e| anyhow::anyhow!(e))?;
        session.sync_sso_auth();
        Ok(session)
    }
}

impl Distribution<Session> for StandardUniform {
    fn sample<R: RngExt + ?Sized>(&self, rng: &mut R) -> Session {
        let android_id: [u8; 8] = rng.random();
        let session = Session {
            guid: rng.random(),
            android_id: hex::encode(android_id),
            device_name: format!("Lagrange-{:06X}", rng.random::<u32>()),
            ..Default::default()
        };
        session.sync_sso_auth();
        session
    }
}

impl Bot {
    pub fn uin(&self) -> i64 {
        self.session.uin()
    }

    pub fn uid(&self) -> String {
        self.session.uid()
    }

    pub fn can_fast_login(&self) -> bool {
        let sigs = self.session.wlogin_sigs.load();
        !sigs.a2.is_empty() && !sigs.d2.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct BotInfo {
    pub(crate) uin: i64,
    pub(crate) uid: String,
    pub(crate) age: u8,
    pub(crate) gender: u8,
    pub(crate) name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct State {
    pub(crate) tlv104: Bytes,
    pub(crate) tlv547: Bytes,
    pub(crate) tlv174: Bytes,
    pub(crate) key_exchange_session: KeyExchangeSession,
    pub(crate) cookie: String,
    pub(crate) ntlogin_phone_sig: String,
    pub(crate) ntlogin_sms_sign: String,
    pub(crate) ntlogin_get_sms_sig: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ChannelState {
    pub(crate) sec_rand: u64,
    pub(crate) sec_uid: [u8; 32],
    pub(crate) share_key: Bytes,
    pub(crate) public_key: Bytes,
}

impl Default for ChannelState {
    fn default() -> Self {
        let public_key: Bytes =
            hex::decode("03E4024579726E7373D865732C7BF45F0AF7E5EFCBDEAEA1AE63139ABD55D4D07E")
                .unwrap()
                .into();
        let share_key: Bytes =
            hex::decode("1fe5933a761c9ee7a0a43305feae76dce50afcfca377aee388a2bb89cbbf12ae")
                .unwrap()
                .into();

        let sec_uid: [u8; 32] = rand::random();

        Self {
            sec_rand: rand::random(),
            sec_uid,
            public_key,
            share_key,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct KeyExchangeSession {
    pub(crate) ticket: Bytes,
    pub(crate) key: Bytes,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct WLoginSigs {
    pub(crate) a2: Bytes,
    pub(crate) a2_key: [u8; 16],
    pub(crate) d2: Bytes,
    pub(crate) d2_key: [u8; 16],
    pub(crate) a1: Bytes,
    pub(crate) a1_key: [u8; 16],
    pub(crate) no_pic_sig: Bytes,
    pub(crate) tgtgt_key: [u8; 16],
    pub(crate) ksid: Bytes,
    pub(crate) super_key: Bytes,
    pub(crate) st_key: [u8; 16],
    pub(crate) st_web: Bytes,
    pub(crate) st: Bytes,
    pub(crate) wt_session_ticket: Bytes,
    pub(crate) wt_session_ticket_key: [u8; 16],
    pub(crate) random_key: [u8; 16],
    pub(crate) s_key: Bytes,
    pub(crate) ps_key: AHashMap<String, String>,
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, thread};

    use bytes::Bytes;
    use md5::{Digest, Md5};
    use serde::Serialize;

    use super::{BotInfo, ChannelState, Session, State, WLoginSigs};

    #[test]
    fn rcu_updates_preserve_concurrent_writes() {
        let session = Arc::new(Session::new());
        let s1 = session.clone();
        let s2 = session.clone();

        let t1 = thread::spawn(move || {
            for i in 0..100 {
                s1.set_extra(format!("a_{i}"), Bytes::from_static(b"1"));
                s1.update_bot_info(|info| {
                    info.uin = 100 + i;
                    Ok(())
                })
                .unwrap();
            }
        });
        let t2 = thread::spawn(move || {
            for i in 0..100 {
                s2.set_extra(format!("b_{i}"), Bytes::from_static(b"2"));
                s2.update_wlogin_sigs(|sigs| {
                    sigs.d2_key = [i as u8; 16];
                    Ok(())
                })
                .unwrap();
            }
        });

        t1.join().unwrap();
        t2.join().unwrap();

        let extras = session.extras();
        assert_eq!(extras.len(), 200);
        for i in 0..100 {
            assert_eq!(session.get_extra(&format!("a_{i}")), Some(Bytes::from_static(b"1")));
            assert_eq!(session.get_extra(&format!("b_{i}")), Some(Bytes::from_static(b"2")));
        }

        let snap = session.sso_auth_store().load_full();
        assert_eq!(snap.uin, 199);
        assert_eq!(snap.d2_key, [99u8; 16]);
    }

    #[tokio::test]
    async fn extras_persist_and_legacy_session_without_extras_loads() {
        let dir = std::env::temp_dir().join(format!("koura_sess_test_{}", rand::random::<u64>()));
        tokio::fs::create_dir_all(&dir).await.unwrap();

        // 1. Round-trip with extras and sso_auth sync on load
        let path = dir.join("current.bin");
        let session = Session::new();
        session
            .update_bot_info(|info| {
                info.uin = 987654;
                info.uid = "u_987654".to_string();
                Ok(())
            })
            .unwrap();
        session
            .update_wlogin_sigs(|sigs| {
                sigs.a2 = Bytes::from_static(b"a2");
                sigs.d2 = Bytes::from_static(b"d2");
                sigs.d2_key = [3u8; 16];
                Ok(())
            })
            .unwrap();
        session.set_extra("priv.token", Bytes::from_static(b"secret"));
        session.save(&path).await.unwrap();

        let loaded = Session::load(&path).await.unwrap();
        assert_eq!(
            loaded.get_extra("priv.token"),
            Some(Bytes::from_static(b"secret"))
        );
        assert_eq!(
            loaded.remove_extra("priv.token"),
            Some(Bytes::from_static(b"secret"))
        );
        assert_eq!(loaded.get_extra("priv.token"), None);
        let auth = loaded.sso_auth_store().load_full();
        assert_eq!(auth.uin, 987654);
        assert_eq!(auth.uid, "u_987654");
        assert_eq!(auth.d2_key, [3u8; 16]);

        loaded.reset();
        assert_eq!(loaded.sso_auth_store().load().uin, 0);
        assert_eq!(loaded.sso_auth_store().load().guid, loaded.guid);

        // 2. Legacy layout without trailing `extras` field still loads cleanly
        #[derive(Serialize)]
        struct LegacySession {
            state: State,
            channel_state: ChannelState,
            bot_info: BotInfo,
            wlogin_sigs: WLoginSigs,
            guid: [u8; 16],
            android_id: String,
            qimei: String,
            device_name: String,
        }

        let legacy = LegacySession {
            state: State::default(),
            channel_state: ChannelState::default(),
            bot_info: BotInfo {
                uin: 555,
                uid: "u_legacy".to_string(),
                ..Default::default()
            },
            wlogin_sigs: WLoginSigs::default(),
            guid: [9u8; 16],
            android_id: "aid".to_string(),
            qimei: "qimei".to_string(),
            device_name: "dev".to_string(),
        };
        let payload = rmp_serde::to_vec(&legacy).unwrap();
        let hash: [u8; 16] = *Md5::digest(&payload).as_ref();
        let mut raw = Vec::with_capacity(16 + payload.len());
        raw.extend_from_slice(&hash);
        raw.extend_from_slice(&payload);
        let legacy_path = dir.join("legacy.bin");
        tokio::fs::write(&legacy_path, &raw).await.unwrap();

        let loaded_legacy = Session::load(&legacy_path).await.unwrap();
        assert_eq!(loaded_legacy.uin(), 555);
        assert_eq!(loaded_legacy.sso_auth_store().load().uin, 555);
        assert_eq!(loaded_legacy.sso_auth_store().load().guid, [9u8; 16]);
        assert!(loaded_legacy.extras().is_empty());

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
