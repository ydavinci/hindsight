use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Woher eine Tonspur ihren Ton bekommt.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Alles zusammen: Desktop und Mikrofon.
    Mix,
    /// Nur die genannten Programme.
    App,
    /// Alle Programme, die keine eigene Spur haben (meist das Spiel).
    Rest,
    Mic,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Track {
    pub name: String,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<String>,
}

impl Track {
    pub fn new(name: &str, source: Source, apps: &[&str]) -> Self {
        Track {
            name: name.into(),
            source,
            apps: apps.iter().map(|s| s.to_string()).collect(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Config {
    pub key: String,
    pub buffer_seconds: u32,
    pub save_dir: PathBuf,
    /// Leer = größter angeschlossener Monitor.
    pub monitor: String,
    /// Höchstgröße als "BxH", "0x0" = Original.
    pub resolution: String,
    pub fps: u32,
    /// Bevorzugter GPU-Codec. Die CPU verwendet immer H.264.
    pub codec: String,
    pub cpu_encoder: bool,
    pub constant_quality: bool,
    pub quality: u8,
    pub bitrate_mbit: u32,
    pub cursor: bool,
    pub buffer_on_disk: bool,
    pub notify: bool,
    pub tracks: Vec<Track>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            key: "F8".into(),
            buffer_seconds: 60,
            save_dir: crate::home().join("Videos"),
            monitor: String::new(),
            resolution: "0x0".into(),
            fps: 60,
            codec: "h264".into(),
            cpu_encoder: false,
            constant_quality: false,
            quality: 23,
            bitrate_mbit: 40,
            cursor: true,
            buffer_on_disk: false,
            notify: true,
            tracks: vec![
                Track::new("Alles", Source::Mix, &[]),
                Track::new("Spiel", Source::Rest, &[]),
                Track::new("Discord", Source::App, &["Discord", "vesktop", "WEBRTC VoiceEngine"]),
                Track::new("Musik", Source::App, &["Cider", "Spotify"]),
                Track::new("Mikro", Source::Mic, &[]),
            ],
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        crate::config_dir().join("config.toml")
    }

    /// Fehlt die Datei, gelten die Vorgaben. Eine kaputte Datei ist ein Fehler,
    /// damit sie nicht unbemerkt überschrieben wird.
    pub fn load() -> Result<Self, String> {
        let p = Self::path();
        match std::fs::read_to_string(&p) {
            Ok(s) => toml::from_str(&s).map_err(|e| format!("{}: {e}", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", p.display())),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let p = Self::path();
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(crate::config_dir()).map_err(|e| e.to_string())?;
        let tmp = p.with_extension("toml.tmp");
        std::fs::write(&tmp, text)
            .and_then(|_| std::fs::rename(&tmp, &p))
            .map_err(|e| e.to_string())
    }

    pub fn video_args(&self, nvidia: bool) -> Result<Vec<String>, String> {
        let (device, codec) = if self.cpu_encoder {
            ("cpu", "h264")
        } else {
            ("gpu", self.codec.as_str())
        };
        let mut args = vec!["-encoder".into(), device.into(), "-k".into(), codec.into()];
        if self.constant_quality {
            let q = self.quality;
            if !(1..=51).contains(&q) {
                return Err("Qualität muss zwischen 1 und 51 liegen".into());
            }
            // GSR 6.2.4 setzt bei -bm vbr eigene Bitratenlimits. Im QP-Modus
            // können wir den festen QP über die letzten FFmpeg-Optionen aufheben.
            let options = if self.cpu_encoder {
                format!("qp=-1;crf={q}")
            } else if nvidia {
                format!("qp=-1;rc=vbr;cq={q};b=0")
            } else {
                return Err("Konstante Qualität benötigt NVIDIA NVENC oder den CPU-Encoder".into());
            };
            args.extend(["-bm".into(), "qp".into(), "-ffmpeg-video-opts".into(), options]);
        } else {
            args.extend(["-bm".into(), "cbr".into(), "-q".into(), (self.bitrate_mbit * 1000).to_string()]);
        }
        Ok(args)
    }

    /// Schätzung bei fester Bitrate.
    pub fn estimated_mb(&self) -> u64 {
        self.bitrate_mbit as u64 * self.buffer_seconds as u64 / 8
    }

    /// Ändert sich nur Taste oder Meldung, darf der Puffer weiterlaufen.
    pub fn needs_restart(&self, new: &Config) -> bool {
        let strip = |c: &Config| Config {
            key: String::new(),
            notify: true,
            ..c.clone()
        };
        strip(self) != strip(new)
    }

    /// Argumente für `-a`, eins pro Tonspur.
    pub fn audio_args(&self) -> Vec<String> {
        let clean = |s: &str| s.replace(['|', '\n'], " ").trim().to_string();
        let own_track: Vec<String> = self
            .tracks
            .iter()
            .filter(|t| t.source == Source::App)
            .flat_map(|t| t.apps.iter().map(|a| clean(a)))
            .filter(|a| !a.is_empty())
            .collect();
        self.tracks
            .iter()
            .filter_map(|t| {
                let src: Vec<String> = match t.source {
                    Source::Mix => vec!["default_output".into(), "default_input".into()],
                    Source::Mic => vec!["default_input".into()],
                    Source::Rest if own_track.is_empty() => vec!["default_output".into()],
                    Source::Rest => own_track.iter().map(|a| format!("app-inverse:{a}")).collect(),
                    Source::App => t
                        .apps
                        .iter()
                        .map(|a| clean(a))
                        .filter(|a| !a.is_empty())
                        .map(|a| format!("app:{a}"))
                        .collect(),
                };
                (!src.is_empty()).then(|| format!("name:{}|{}", clean(&t.name), src.join("|")))
            })
            .collect()
    }
}

/// Das Aufnahmegerät von GSR zählt, auch bei mehreren installierten GPUs.
pub fn nvidia_encoder() -> bool {
    std::process::Command::new("gpu-screen-recorder")
        .arg("--info")
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).lines().any(|l| l == "vendor|nvidia"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_bitrate_and_quality_encoders() {
        let mut c: Config = toml::from_str("codec = 'av1'\nbitrate_mbit = 100").unwrap();
        assert_eq!(
            c.video_args(false).unwrap(),
            ["-encoder", "gpu", "-k", "av1", "-bm", "cbr", "-q", "100000"]
        );
        let previous = c.clone();
        c.constant_quality = true;
        assert!(previous.needs_restart(&c));
        assert!(c.video_args(false).is_err());
        assert_eq!(
            c.video_args(true).unwrap(),
            [
                "-encoder",
                "gpu",
                "-k",
                "av1",
                "-bm",
                "qp",
                "-ffmpeg-video-opts",
                "qp=-1;rc=vbr;cq=23;b=0"
            ]
        );
        c.cpu_encoder = true;
        c.quality = 19;
        assert_eq!(
            c.video_args(true).unwrap(),
            ["-encoder", "cpu", "-k", "h264", "-bm", "qp", "-ffmpeg-video-opts", "qp=-1;crf=19"]
        );
        c.quality = 0;
        assert!(c.video_args(true).is_err());
        c.constant_quality = false;
        assert_eq!(c.video_args(false).unwrap()[3], "h264");
        assert_eq!(c.codec, "av1");
    }

    #[test]
    fn rest_excludes_every_app_with_its_own_track() {
        let a = Config::default().audio_args();
        assert_eq!(a[0], "name:Alles|default_output|default_input");
        assert_eq!(
            a[1],
            "name:Spiel|app-inverse:Discord|app-inverse:vesktop|app-inverse:WEBRTC VoiceEngine|app-inverse:Cider|app-inverse:Spotify"
        );
        assert_eq!(a[4], "name:Mikro|default_input");
    }

    #[test]
    fn rest_without_apps_is_the_whole_desktop_and_empty_app_tracks_vanish() {
        let c = Config {
            tracks: vec![Track::new("Rest", Source::Rest, &[]), Track::new("Leer", Source::App, &[" "])],
            ..Config::default()
        };
        assert_eq!(c.audio_args(), ["name:Rest|default_output"]);
    }

    #[test]
    fn roundtrip_and_restart_rules() {
        let c = Config::default();
        assert_eq!(toml::from_str::<Config>(&toml::to_string(&c).unwrap()).unwrap(), c);
        assert_eq!(toml::from_str::<Config>("fps = 120").unwrap().fps, 120);
        assert!(!c.needs_restart(&Config {
            key: "F9".into(),
            ..c.clone()
        }));
        assert!(c.needs_restart(&Config { fps: 120, ..c.clone() }));
    }
}
