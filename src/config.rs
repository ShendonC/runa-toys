use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_RECENT_COLORS: usize = 10;
const CURRENT_CONFIG_VERSION: u32 = 5;
const LEGACY_V1_V2_BORDER_RGB: [u8; 3] = [56, 189, 248];
pub const DEFAULT_BORDER_RGB: [u8; 3] = [251, 191, 36]; // Runa Toys Solar Cyber Gold (#FBBF24)

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub config_version: u32,
    pub always_on_top_enabled: bool,
    pub color_picker_enabled: bool,
    pub text_extractor_enabled: bool,
    pub peek_enabled: bool,
    pub snip_enabled: bool,
    pub snip_quick_markup_default: bool,
    pub snip_replace_printscreen: bool,
    pub snip_auto_save: bool,
    pub snip_save_dir: String,
    pub border_color_rgb: [u8; 3],
    pub border_thickness: i32,
    pub border_radius: i32,
    pub play_sound: bool,
    pub recent_colors: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: CURRENT_CONFIG_VERSION,
            always_on_top_enabled: true,
            color_picker_enabled: true,
            text_extractor_enabled: false,
            peek_enabled: true,
            snip_enabled: true,
            snip_quick_markup_default: false,
            snip_replace_printscreen: true,
            snip_auto_save: false,
            snip_save_dir: String::new(),
            border_color_rgb: DEFAULT_BORDER_RGB,
            border_thickness: 4,
            border_radius: 10,
            play_sound: true,
            recent_colors: Vec::new(),
        }
    }
}

impl Config {
    pub fn config_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            PathBuf::from(appdata).join("runa-toys").join("config.json")
        } else {
            PathBuf::from("runa-toys-config.json")
        }
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => {
                let trimmed = raw.trim_start_matches('\u{feff}');
                let raw_has_version = serde_json::from_str::<serde_json::Value>(trimmed)
                    .ok()
                    .and_then(|v| v.get("config_version").and_then(|n| n.as_u64()))
                    .unwrap_or(0);
                serde_json::from_str::<Config>(trimmed)
                    .map(|mut c| {
                        // One-time v1 -> v2 migration: untouched v0.1.0 config defaulted
                        // text_extractor_enabled to true, conflicting with Windows 11 native Win+Shift+T.
                        if raw_has_version < 2 {
                            let looks_untouched_v1 = c.text_extractor_enabled
                                && c.always_on_top_enabled
                                && c.color_picker_enabled
                                && c.peek_enabled
                                && c.recent_colors.is_empty();
                            if looks_untouched_v1 {
                                c.text_extractor_enabled = false;
                            }
                        }
                        // One-time v2 -> v3 migration: upgrade untouched legacy sky-blue border default
                        // to Runa Toys Solar Cyber Gold (#FBBF24) while preserving custom user RGB.
                        // One-time v4 -> v5 migration: enable PrintScreen / Win+Shift+S capture by default
                        if raw_has_version < 5 {
                            c.snip_enabled = true;
                            c.snip_replace_printscreen = true;
                        }
                        if raw_has_version < CURRENT_CONFIG_VERSION as u64 {
                            if c.border_color_rgb == LEGACY_V1_V2_BORDER_RGB {
                                c.border_color_rgb = DEFAULT_BORDER_RGB;
                            }
                            c.config_version = CURRENT_CONFIG_VERSION;
                        }
                        c.sanitize();
                        c
                    })
                    .unwrap_or_default()
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create config dir: {e}"))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize config: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json.as_bytes())
            .map_err(|e| format!("failed to write temp config: {e}"))?;
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            fs::write(path, json.as_bytes())
                .map_err(|e2| format!("failed to write config ({e}; {e2})"))?;
        }
        Ok(())
    }

    pub fn add_recent_color(&mut self, hex: &str) {
        let normalized = hex.trim().to_ascii_uppercase();
        if normalized.is_empty() {
            return;
        }
        self.recent_colors.retain(|c| c != &normalized);
        self.recent_colors.insert(0, normalized);
        if self.recent_colors.len() > MAX_RECENT_COLORS {
            self.recent_colors.truncate(MAX_RECENT_COLORS);
        }
    }

    pub fn sanitize(&mut self) {
        self.border_thickness = self.border_thickness.clamp(2, 16);
        self.border_radius = self.border_radius.clamp(0, 32);
        if self.recent_colors.len() > MAX_RECENT_COLORS {
            self.recent_colors.truncate(MAX_RECENT_COLORS);
        }
    }

    pub fn open_in_editor(&self) {
        let path = Self::config_path();
        if !path.exists() {
            let _ = self.save_to(&path);
        }
        crate::screen::shell_open_path(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_config_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("runa_toys_test_{tag}_{nanos}.json"))
    }

    #[test]
    fn default_config_disables_text_extractor_by_default() {
        let cfg = Config::default();
        assert_eq!(cfg.config_version, CURRENT_CONFIG_VERSION);
        assert!(cfg.always_on_top_enabled);
        assert!(cfg.color_picker_enabled);
        assert!(!cfg.text_extractor_enabled);
        assert!(cfg.peek_enabled);
        assert!(cfg.snip_enabled);
        assert!(cfg.snip_replace_printscreen);
        assert_eq!(cfg.border_thickness, 4);
    }

    #[test]
    fn migrates_untouched_v1_config_to_disable_text_extractor() {
        let path = temp_config_path("v1_migrate");
        let v1_json = r#"{
  "always_on_top_enabled": true,
  "color_picker_enabled": true,
  "text_extractor_enabled": true,
  "peek_enabled": true,
  "border_color_rgb": [56, 189, 248],
  "border_thickness": 4,
  "border_radius": 10,
  "play_sound": true,
  "recent_colors": []
}"#;
        fs::write(&path, v1_json).unwrap();
        let loaded = Config::load_from(&path);
        assert_eq!(loaded.config_version, CURRENT_CONFIG_VERSION);
        assert!(!loaded.text_extractor_enabled);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn respects_explicit_v2_text_extractor_override() {
        let path = temp_config_path("v2_explicit");
        let mut cfg = Config::default();
        cfg.text_extractor_enabled = true;
        cfg.save_to(&path).unwrap();
        let loaded = Config::load_from(&path);
        assert!(loaded.text_extractor_enabled);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = temp_config_path("roundtrip");
        let mut cfg = Config::default();
        cfg.peek_enabled = false;
        cfg.border_color_rgb = [255, 105, 180];
        cfg.add_recent_color("#ff69b4");
        cfg.save_to(&path).expect("save should succeed");

        let loaded = Config::load_from(&path);
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.recent_colors, vec!["#FF69B4".to_string()]);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn recent_colors_dedupes_and_caps_at_ten() {
        let mut cfg = Config::default();
        for i in 0..15 {
            cfg.add_recent_color(&format!("#{:06X}", i));
        }
        assert_eq!(cfg.recent_colors.len(), 10);
        assert_eq!(cfg.recent_colors[0], "#00000E");

        cfg.add_recent_color("#00000A");
        assert_eq!(cfg.recent_colors.len(), 10);
        assert_eq!(cfg.recent_colors[0], "#00000A");
    }

    #[test]
    fn corrupt_json_falls_back_to_default() {
        let path = temp_config_path("corrupt");
        fs::write(&path, "{ not valid json").unwrap();
        let loaded = Config::load_from(&path);
        assert_eq!(loaded, Config::default());
        let _ = fs::remove_file(&path);
    }
}
