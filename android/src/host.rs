//! What only Android can do, asked of `Host.java`. Every call may block, so none runs on the
//! threads of the server.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use fortress::nearby::{self, Properties};
use fortress::secrets::SecretClipboard;
use fortress::server::{Announced, Hello, LocalNetwork, NearbyPc, PickMode, Picker};
use fortress::update::Source;
use fortress_core::journal;
use fortress_core::oplog::SecretProtector;
use futures_util::future::BoxFuture;
use jni::errors::Result as JniResult;
use jni::objects::{Global, JByteArray, JObject, JObjectArray, JString, JValue};
use jni::strings::JNIStr;
use jni::sys::jint;
use jni::{Env, JavaVM, jni_sig, jni_str};
use zeroize::Zeroizing;

use crate::java_error;

/// `Host.java`, kept for the life of the process.
pub struct AndroidHost {
    vm: JavaVM,
    host: Global<JObject<'static>>,
}

/// What the start itself asks of Android.
pub trait HostCalls {
    fn protect_window(&self, protected: bool) -> Result<()>;
    /// Tells the page that the server locked the vault on its own.
    fn locked(&self);
}

impl AndroidHost {
    pub fn new(env: &mut Env<'_>, host: &JObject<'_>) -> JniResult<Self> {
        Ok(Self {
            vm: env.get_java_vm()?,
            host: env.new_global_ref(host)?,
        })
    }

    /// Runs `work` with this thread attached to Java; an exception thrown there is the error.
    fn call<T>(
        &self,
        work: impl FnOnce(&mut Env<'_>, &JObject<'static>) -> JniResult<T>,
    ) -> Result<T> {
        self.vm
            .attach_current_thread(|env| work(env, &self.host))
            .map_err(|error: jni::errors::Error| java_error(&error))
    }

    /// Calls the method `name`, from bytes to bytes.
    fn convert(&self, name: &JNIStr, bytes: &[u8]) -> Result<Vec<u8>> {
        self.call(|env, host| {
            let given: JByteArray<'_> = env.byte_array_from_slice(bytes)?;
            let made: JObject<'_> = env
                .call_method(host, name, jni_sig!("([B)[B"), &[JValue::Object(&given)])?
                .l()?;
            let made: JByteArray<'_> = env.cast_local::<JByteArray>(made)?;
            env.convert_byte_array(&made)
        })
    }
}

fn texts(env: &mut Env<'_>, array: JObject<'_>) -> JniResult<Vec<String>> {
    let array: JObjectArray<'_, JString<'_>> = env.cast_local::<JObjectArray<JString>>(array)?;
    (0..array.len(env)?)
        .map(|index| array.get_element(env, index)?.try_to_string(env))
        .collect()
}

impl HostCalls for AndroidHost {
    fn protect_window(&self, protected: bool) -> Result<()> {
        self.call(|env, host| {
            env.call_method(
                host,
                jni_str!("protectWindow"),
                jni_sig!("(Z)V"),
                &[JValue::Bool(protected)],
            )?
            .v()
        })
    }

    fn locked(&self) {
        let told: Result<()> = self.call(|env, host| {
            env.call_method(host, jni_str!("locked"), jni_sig!("()V"), &[])?
                .v()
        });
        if let Err(error) = told {
            journal::error(&format!("the page was not told of the lock: {error:#}"));
        }
    }
}

/// The name `Host.java` knows each picker by.
const fn mode_name(mode: PickMode) -> &'static str {
    match mode {
        PickMode::Files => "files",
        PickMode::Version => "version",
        PickMode::Package => "package",
        PickMode::Logins => "logins",
        PickMode::Export => "export",
        // The page does not offer these on a phone; `Host.java` refuses them.
        PickMode::Folders => "folders",
        PickMode::Location => "location",
        PickMode::Backup => "backup",
        PickMode::Repair => "repair",
    }
}

impl Picker for AndroidHost {
    /// Android hands out contents, not paths: these are copies made in the app's own cache, and
    /// for an export the folder `Host.java` copies from once the export ends.
    fn pick(&self, mode: PickMode) -> Result<Vec<PathBuf>> {
        let paths: Vec<String> = self.call(|env, host| {
            let mode: JString<'_> = env.new_string(mode_name(mode))?;
            let picked: JObject<'_> = env
                .call_method(
                    host,
                    jni_str!("pick"),
                    jni_sig!("(Ljava/lang/String;)[Ljava/lang/String;"),
                    &[JValue::Object(&mode)],
                )?
                .l()?;
            texts(env, picked)
        })?;
        Ok(paths.into_iter().map(PathBuf::from).collect())
    }
}

/// Seals device keys with a key of the Android Keystore, which never leaves it.
impl SecretProtector for AndroidHost {
    fn protect(&self, secret: &[u8]) -> io::Result<Vec<u8>> {
        self.convert(jni_str!("seal"), secret)
            .map_err(io::Error::other)
    }

    fn unprotect(&self, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        self.convert(jni_str!("unseal"), sealed)
            .map(Zeroizing::new)
            .map_err(io::Error::other)
    }
}

/// The fingerprint, face or screen lock of the phone.
impl Hello for AndroidHost {
    fn available(&self) -> bool {
        self.call(|env, host| {
            env.call_method(host, jni_str!("canConfirm"), jni_sig!("()Z"), &[])?
                .z()
        })
        .inspect_err(|error| journal::error(&format!("screen lock unknown: {error:#}")))
        .unwrap_or(false)
    }

    fn verify(&self, message: &str) -> Result<bool> {
        self.call(|env, host| {
            let message: JString<'_> = env.new_string(message)?;
            env.call_method(
                host,
                jni_str!("confirm"),
                jni_sig!("(Ljava/lang/String;)Z"),
                &[JValue::Object(&message)],
            )?
            .z()
        })
    }
}

impl SecretClipboard for AndroidHost {
    fn copy(&self, text: &str) -> Result<u32> {
        let copied: jint = self.call(|env, host| {
            let text: JString<'_> = env.new_string(text)?;
            env.call_method(
                host,
                jni_str!("copySecret"),
                jni_sig!("(Ljava/lang/String;)I"),
                &[JValue::Object(&text)],
            )?
            .i()
        })?;
        Ok(u32::try_from(copied)?)
    }

    fn clear(&self, copied: u32) -> Result<()> {
        let copied: jint = jint::try_from(copied)?;
        self.call(|env, host| {
            env.call_method(
                host,
                jni_str!("clearSecret"),
                jni_sig!("(I)V"),
                &[JValue::Int(copied)],
            )?
            .v()
        })
    }
}

/// The local network, through Android's own service discovery.
pub struct PhoneNetwork(pub Arc<AndroidHost>);

/// Splits what `Host.java` found: `name=value` texts, with an empty one after each device.
fn announcements(texts: &[String]) -> Vec<Properties> {
    texts
        .split(String::is_empty)
        .filter(|device| !device.is_empty())
        .map(|device| {
            device
                .iter()
                .filter_map(|text| text.split_once('='))
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect()
        })
        .collect()
}

impl LocalNetwork for PhoneNetwork {
    fn announce(&self, name: &str, code: &str) -> Result<Announced> {
        let label: String = nearby::new_label()?;
        let properties: Vec<String> = nearby::properties_of(name, code)
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        let id: jint = self.0.call(|env, host| {
            let label: JString<'_> = env.new_string(&label)?;
            let empty: JString<'_> = env.new_string("")?;
            let array: JObjectArray<'_, JString<'_>> =
                JObjectArray::<JString>::new(env, properties.len(), &empty)?;
            for (index, property) in properties.iter().enumerate() {
                let property: JString<'_> = env.new_string(property)?;
                array.set_element(env, index, &property)?;
            }
            env.call_method(
                host,
                jni_str!("announce"),
                jni_sig!("(Ljava/lang/String;I[Ljava/lang/String;)I"),
                &[
                    JValue::Object(&label),
                    JValue::Int(jint::from(nearby::PORT)),
                    JValue::Object(&array),
                ],
            )?
            .i()
        })?;
        Ok(Box::new(Announcement {
            host: Arc::clone(&self.0),
            id,
        }))
    }

    fn find(&self) -> Result<Vec<NearbyPc>> {
        let patience: jint = jint::try_from(nearby::PATIENCE.as_millis())?;
        let found: Vec<String> = self.0.call(|env, host| {
            let found: JObject<'_> = env
                .call_method(
                    host,
                    jni_str!("find"),
                    jni_sig!("(I)[Ljava/lang/String;"),
                    &[JValue::Int(patience)],
                )?
                .l()?;
            texts(env, found)
        })?;
        Ok(nearby::pcs_of(&announcements(&found)))
    }
}

/// Takes this phone off the local network once dropped.
struct Announcement {
    host: Arc<AndroidHost>,
    id: jint,
}

impl Drop for Announcement {
    fn drop(&mut self) {
        let ended: Result<()> = self.host.call(|env, host| {
            env.call_method(
                host,
                jni_str!("endAnnounce"),
                jni_sig!("(I)V"),
                &[JValue::Int(self.id)],
            )?
            .v()
        });
        if let Err(error) = ended {
            journal::error(&format!("this phone may still be announced: {error:#}"));
        }
    }
}

/// Fetches through Android, whose own certificates tell GitHub from another site.
pub struct Downloads(pub Arc<AndroidHost>);

impl Source for Downloads {
    fn get<'a>(
        &'a self,
        url: &'a str,
        limit: u64,
        received: &'a (dyn Fn(u64) + Send + Sync),
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
        let (host, url): (Arc<AndroidHost>, String) = (Arc::clone(&self.0), url.to_owned());
        Box::pin(async move {
            let limit: jint = jint::try_from(limit)?;
            let body: Vec<u8> =
                tokio::task::spawn_blocking(move || host.fetch(&url, limit)).await??;
            received(u64::try_from(body.len())?);
            Ok(body)
        })
    }
}

impl AndroidHost {
    fn fetch(&self, url: &str, limit: jint) -> Result<Vec<u8>> {
        self.call(|env, host| {
            let url: JString<'_> = env.new_string(url)?;
            let body: JObject<'_> = env
                .call_method(
                    host,
                    jni_str!("fetch"),
                    jni_sig!("(Ljava/lang/String;I)[B"),
                    &[JValue::Object(&url), JValue::Int(limit)],
                )?
                .l()?;
            let body: JByteArray<'_> = env.cast_local::<JByteArray>(body)?;
            env.convert_byte_array(&body)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcements_are_split_at_the_empty_texts() {
        let texts: Vec<String> = ["name=A", "code0=x=y", "", "name=B", ""]
            .map(str::to_owned)
            .to_vec();
        let found: Vec<Properties> = announcements(&texts);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0]["code0"], "x=y");
        assert_eq!(found[1]["name"], "B");
    }
}
