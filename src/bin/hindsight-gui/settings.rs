//! Einstellungen. Sofort speichern, den laufenden Puffer erst beim Schließen aktualisieren.
use crate::library::Library;
use crate::{background, service};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use hindsight::config::{Config, Source, Track};
use hindsight::ipc::{self, Request};
use std::cell::{Cell, RefCell};
use std::process::Command;
use std::rc::Rc;

const RESOLUTIONS: [(&str, &str); 5] = [
    ("Original", "0x0"),
    ("2160p", "3840x2160"),
    ("1440p", "2560x1440"),
    ("1080p", "1920x1080"),
    ("720p", "1280x720"),
];
const FPS: [u32; 5] = [30, 60, 90, 120, 144];
const CODECS: [(&str, &str); 3] = [
    ("H.264 (läuft überall)", "h264"),
    ("HEVC (kleiner)", "hevc"),
    ("AV1 (am kleinsten)", "av1"),
];
/// Name, Auflösung, FPS, Mbit/s
const PRESETS: [(&str, &str, u32, u32); 4] = [
    ("Sparsam", "1280x720", 60, 10),
    ("Ausgewogen", "1920x1080", 60, 20),
    ("Hoch", "0x0", 60, 40),
    ("Maximal", "0x0", 120, 80),
];
const SOURCES: [(&str, Source); 4] = [
    ("Bestimmte Programme", Source::App),
    ("Alle übrigen Programme (Spiel)", Source::Rest),
    ("Mikrofon", Source::Mic),
    ("Alles zusammen", Source::Mix),
];

type Shared = Rc<Settings>;

struct Settings {
    current: RefCell<Config>,
    saved: RefCell<Config>,
    persist: Box<dyn Fn(&Config) -> Result<(), String>>,
}

impl Settings {
    fn new(config: Config, persist: impl Fn(&Config) -> Result<(), String> + 'static) -> Self {
        Self {
            current: RefCell::new(config.clone()),
            saved: RefCell::new(config),
            persist: Box::new(persist),
        }
    }

    fn borrow(&self) -> std::cell::Ref<'_, Config> {
        self.current.borrow()
    }

    fn borrow_mut(&self) -> Edit<'_> {
        Edit {
            settings: self,
            config: self.current.borrow_mut(),
        }
    }

    fn save(&self, config: &Config) -> Result<(), String> {
        if *self.saved.borrow() != *config {
            (self.persist)(config)?;
            self.saved.replace(config.clone());
        }
        Ok(())
    }
}

// Ein zusammenhängender Bearbeitungsschritt (z. B. ein Qualitätsprofil)
// soll nur einmal und mit allen geänderten Feldern gespeichert werden.
struct Edit<'a> {
    settings: &'a Settings,
    config: std::cell::RefMut<'a, Config>,
}

impl std::ops::Deref for Edit<'_> {
    type Target = Config;

    fn deref(&self) -> &Config {
        &self.config
    }
}

impl std::ops::DerefMut for Edit<'_> {
    fn deref_mut(&mut self) -> &mut Config {
        &mut self.config
    }
}

impl Drop for Edit<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            // Der Dialog zeigt Schreibfehler an. Beim Schließen erneut versuchen.
            let _ = self.settings.save(&self.config);
        }
    }
}

#[cfg(test)]
impl Default for Settings {
    fn default() -> Self {
        Self::new(Config::default(), |_| Ok(()))
    }
}

#[cfg(test)]
mod autosave_tests {
    use super::*;

    #[test]
    fn saves_complete_edits_immediately_and_retries_failed_writes() {
        let writes = Rc::new(RefCell::new(Vec::new()));
        let log = writes.clone();
        let initial = Config::default();
        let cfg = Settings::new(initial.clone(), move |config| {
            log.borrow_mut().push(config.clone());
            if log.borrow().len() == 2 {
                Err("Schreibfehler".into())
            } else {
                Ok(())
            }
        });
        cfg.borrow_mut().fps = initial.fps;
        assert!(writes.borrow().is_empty());
        {
            let mut edit = cfg.borrow_mut();
            edit.fps = 120;
            edit.buffer_seconds = 42;
        }
        assert_eq!(&*writes.borrow(), &[cfg.borrow().clone()]);
        cfg.borrow_mut().tracks.pop();
        assert_ne!(*cfg.saved.borrow(), *cfg.borrow());
        cfg.save(&cfg.borrow()).unwrap();
        assert_eq!(*cfg.saved.borrow(), *cfg.borrow());
        assert_eq!(writes.borrow().len(), 3);
    }
}

fn gsr_list(arg: &str) -> Vec<String> {
    let out = Command::new("gpu-screen-recorder")
        .arg(arg)
        .output()
        .map(|o| o.stdout)
        .unwrap_or_default();
    let mut v: Vec<String> = String::from_utf8_lossy(&out)
        .lines()
        .map(|l| l.split('|').next().unwrap_or(l).trim().to_string())
        .collect();
    v.retain(|s| !s.is_empty());
    v.sort_by_key(|s| s.to_lowercase());
    v.dedup();
    v
}

fn combo(title: &str, names: &[&str], selected: usize) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(names)).build();
    row.set_selected(selected as u32);
    row
}

fn switch(title: &str, subtitle: &str, on: bool, set: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(on).build();
    row.connect_active_notify(move |r| set(r.is_active()));
    row
}

pub fn show(lib: &Rc<Library>) {
    let lib = Rc::downgrade(lib);
    background(hindsight::config::nvidia_encoder, move |nvidia| {
        if let Some(lib) = lib.upgrade() {
            present(&lib, nvidia);
        }
    });
}

fn present(lib: &Rc<Library>, nvidia: bool) {
    // Ein zweiter Klick während der Encoder-Abfrage darf kein zweites Fenster öffnen.
    if lib.window.visible_dialog().is_some() {
        return;
    }
    let old = match Config::load() {
        Ok(c) => c,
        Err(e) => return lib.toast(&e),
    };
    let dialog = adw::PreferencesDialog::builder()
        .title("Einstellungen")
        .content_width(660)
        .content_height(720)
        .build();
    let weak_dialog = dialog.downgrade();
    let cfg = Rc::new(Settings::new(old.clone(), move |config| {
        config.save().inspect_err(|e| {
            if let Some(dialog) = weak_dialog.upgrade() {
                dialog.add_toast(adw::Toast::new(&format!("Nicht gespeichert: {e}")));
            }
        })
    }));
    dialog.add(&video_page(&cfg, nvidia));
    dialog.add(&audio_page(&cfg));
    dialog.add(&general_page(&cfg, lib, &dialog));
    let lib2 = lib.clone();
    dialog.connect_closed(move |_| {
        let new = cfg.borrow().clone();
        if let Err(e) = cfg.save(&new) {
            lib2.toast(&format!("Nicht gespeichert: {e}"));
        }
        if *cfg.saved.borrow() == old {
            return;
        }
        let lib = lib2.clone();
        background(
            || ipc::send(&Request::Reload),
            move |r| {
                match r {
                    Some(r) if !r.ok => lib.toast(&r.message),
                    _ => lib.toast("Einstellungen übernommen"),
                }
                lib.refresh();
                lib.poll_status();
            },
        );
    });
    dialog.present(Some(&lib.window));
}

fn video_page(cfg: &Shared, nvidia: bool) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Qualität")
        .icon_name("camera-video-symbolic")
        .build();
    let c = cfg.borrow().clone();
    let find = |c: &Config| {
        PRESETS
            .iter()
            .position(|p| (p.1, p.2, p.3) == (c.resolution.as_str(), c.fps, c.bitrate_mbit))
    };

    let mut names: Vec<&str> = PRESETS.iter().map(|p| p.0).collect();
    names.push("Eigene");
    let preset = combo("Voreinstellung", &names, find(&c).unwrap_or(PRESETS.len()));
    let res = combo(
        "Auflösung",
        &RESOLUTIONS.map(|r| r.0),
        RESOLUTIONS.iter().position(|r| r.1 == c.resolution).unwrap_or(0),
    );
    let fps_names = FPS.map(|f| format!("{f} FPS"));
    let fps = combo(
        "Bildrate",
        &fps_names.each_ref().map(|s| s.as_str()),
        FPS.iter().position(|f| *f == c.fps).unwrap_or(1),
    );
    let gpu = if nvidia { "NVIDIA NVENC" } else { "GPU" };
    let encoder = combo("Encoder", &[gpu, "CPU (x264)"], c.cpu_encoder as usize);
    let mode = combo(
        "Bitratensteuerung",
        &["Feste Bitrate (CBR)", "Konstante Qualität"],
        c.constant_quality as usize,
    );
    let quality = adw::SpinRow::builder()
        .subtitle("Niedriger bedeutet höhere Qualität und größere Clips.")
        .adjustment(&gtk::Adjustment::new(c.quality as f64, 1.0, 51.0, 1.0, 5.0, 0.0))
        .build();
    let cpu_codec = combo("Codec", &["H.264"], 0);
    cpu_codec.set_sensitive(false);
    let codec = combo(
        "Codec",
        &CODECS.map(|c| c.0),
        CODECS.iter().position(|k| k.1 == c.codec).unwrap_or(0),
    );
    let rate = adw::SpinRow::builder()
        .title("Bitrate")
        .subtitle("Mbit pro Sekunde. Mehr ist schärfer und größer.")
        .adjustment(&gtk::Adjustment::new(c.bitrate_mbit as f64, 2.0, 200.0, 1.0, 10.0, 0.0))
        .build();
    let video = adw::PreferencesGroup::builder().title("Bild").build();
    for r in [&encoder, &codec, &cpu_codec, &mode, &preset, &res, &fps] {
        video.add(r);
    }
    video.add(&rate);
    video.add(&quality);

    let len = adw::SpinRow::builder()
        .title("Länge")
        .subtitle("Sekunden, die ein Clip zurückreicht")
        .adjustment(&gtk::Adjustment::new(c.buffer_seconds as f64, 5.0, 1800.0, 5.0, 30.0, 0.0))
        .build();
    let buffer = adw::PreferencesGroup::builder().title("Puffer").build();
    buffer.add(&len);
    let k = cfg.clone();
    buffer.add(&switch(
        "Puffer auf der Festplatte",
        "Spart Arbeitsspeicher, belastet aber dauerhaft die SSD",
        c.buffer_on_disk,
        move |v| k.borrow_mut().buffer_on_disk = v,
    ));
    page.add(&video);
    page.add(&buffer);

    let refresh_video = Rc::new(glib::clone!(
        #[weak]
        codec,
        #[weak]
        cpu_codec,
        #[weak]
        preset,
        #[weak]
        quality,
        #[weak]
        rate,
        #[weak]
        mode,
        #[weak]
        buffer,
        #[strong]
        cfg,
        move || {
            let c = cfg.borrow();
            codec.set_visible(!c.cpu_encoder);
            cpu_codec.set_visible(c.cpu_encoder);
            mode.set_visible(nvidia || c.cpu_encoder || c.constant_quality);
            preset.set_visible(!c.constant_quality);
            rate.set_visible(!c.constant_quality);
            quality.set_visible(c.constant_quality);
            quality.set_title(if c.cpu_encoder { "Qualität (CRF)" } else { "Qualität (CQ)" });
            if c.constant_quality {
                buffer.set_description(Some(
                    "Die Bitrate variiert mit dem Bildinhalt. Der Puffer kann bei viel Bewegung deutlich mehr Speicher benötigen.",
                ));
                return;
            }
            buffer.set_description(Some(&format!(
                "Ein voller Clip hat etwa {} MB. So viel Platz belegt auch der Puffer.",
                c.estimated_mb()
            )));
        }
    ));
    refresh_video();

    // Voreinstellung und Einzelwerte halten sich gegenseitig aktuell.
    let syncing = Rc::new(Cell::new(false));
    let changed = Rc::new(glib::clone!(
        #[strong]
        cfg,
        #[strong]
        syncing,
        #[weak]
        encoder,
        #[weak]
        mode,
        #[weak]
        quality,
        #[weak]
        res,
        #[weak]
        fps,
        #[weak]
        codec,
        #[weak]
        rate,
        #[weak]
        len,
        #[weak]
        preset,
        #[strong]
        refresh_video,
        move || {
            if syncing.get() {
                return;
            }
            {
                let mut c = cfg.borrow_mut();
                c.resolution = RESOLUTIONS[res.selected() as usize].1.into();
                c.fps = FPS[fps.selected() as usize];
                c.cpu_encoder = encoder.selected() == 1;
                c.constant_quality = mode.selected() == 1 && (nvidia || c.cpu_encoder);
                c.quality = quality.value() as u8;
                c.codec = CODECS[codec.selected() as usize].1.into();
                c.bitrate_mbit = rate.value() as u32;
                c.buffer_seconds = len.value() as u32;
            }
            syncing.set(true);
            mode.set_selected(cfg.borrow().constant_quality as u32);
            preset.set_selected(find(&cfg.borrow()).unwrap_or(PRESETS.len()) as u32);
            syncing.set(false);
            refresh_video();
        }
    ));
    for r in [&res, &fps, &codec, &encoder, &mode] {
        r.connect_selected_notify(glib::clone!(
            #[strong]
            changed,
            move |_| changed()
        ));
    }
    for r in [&rate, &len, &quality] {
        r.connect_value_notify(glib::clone!(
            #[strong]
            changed,
            move |_| changed()
        ));
    }
    preset.connect_selected_notify(move |p| {
        let Some(&(_, r, f, b)) = PRESETS.get(p.selected() as usize).filter(|_| !syncing.get()) else {
            return;
        };
        syncing.set(true);
        res.set_selected(RESOLUTIONS.iter().position(|x| x.1 == r).unwrap() as u32);
        fps.set_selected(FPS.iter().position(|x| *x == f).unwrap() as u32);
        rate.set_value(b as f64);
        syncing.set(false);
        changed();
    });
    page
}

fn audio_page(cfg: &Shared) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Tonspuren")
        .icon_name("audio-volume-high-symbolic")
        .build();
    rebuild_tracks(&page, cfg, None);
    page
}

enum TrackAction {
    Add(Track),
    Remove(usize),
    MoveToFront(usize),
}

/// Baut die Spurliste neu auf. `open` ist die Spur, die aufgeklappt sein soll.
fn rebuild_tracks(page: &adw::PreferencesPage, cfg: &Shared, open: Option<usize>) {
    let group = adw::PreferencesGroup::builder()
        .title("Spuren im Clip")
        .description("Jede Spur lässt sich im Editor einzeln regeln. Die erste Spur hört man in normalen Playern.")
        .build();
    let redo: Rc<dyn Fn(TrackAction)> = {
        let (page, cfg, group) = (page.downgrade(), cfg.clone(), group.downgrade());
        // Nach einer Änderung sind die Zeilenindizes dieser Gruppe veraltet.
        let pending = Cell::new(false);
        Rc::new(move |action| {
            if pending.replace(true) {
                return;
            }
            let open = {
                let tracks = &mut cfg.borrow_mut().tracks;
                match action {
                    TrackAction::Add(track) => {
                        tracks.push(track);
                        Some(tracks.len() - 1)
                    }
                    TrackAction::Remove(i) => {
                        tracks.remove(i);
                        None
                    }
                    TrackAction::MoveToFront(i) => {
                        let track = tracks.remove(i);
                        tracks.insert(0, track);
                        None
                    }
                }
            };
            // Erst nach dem laufenden Signal umbauen.
            let (page, cfg, group) = (page.clone(), cfg.clone(), group.clone());
            glib::idle_add_local_once(move || {
                if let (Some(page), Some(group)) = (page.upgrade(), group.upgrade()) {
                    page.remove(&group);
                    rebuild_tracks(&page, &cfg, open);
                }
            });
        })
    };

    let add = gtk::MenuButton::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Spur hinzufügen")
        .css_classes(["flat"])
        .build();
    let pop = gtk::Popover::new();
    add.set_popover(Some(&pop));
    group.set_header_suffix(Some(&add));
    pop.connect_show(glib::clone!(
        #[strong]
        redo,
        move |pop| {
            let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
            list.append(
                &gtk::Label::builder()
                    .label("Programme mit Ton")
                    .css_classes(["caption-heading", "dim-label"])
                    .margin_bottom(6)
                    .build(),
            );
            pop.set_child(Some(&list));
            let (redo, pop) = (redo.clone(), pop.clone());
            background(
                || gsr_list("--list-application-audio"),
                move |apps| {
                    let choices = apps.into_iter().map(|a| (a.clone(), Track::new(&a, Source::App, &[&a])));
                    for (label, track) in choices.chain([("Andere Spur".to_string(), Track::new("Neue Spur", Source::App, &[]))]) {
                        let b = gtk::Button::builder().label(&label).css_classes(["flat"]).build();
                        b.connect_clicked(glib::clone!(
                            #[strong]
                            redo,
                            #[weak]
                            pop,
                            move |_| {
                                pop.popdown();
                                redo(TrackAction::Add(track.clone()));
                            }
                        ));
                        list.append(&b);
                    }
                },
            );
        }
    ));

    for (i, t) in cfg.borrow().tracks.iter().enumerate() {
        group.add(&track_row(cfg, i, t, &redo, open == Some(i)));
    }
    page.add(&group);
}

fn describe(t: &Track) -> String {
    match t.source {
        Source::App if t.apps.is_empty() => "Noch kein Programm gewählt".into(),
        Source::App => t.apps.join(", "),
        s => SOURCES.iter().find(|x| x.1 == s).unwrap().0.into(),
    }
}

fn track_row(cfg: &Shared, i: usize, t: &Track, redo: &Rc<dyn Fn(TrackAction)>, open: bool) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::builder()
        .title(glib::markup_escape_text(&t.name))
        .subtitle(glib::markup_escape_text(&describe(t)))
        .expanded(open)
        .build();
    let button = |icon: &str, tip: &str, on: bool| {
        let b = gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(tip)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .sensitive(on)
            .build();
        row.add_suffix(&b);
        b
    };
    let up = button("go-top-symbolic", "An die erste Stelle", i > 0);
    let del = button("user-trash-symbolic", "Spur entfernen", true);
    let move_track = redo.clone();
    up.connect_clicked(move |_| move_track(TrackAction::MoveToFront(i)));
    let remove_track = redo.clone();
    del.connect_clicked(move |_| remove_track(TrackAction::Remove(i)));

    let name = adw::EntryRow::builder().title("Name").text(&t.name).build();
    let source = combo(
        "Quelle",
        &SOURCES.map(|s| s.0),
        SOURCES.iter().position(|s| s.1 == t.source).unwrap(),
    );
    let apps = adw::EntryRow::builder()
        .title("Programme, mit Komma getrennt")
        .text(t.apps.join(", "))
        .visible(t.source == Source::App)
        .build();
    let pick = gtk::MenuButton::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Laufendes Programm wählen")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let pop = gtk::Popover::new();
    pick.set_popover(Some(&pop));
    apps.add_suffix(&pick);
    pop.connect_show(glib::clone!(
        #[weak]
        apps,
        move |pop| {
            let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
            pop.set_child(Some(&list));
            let pop = pop.clone();
            background(
                || gsr_list("--list-application-audio"),
                move |running| {
                    if running.is_empty() {
                        list.append(&gtk::Label::new(Some("Gerade spielt kein Programm Ton ab")));
                    }
                    for a in running {
                        let b = gtk::Button::builder().label(&a).css_classes(["flat"]).build();
                        b.connect_clicked(glib::clone!(
                            #[weak]
                            apps,
                            #[weak]
                            pop,
                            move |_| {
                                let text = apps.text();
                                let text = text.trim().trim_end_matches(',');
                                apps.set_text(&if text.is_empty() { a.clone() } else { format!("{text}, {a}") });
                                pop.popdown();
                            }
                        ));
                        list.append(&b);
                    }
                },
            );
        }
    ));
    row.add_row(&name);
    row.add_row(&source);
    row.add_row(&apps);

    let update = Rc::new(glib::clone!(
        #[strong]
        cfg,
        #[weak]
        row,
        #[weak]
        name,
        #[weak]
        source,
        #[weak]
        apps,
        move || {
            let mut c = cfg.borrow_mut();
            let Some(t) = c.tracks.get_mut(i) else { return };
            t.name = name.text().trim().to_string();
            t.source = SOURCES[source.selected() as usize].1;
            t.apps = if t.source == Source::App {
                apps.text()
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            } else {
                vec![]
            };
            apps.set_visible(t.source == Source::App);
            row.set_title(&glib::markup_escape_text(&t.name));
            row.set_subtitle(&glib::markup_escape_text(&describe(t)));
        }
    ));
    name.connect_changed(glib::clone!(
        #[strong]
        update,
        move |_| update()
    ));
    apps.connect_changed(glib::clone!(
        #[strong]
        update,
        move |_| update()
    ));
    source.connect_selected_notify(move |_| update());
    row
}

fn general_page(cfg: &Shared, lib: &Rc<Library>, dialog: &adw::PreferencesDialog) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Allgemein")
        .icon_name("emblem-system-symbolic")
        .build();
    let c = cfg.borrow().clone();

    let clip = adw::PreferencesGroup::builder().title("Clippen").build();
    if hindsight::portal::active() {
        let row = adw::ActionRow::builder()
            .title("Clip-Taste")
            .subtitle("Globales Tastenkürzel im Desktop einrichten")
            .activatable(true)
            .build();
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        row.connect_activated(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                let dialog = dialog.clone();
                background(
                    || ipc::send(&Request::ConfigureShortcut),
                    move |reply| {
                        let message = match reply {
                            Some(r) if r.ok => return,
                            Some(r) => r.message,
                            None => "Bitte zuerst den Puffer einschalten".into(),
                        };
                        dialog.add_toast(adw::Toast::new(&message));
                    },
                );
            }
        ));
        clip.add(&row);
    } else {
        clip.add(&key_row(cfg));
    }
    let k = cfg.clone();
    clip.add(&switch(
        "Meldung nach dem Speichern",
        "Mit Knopf zum direkten Zuschneiden",
        c.notify,
        move |v| k.borrow_mut().notify = v,
    ));
    let k = cfg.clone();
    clip.add(&switch("Mauszeiger aufnehmen", "", c.cursor, move |v| k.borrow_mut().cursor = v));

    let monitor = adw::ComboRow::builder().title("Monitor").build();
    clip.add(&monitor);
    background(
        || gsr_list("--list-monitors"),
        glib::clone!(
            #[strong]
            cfg,
            move |mut list: Vec<String>| {
                let current = cfg.borrow().monitor.clone();
                if !current.is_empty() && !list.contains(&current) {
                    list.push(current.clone());
                }
                list.insert(0, "Automatisch (der größte)".into());
                let names: Vec<&str> = list.iter().map(String::as_str).collect();
                monitor.set_model(Some(&gtk::StringList::new(&names)));
                monitor.set_selected(list.iter().skip(1).position(|m| *m == current).map_or(0, |p| p as u32 + 1));
                monitor.connect_selected_notify(move |r| {
                    let i = r.selected() as usize;
                    cfg.borrow_mut().monitor = if i == 0 {
                        String::new()
                    } else {
                        list.get(i).cloned().unwrap_or_default()
                    };
                });
            }
        ),
    );

    let system = adw::PreferencesGroup::builder().title("System").build();
    let folder = adw::ActionRow::builder()
        .title("Speicherordner")
        .subtitle(glib::markup_escape_text(&c.save_dir.to_string_lossy()))
        .activatable(true)
        .build();
    folder.add_suffix(&gtk::Image::from_icon_name("folder-symbolic"));
    folder.connect_activated(glib::clone!(
        #[strong]
        cfg,
        #[weak]
        lib,
        move |row| {
            let d = gtk::FileDialog::builder()
                .title("Speicherordner wählen")
                .initial_folder(&gio::File::for_path(&cfg.borrow().save_dir))
                .build();
            d.select_folder(
                Some(&lib.window),
                gio::Cancellable::NONE,
                glib::clone!(
                    #[strong]
                    cfg,
                    #[weak]
                    row,
                    move |r| {
                        if let Some(p) = r.ok().and_then(|f| f.path()) {
                            row.set_subtitle(&glib::markup_escape_text(&p.to_string_lossy()));
                            cfg.borrow_mut().save_dir = p;
                        }
                    }
                ),
            );
        }
    ));
    system.add(&folder);
    let auto = adw::SwitchRow::builder()
        .title("Beim Anmelden starten")
        .subtitle("Der Puffer läuft dann immer im Hintergrund")
        .active(service::autostart())
        .build();
    let undoing = Rc::new(Cell::new(false));
    auto.connect_active_notify(glib::clone!(
        #[weak]
        dialog,
        move |r| {
            if undoing.get() {
                return;
            }
            if let Err(e) = service::set_autostart(r.is_active()) {
                dialog.add_toast(adw::Toast::new(&glib::markup_escape_text(&format!("Autostart: {e}"))));
                // Erst nach dem laufenden Signal zurückstellen, sonst bleibt der Schalter halb umgelegt.
                glib::idle_add_local_once(glib::clone!(
                    #[strong]
                    undoing,
                    #[weak]
                    r,
                    move || {
                        undoing.set(true);
                        r.set_active(!r.is_active());
                        undoing.set(false);
                    }
                ));
            }
        }
    ));
    system.add(&auto);
    page.add(&clip);
    page.add(&system);
    page
}

fn key_row(cfg: &Shared) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title("Clip-Taste")
        .subtitle("Speichert den ganzen Puffer, auch im Vollbild")
        .build();
    let button = gtk::ToggleButton::builder()
        .label(&cfg.borrow().key)
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));
    button.connect_toggled(glib::clone!(
        #[strong]
        cfg,
        move |b| {
            let label = if b.is_active() {
                "Taste drücken …".to_string()
            } else {
                cfg.borrow().key.clone()
            };
            b.set_label(&label);
        }
    ));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[strong]
        cfg,
        #[weak]
        button,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |ctl, key, code, mods| {
            if !button.is_active() {
                return glib::Propagation::Proceed;
            }
            if key != gdk::Key::Escape {
                // Taste ohne Umschalt-Wirkung benennen: Hyprland erwartet "1", nicht "exclam".
                let plain = ctl
                    .widget()
                    .and_then(|w| w.display().map_keycode(code))
                    .and_then(|m| m.into_iter().find(|(k, _)| k.group() == 0 && k.level() == 0).map(|(_, v)| v));
                let Some(name) = plain.unwrap_or(key).name() else {
                    return glib::Propagation::Stop;
                };
                let modifier = ["Shift", "Control", "Alt", "Super", "Meta", "ISO_", "Hyper", "Caps"]
                    .iter()
                    .any(|m| name.starts_with(m));
                if modifier {
                    return glib::Propagation::Stop;
                }
                let mut parts = vec![];
                for (m, n) in [
                    (gdk::ModifierType::SUPER_MASK, "SUPER"),
                    (gdk::ModifierType::CONTROL_MASK, "CTRL"),
                    (gdk::ModifierType::ALT_MASK, "ALT"),
                    (gdk::ModifierType::SHIFT_MASK, "SHIFT"),
                ] {
                    if mods.contains(m) {
                        parts.push(n.to_string());
                    }
                }
                parts.push(name.to_string());
                cfg.borrow_mut().key = parts.join(" + ");
            }
            button.set_active(false);
            glib::Propagation::Stop
        }
    ));
    button.add_controller(keys);
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delete_buttons(widget: &gtk::Widget, buttons: &mut Vec<gtk::Button>) {
        if let Some(b) = widget.downcast_ref::<gtk::Button>() {
            if b.icon_name().as_deref() == Some("user-trash-symbolic") {
                buttons.push(b.clone());
            }
        }
        let mut child = widget.first_child();
        while let Some(w) = child {
            delete_buttons(&w, buttons);
            child = w.next_sibling();
        }
    }

    #[test]
    fn settings_widgets() {
        if adw::init().is_err() {
            eprintln!("Kein Display verfügbar, GTK-Test übersprungen");
            return;
        }
        // GTK muss alle Widget-Tests auf demselben Thread ausführen.
        switch_encoders();
        remove_audio_tracks();
    }

    fn switch_encoders() {
        fn combo_row(widget: &gtk::Widget, name: &str) -> Option<adw::ComboRow> {
            if let Some(row) = widget.downcast_ref::<adw::ComboRow>() {
                if row.title() == name && row.is_visible() {
                    return Some(row.clone());
                }
            }
            let mut child = widget.first_child();
            while let Some(w) = child {
                if let Some(row) = combo_row(&w, name) {
                    return Some(row);
                }
                child = w.next_sibling();
            }
            None
        }
        let cfg = Shared::default();
        cfg.borrow_mut().codec = "av1".into();
        let page = video_page(&cfg, true);
        let row = |name| combo_row(page.upcast_ref(), name).unwrap();
        row("Bitratensteuerung").set_selected(1);
        assert!(cfg.borrow().constant_quality);
        row("Encoder").set_selected(1);
        assert!(cfg.borrow().cpu_encoder);
        assert!(!row("Codec").is_sensitive());
        assert_eq!(row("Codec").selected(), 0);
        row("Encoder").set_selected(0);
        assert_eq!(row("Codec").selected(), 2);
        assert_eq!(cfg.borrow().codec, "av1");
        row("Bitratensteuerung").set_selected(0);
        assert!(!cfg.borrow().constant_quality);
    }

    fn remove_audio_tracks() {
        let cfg = Shared::default();
        let page = audio_page(&cfg);
        let mut remaining = cfg.borrow().tracks.len();
        while remaining > 0 {
            let mut buttons = vec![];
            delete_buttons(page.upcast_ref(), &mut buttons);
            assert_eq!(buttons.len(), remaining);
            buttons.last().unwrap().emit_clicked();
            buttons.last().unwrap().emit_clicked(); // Doppelklick vor dem Neuaufbau
            remaining -= 1;
            assert_eq!(cfg.borrow().tracks.len(), remaining);
            while glib::MainContext::default().iteration(false) {}
        }
        let mut buttons = vec![];
        delete_buttons(page.upcast_ref(), &mut buttons);
        assert!(buttons.is_empty());
    }
}
