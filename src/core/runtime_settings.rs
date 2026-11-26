//! One runtime configuration shared by consumers. Loading and persistence belong
//! to the application boundary; readers never consult a configuration file.
use super::settings::Settings;
use parking_lot::{RwLock, RwLockReadGuard};

pub struct RuntimeSettings {
    value: RwLock<Settings>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_edit_does_not_publish_partial_or_invalid_settings() {
        let settings = RuntimeSettings::new(Settings::default());
        let before = settings.snapshot().export_json().unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            settings.update(|value| {
                value.volume = f32::NAN;
                value.proxy_enable = true;
                panic!("fixture edit failure");
            });
        }));
        assert!(result.is_err());
        assert!(settings.read().volume.is_finite());
        assert_eq!(settings.snapshot().export_json().unwrap(), before);
        settings.update(|value| value.volume = 2.0);
        assert_eq!(settings.read().volume, 1.0);
    }
}

impl RuntimeSettings {
    pub fn new(mut value: Settings) -> Self {
        value.normalize();
        Self {
            value: RwLock::new(value),
        }
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Settings> {
        self.value.read()
    }

    pub fn snapshot(&self) -> Settings {
        self.read().clone()
    }

    pub(crate) fn update<R>(&self, change: impl FnOnce(&mut Settings) -> R) -> R {
        let mut value = self.value.write();
        // The worker pool can recover an unwinding edit. Publish only a fully
        // completed, normalized draft so readers never see a partial edit.
        let mut draft = value.clone();
        let result = change(&mut draft);
        draft.normalize();
        *value = draft;
        result
    }

    pub(crate) fn replace(&self, mut value: Settings) {
        value.normalize();
        *self.value.write() = value;
    }
}
