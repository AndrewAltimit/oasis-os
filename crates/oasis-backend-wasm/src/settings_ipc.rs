//! The Settings app's requests (`/system/ipc`) and the state it shows
//! (`/system/state`): the browser build's counterpart of the desktop
//! shell's `commands/settings_ipc.rs` and `user_prefs.rs`. The preferences
//! and icon positions themselves live in [`oasis_core::settings`]; the file
//! they are kept in is saved by [`crate::persist`].

use oasis_core::backend::AudioBackend;
use oasis_core::i18n::{self, Locale};
use oasis_core::ipc;
use oasis_core::settings::{self, UserPrefs};
use oasis_core::skin::SkinTheme;
use oasis_core::startmenu::StartMenuState;
use oasis_core::toast::ToastLevel;
use oasis_core::vfs::{MemoryVfs, Vfs};

use crate::OasisWasm;

/// Take a request out of `path`, leaving it empty.
fn take_request(vfs: &mut MemoryVfs, path: &str) -> Option<String> {
    let data = vfs.read(path).ok().filter(|d| !d.is_empty())?;
    let _ = vfs.write(path, b"");
    let req = String::from_utf8_lossy(&data).trim().to_string();
    (!req.is_empty()).then_some(req)
}

impl OasisWasm {
    pub(crate) fn prefs(&self) -> UserPrefs {
        UserPrefs::from_store(&self.settings)
    }

    /// Change the preferences and write them to the settings file.
    fn update_prefs(&mut self, f: impl FnOnce(&mut UserPrefs)) {
        let mut prefs = self.prefs();
        f(&mut prefs);
        prefs.write_to(&mut self.settings);
        self.settings.save(&mut self.vfs);
    }

    pub(crate) fn toast(&mut self, message: impl Into<String>, level: ToastLevel) {
        self.toasts
            .show(message, level, self.active_theme.toast.ttl);
        self.frame.touch();
    }

    /// Publish the state the Settings app shows, and create the directory
    /// it posts its requests in.
    pub(crate) fn publish_runtime_state(&mut self) {
        for dir in ["/system", "/system/state", "/system/ipc"] {
            if !self.vfs.exists(dir) {
                let _ = self.vfs.mkdir(dir);
            }
        }
        let prefs = self.prefs();
        let reduced_motion = if prefs.reduced_motion { "1" } else { "0" };
        for (path, value) in [
            (ipc::SKIN_STATE_PATH, self.skin.manifest.name.clone()),
            (
                ipc::RESOLUTION_STATE_PATH,
                format!("{}x{}", self.width, self.height),
            ),
            (ipc::BACKEND_STATE_PATH, "Browser (WASM)".to_string()),
            (ipc::VOLUME_STATE_PATH, self.audio.get_volume().to_string()),
            (
                ipc::LOCALE_STATE_PATH,
                prefs
                    .locale
                    .unwrap_or_else(i18n::get_locale)
                    .code()
                    .to_string(),
            ),
            (ipc::FONT_SCALE_STATE_PATH, prefs.font_scale.to_string()),
            (ipc::REDUCED_MOTION_STATE_PATH, reduced_motion.to_string()),
        ] {
            let _ = self.vfs.write(path, value.as_bytes());
        }
    }

    /// Carry out the Settings app's requests, once a frame.
    pub(crate) fn poll_settings_ipc(&mut self) {
        let mut changed = false;

        if let Some(name) = take_request(&mut self.vfs, ipc::SKIN_CHANGE_REQUEST_PATH)
            && name != self.skin.manifest.name
        {
            self.apply_skin_swap(&name);
            // Remember only a swap that took.
            if self.skin.manifest.name == name {
                self.update_prefs(|p| p.skin = Some(name));
            }
            changed = true;
        }
        if let Some(req) = take_request(&mut self.vfs, ipc::SKIN_APPLY_THEME_REQUEST_PATH) {
            match SkinTheme::from_toml_str(&req) {
                Ok(theme) => {
                    let mut preview = self.skin.clone();
                    preview.theme = theme;
                    self.apply_skin_object(preview);
                    changed = true;
                },
                Err(e) => log::warn!("malformed theme preview: {e}"),
            }
        }
        // The canvas has the skin's own size and is scaled by the page, and
        // there is no skin directory to save to.
        for (path, message) in [
            (
                ipc::RESOLUTION_CHANGE_REQUEST_PATH,
                "The browser version runs at the skin's own size",
            ),
            (
                ipc::SKIN_SAVE_CUSTOM_REQUEST_PATH,
                "Custom skins cannot be saved in the browser version",
            ),
        ] {
            if take_request(&mut self.vfs, path).is_some() {
                self.toast(message, ToastLevel::Warning);
            }
        }

        if let Some(req) = take_request(&mut self.vfs, ipc::VOLUME_CHANGE_REQUEST_PATH) {
            match req.parse::<u32>() {
                Ok(v) => {
                    let v = v.min(100) as u8;
                    let _ = self.audio.set_volume(v);
                    self.update_prefs(|p| p.volume = v);
                    changed = true;
                },
                Err(_) => log::warn!("malformed volume request: {req}"),
            }
        }
        if let Some(req) = take_request(&mut self.vfs, ipc::LOCALE_CHANGE_REQUEST_PATH) {
            match Locale::from_code(&req) {
                Some(locale) => {
                    self.update_prefs(|p| p.locale = Some(locale));
                    let effective = i18n::set_ui_locale(locale);
                    self.rebuild_start_menu();
                    self.wm.retranslate_titles(&mut self.sdi);
                    self.update_clock();
                    if effective != locale {
                        let name = locale.english_name();
                        self.toast(
                            format!("{name}: font lacks glyphs, UI stays English"),
                            ToastLevel::Warning,
                        );
                    }
                    changed = true;
                },
                None => log::warn!("unknown locale request: {req}"),
            }
        }
        if let Some(req) = take_request(&mut self.vfs, ipc::FONT_SCALE_REQUEST_PATH) {
            match req.parse::<f32>() {
                Ok(f) if f.is_finite() => {
                    self.update_prefs(|p| p.font_scale = settings::clamp_font_scale(f));
                    let mut theme = self.skin.active_theme(self.width, self.height);
                    self.prefs().apply_font_scale(&mut theme);
                    self.active_theme = theme;
                    self.rebuild_start_menu();
                    changed = true;
                },
                _ => log::warn!("malformed font-scale request: {req}"),
            }
        }
        if let Some(req) = take_request(&mut self.vfs, ipc::REDUCED_MOTION_REQUEST_PATH) {
            let on = matches!(req.as_str(), "1" | "true" | "on");
            self.update_prefs(|p| p.reduced_motion = on);
            // From the skin's own flag, so that switching the preference
            // off gives the motion back.
            let mut skin = self.skin.clone();
            skin.features.reduced_motion =
                oasis_skin::resolve_skin_request(&skin.manifest.name, &self.skin)
                    .is_ok_and(|fresh| fresh.features.reduced_motion);
            self.apply_skin_object(skin);
            changed = true;
        }
        if let Some(req) = take_request(&mut self.vfs, ipc::HIGH_CONTRAST_REQUEST_PATH) {
            let target = settings::high_contrast_target(
                &mut self.settings,
                &self.skin.manifest.name,
                oasis_apps::settings::HIGH_CONTRAST_SKIN,
                req == "on",
            );
            if let Some(target) = target {
                self.apply_skin_swap(&target);
                let applied = self.skin.manifest.name.clone();
                self.update_prefs(|p| p.skin = Some(applied));
                changed = true;
            }
        }

        if changed {
            self.publish_runtime_state();
            self.frame.touch();
        }
    }

    /// Rebuild the start menu, whose labels and geometry come from the
    /// theme and the UI language.
    pub(crate) fn rebuild_start_menu(&mut self) {
        let open = self.start_menu.is_open();
        self.start_menu = StartMenuState::new_with_theme(
            StartMenuState::default_items(&self.active_theme),
            &self.active_theme,
        );
        if open {
            self.offer_apps();
            self.start_menu.toggle();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_request_is_taken_once() {
        let mut vfs = MemoryVfs::new();
        assert_eq!(take_request(&mut vfs, "/req"), None);
        vfs.write("/req", b" 35\n").unwrap();
        assert_eq!(take_request(&mut vfs, "/req").as_deref(), Some("35"));
        assert_eq!(take_request(&mut vfs, "/req"), None);
    }
}
