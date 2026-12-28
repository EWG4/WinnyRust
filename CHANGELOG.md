# Changes

## 0.3.4

No more windows of Windows Explorer in between.

**Copying, moving and deleting**

- Progress and questions have our own look everywhere: in Files, on the desktop, and for files you drag and drop.
- If a name is there already, you see both files with size, date and which one is newer. Replace, keep both or skip, one by one or for all.
- A file that is replaced stays until the new one is complete, so stopping in the middle loses nothing.
- If something is in use or not allowed, it says so, and you can try again, go on as administrator, or skip it.
- Nothing is deleted for good without a question, also when it does not fit into the Recycle Bin.
- Questions about administrator rights, and the menu when you drag with the right button, still come from Windows.

**Other programs**

- "Show in folder" in browsers, download managers and other programs opens our Files with the file selected. Turn it off in Settings > WinnyRust > Files > Open folders with Files.

**Dragging**

- Drag a file out of a Files window that is behind another one, and it stays behind. So you can drop it right into the chat in front of it.

## 0.3.3

Lighter and faster, and it looks the same. Made with slower computers in mind.

**Drawing**

- Every window draws only what has changed. On a full desktop, moving the pointer over icons takes about 40 times less work than before.
- The way windows open costs a fraction of what it did.

**Start**

- At the sign-in, Windows keeps its own screen until the desktop and the taskbar are ready, so everything appears at once instead of piece by piece.
- The desktop and the taskbar start at the same time, and the wallpaper is read meanwhile.
- The icons of the desktop come from the last time, and are checked once the computer is calm.

**Programs**

- Task Manager needs about a third of the work to open, Files and Settings about two thirds.
- The programs themselves are a little smaller.

## 0.3.2

**One file to install**

- WinnyRust-Setup.exe is everything in one file, with a window of its own. Choose whether it starts with Windows, whether you want the solar system, and whether it starts right away.
- It takes the place of Windows Explorer at once, also the first time. Before, both could be there together.
- Reads its programs ahead while it starts, which helps where a virus scanner looks at each of them first.

**Files**

- WinRAR, 7-Zip, editors and other programs are in the menu of files, folders and the desktop. Also those that only use the new menu of Windows 11.
- Folders show their size. They are added up in the background, and everything else goes first.
- Rest the pointer on a file or folder to see its size, date, picture and more, without a click.
- Each of these can be turned off in Settings > WinnyRust > Files.

**Taskbar**

- A right click works along the whole edge, also between the islands of the floating taskbar.
- Alignment: Left works at once.
- Hide by itself reacts sooner and slides more smoothly.

**Everything else**

- Menus are gone the moment you click, such as Refresh on the desktop.
- Task Manager goes on measuring behind a game or minimized, less often and with a lower priority. The charts keep their time.
- The solar system can be turned off completely.
- Settings: a page each for Desktop, Files and Solar system, and the search knows the names Windows uses, such as auto-hide.

## 0.3.1

- Start with Windows: a switch at the top of Settings > WinnyRust. No more command in PowerShell.

## 0.3.0

**The solar system** (Win+Shift+E)

- A quiet page for when you leave the computer: all planets and 21 moons in 3D, real stars, the clock and the date. The planets, our Moon and the stars stand where they really are right now.
- Earth mode: fly along the blue line, over real mountains, seas that mirror the Sun, and cities at night, with the clock above it. Press E, or let the page open with it.
- Hills on the Earth, the Moon and Mars are lit as they were measured. Clouds throw shadows, storms move on Jupiter, moons darken what they pass, and northern lights hang over the poles.
- With your permission, the clouds are those of these days, from a NASA satellite.
- Click a planet and fly there. Turn it with the mouse, come closer with the wheel, and read what is known about it.
- The Earth has day and night as they are at this moment, with the lights of the cities and a dot where you are. A small one is above the clock.
- The International Space Station at its real place, with its height and what it flies over. It is NASA's own model with its real textures: the parts throw shadows on each other, and the wings turn to the Sun.
- Icons of the programs that have written, without names and texts.
- The weather, if you allow it. Until then nothing is asked from the Internet.
- Settings > WinnyRust: open by itself after some minutes, lock when leaving, your place.
- Drawn by the processor alone, without video memory. It slows down when nobody is there, and nothing is left of it when it is closed.

**Files**

- "The file is open in another program" now says in which one, and can close it and go on. Also in the menu of a file: Who has it open?

**Taskbar**

- The button for widgets is gone from the taskbar. Win+W still opens them, and Settings > Taskbar brings the button back.
- Who uses the network? The network card leads to Task Manager, with the largest users at the top.

**Movement**

- Windows that are minimized or restored now move as smoothly as the screen allows, 165 frames a second on a 165 Hz monitor. Before, large ones reached about 40.
- No more flicker when a window comes back from the taskbar.
- App folders open from a point at their icon instead of a box.
- The ZIP file contains the license.

## 0.2.0

**App folders on the desktop**

- Drop one icon onto another, wait a moment, and both are in a folder, as on a phone. One click opens it.
- Inside, icons can be put in order, started, or dragged out again. A click on the name changes it.
- No file is moved. Switch it off and every icon is back in its place.

**Spaces** (Win+Y, or the new button on the taskbar)

- Give a name to what is open and where. One click later opens all of it again, each window in its place.
- Programs that are open already are only moved.

**Shelf**

- Drag files to the side of the screen and leave them there while you look for the right folder. Then drag them out, one by one or all together.
- It appears only while you drag something, or while something lies on it.

**Windows move when they are minimized**

- They were just gone before. Now they flow into their button on the taskbar, and out of it again. App folders do the same.
- Three choices: Flow, Shrink (as in Windows) and Off.

**Easier to find**

- Settings has one page, WinnyRust, for everything it adds, each with a switch. It is also in the menus of the desktop and the taskbar.

## 0.1.8

**Games in full screen**

- The taskbar no longer flashes over the game when you leave it with Alt+Tab and come back. Games in exclusive full screen report a new screen each time, and the taskbar was built again on every report. Now it is built again only when the screen really changed.
- The taskbar goes away at once when you return to a game it already knows. In a game with another resolution it can stay for up to half a second, until the screen has switched.
- The Alt+Tab list moves back to the middle when the resolution changes while it is open.

## 0.1.7

**Rusty Player**, the new media player

- A new look: what plays is on the left with all controls, your music, videos and queue are on the right. A film goes on in small while you look for the next one, or fills the window.
- Much lighter. A 1440p film with 60 pictures a second takes about 80 MB of memory instead of 371 MB, and about a quarter of the processor time. A song takes about 20 MB.
- After 20 seconds of pause, the memory for the film is given back.
- Films recorded with a phone stand upright.
- A new name and a new icon.

**Lighter windows**

| Maximized on 1920 x 1080 | Before | Now |
|---|---|---|
| Files | 35 MB | 13 MB |
| Task Manager | 43 MB | 28 MB |
| Settings | 30 MB | 8 MB |

- Windows that rest or are minimized give memory back. They look exactly as before.
- Files forgets pictures you no longer look at, so that it stays small in folders full of photos.

## 0.1.6

- The icons on the desktop are there at once. On a desktop with 60 icons: 49 ms.
- Small and medium desktop icons are smaller.
- When the search has to read a drive again, everything else that needs the drive comes first.

## 0.1.5

- Phones and cameras appear in This PC and in the sidebar of Files.
- One click opens the places in the sidebar. Drives, phones and recent files need two.
- No more "Windows cannot find '100.00'" after signing in on some computers.

## 0.1.4

- Settings has a page for WinnyRust with "Check for updates".
- New versions are found sooner: shortly after the start, and every two hours.

## 0.1.3

- Drives and files open with a double click, and quick clicks no longer open what comes below the pointer.
- This PC shows all drives.
- Files appears at once, even if a drive is asleep.

## 0.1.2

- Search looks through the names of all files on all drives at once.
- Copying many small files is much faster.

## 0.1.1

- Dragging windows is smooth.
- Pointing at a preview in the taskbar shows the window at its real place.
- Updates install themselves at the next start.

## 0.1.0

- The first version: taskbar, Start and search, desktop, Files, Settings and Task Manager.
