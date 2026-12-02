//! La musique vit sur son propre fil, prioritaire, séparé du dessin et de la copie des fichiers.
//! Windows (MCI) a besoin que le fil qui a ouvert le morceau réponde vite à ses messages :
//! s'il est occupé à dessiner, le son peut saccader.
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;
use windows::core::HSTRING;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::Media::Multimedia::mciSendStringW;
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP};

pub enum Command { Play(PathBuf), Pause, Resume, Stop, Quit }

pub struct Audio {
    commands: Sender<Command>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

fn mci(command: &str) -> bool { unsafe { mciSendStringW(&HSTRING::from(command), None, None) == 0 } }

fn run(commands: Receiver<Command>, ready: Sender<u32>) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let mut msg = MSG::default();
        // Crée la file de messages avant d'annoncer que le fil est prêt.
        let _ = PeekMessageW(&mut msg, None, WM_APP, WM_APP, PM_NOREMOVE);
        let _ = ready.send(GetCurrentThreadId());
        // Le fil dort tant que Windows n'a rien à lui dire : aucun processeur gaspillé.
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
            while let Ok(command) = commands.try_recv() {
                match command {
                    Command::Play(path) => {
                        mci("close coco");
                        if mci(&format!("open \"{}\" type mpegvideo alias coco", path.display())) { mci("play coco repeat"); }
                    }
                    Command::Pause => { mci("pause coco"); }
                    Command::Resume => { mci("resume coco"); }
                    Command::Stop => { mci("close coco"); }
                    Command::Quit => { mci("close coco"); return; }
                }
            }
        }
        mci("close coco");
    }
}

impl Audio {
    pub fn new() -> Option<Audio> {
        let (commands, inbox) = channel();
        let (ready, started) = channel();
        let thread = std::thread::Builder::new().name("musique".into()).spawn(move || run(inbox, ready)).ok()?;
        Some(Audio { commands, thread_id: started.recv().ok()?, thread: Some(thread) })
    }

    pub fn send(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            // Réveille le fil de la musique.
            unsafe { let _ = PostThreadMessageW(self.thread_id, WM_APP, WPARAM(0), LPARAM(0)); }
        }
    }
}

impl Drop for Audio {
    // On attend la fermeture du morceau avant d'effacer le fichier temporaire.
    fn drop(&mut self) {
        self.send(Command::Quit);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}
