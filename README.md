<div align="center">
  <img src="docs/logo.png" alt="ZyManager Logo" width="128" height="128">
  <h1>ZyManager</h1>
  <p><b>Task manager and storage cleaner for developers on macOS.</b></p>
  <p>A <a href="https://conaksoft.com">Conaksoft</a> product</p>
</div>

---

## Overview

**ZyManager** is a native macOS app by [Conaksoft](https://conaksoft.com) that gives the Mac a task manager like the one on Windows, and adds what developers miss most: a cleaner that knows which folders can be safely deleted and recreated.

- **Task manager:** see what uses the CPU, memory, disk, network and GPU, end what misbehaves, and decide what starts with the Mac.
- **Storage:** Xcode DerivedData, simulator caches, Gradle, Android SDK versions, npm, Flutter/Dart, pip, Composer, Homebrew and more, with the space each one takes. It cleans only after you confirm.

It is written in Rust on top of AppKit: an app of less than 5 MB that uses about 3% of one CPU core and 50 to 70 MB of memory while it's open (measured on an M2), and next to no CPU while its window is closed.

**Who is it for?** Anyone who misses Task Manager on a Mac, and developers who work with several stacks (Flutter, TypeScript, Python, PHP, iOS, Android) on a Mac with a small SSD or 8 GB of RAM.

<p align="center">
  <img src="docs/overview.webp" alt="The Overview page: free disk space, how much can be cleaned safely, live CPU, memory, disk, Wi-Fi and GPU graphs, and which tools take the most space" width="860">
</p>

## Key Features

### Task manager

<p align="center">
  <img src="docs/processes.webp" alt="The Processes page: apps and background processes with their CPU, memory, disk, network, GPU and power usage" width="860">
</p>

- **Processes:** Apps, background processes and macOS's own, grouped the way you know them (all Chrome helpers under Chrome), with CPU, memory, disk, network, GPU and power usage in a heat map. End a task or a whole process tree, suspend and resume it, turn on efficiency mode, set its priority, or create a report of what it's doing.
- **Performance:** Live graphs for CPU (overall or per core, with clock speed and power), memory, every disk, Wi-Fi, Ethernet and GPU.
- **Memory and swap advice:** Memory pressure, compressed memory and swap, and which apps would free the most if closed. It never pretends to "free RAM".
- **App history:** CPU and GPU time, disk and network use per app, added up while ZyManager is open.
- **Startup apps:** Login items and background programs, who made them and how much they weigh, with a switch to turn them off.
- **Users, Details, Services:** Processes per user; every process with PID, threads, architecture, parent and command line; and launchd services such as a Homebrew database, which you can start, stop and restart.
- **Menu bar:** Swap, CPU or network speed always visible, with a summary and the busiest apps one click away.
- **As you like it:** Update speed, always on top, which page opens first, start at login, light and dark mode.

<p align="center">
  <img src="docs/performance.webp" alt="The Performance page: a live CPU graph next to memory, disks, Wi-Fi and GPU" width="860">
</p>

### Storage

- **Developer caches:** Scans the known cache folders of Xcode, Android/Gradle, Flutter/Dart, Node.js (npm, Yarn, pnpm, Bun), Python (pip, uv, Poetry), PHP (Composer), Homebrew, CocoaPods, VS Code, Cursor and Chrome. Each item is labelled *Regenerable* or *Caution*. Caches you moved to an external disk are found through their links, and the overview counts only what frees space on the Mac's own disk.
- **Project dependencies:** Finds `node_modules`, `.dart_tool`, Flutter `build`, `.next`, Gradle `.gradle`, `Pods`, Composer `vendor`, Rust `target`, Swift `.build`, Unity `Library` and Python virtual environments in your project folders, shows when you last touched each project and the command that restores it.
- **App uninstaller:** Lists third-party apps with size, version and last-used date, highlights apps you haven't opened for 90+ days, and finds the files each app leaves in `~/Library` (support files, caches, containers, preferences, saved state). Files that another installed app uses too are left out, and those that match only by name are yours to select. The app goes to the Trash like in Finder.
- **Safe by default:** Nothing is deleted without a confirmation screen that lists every folder and the space it frees. A project you've worked on since the scan is left alone, even if you selected it as old. You can move items to the Trash instead of deleting them.

<p align="center">
  <img src="docs/caches.webp" alt="The Caches page: Gradle, Android and Xcode caches with their size, what they are and whether they can be recreated" width="860">
</p>

### Everywhere

- **English and Turkish:** Follows your Mac's language by default; switch between Automatic, Türkçe and English in Settings (⌘,).
- **Keyboard shortcuts:** ⌘1 to ⌘9 switch pages, ⌘F searches, ⌘R refreshes, ⌘N runs a new task, ⌘⌫ ends the selected one.

## Requirements

- macOS 14 Sonoma or later (Apple Silicon or Intel)

## Installation

1. Download `ZyManager-<version>.zip` from the [latest release](https://github.com/conaksoft/zymanager/releases/latest) and unzip it.
2. Move `ZyManager.app` to your Applications folder and open it.

The download is a universal app for Apple Silicon and Intel Macs, signed with Conaksoft's Developer ID and notarized by Apple, so it opens without Gatekeeper warnings. Each release lists the SHA-256 checksum of the zip. You can also build ZyManager from source as described below.

## One Permission, Once

macOS guards Desktop, Documents, external disks and other apps' data separately, and asks about some of them again each time an app starts. ZyManager asks for a single permission instead: **Full Disk Access**. On first launch it shows where to switch it on (System Settings → Privacy & Security → Full Disk Access), notices when you did, and offers to restart. After that there are no more questions.

You can also continue without it. The task manager and the cache cleaner work fully; only projects on Desktop, in Documents and on external disks stay unscanned, and ZyManager keeps out of those places so that macOS has nothing to ask.

## Building from Source

You need [Rust](https://rustup.rs) 1.88 or later and Apple's command line tools (`xcode-select --install`).

```bash
git clone https://github.com/conaksoft/zymanager.git
cd zymanager
./build-app.sh
open build/ZyManager.app
```

`./build-app.sh --dev` compiles faster while you work on the code, and `cargo test` runs the tests.

macOS ties permissions to an app's signature. Set `SIGN_ID` to one of your own code signing identities to keep Full Disk Access between builds; without one the build is signed ad hoc and macOS asks again after each build.

`./build-app.sh --release` builds a universal app, signs it with the Developer ID certificate, notarizes and staples it, and packs it as `build/ZyManager-<version>.zip` with a `.sha256` file next to it. It needs the certificate in your keychain and a notarytool profile named `zymanager-notary`.

The interface is AppKit through [objc2](https://github.com/madsmtm/objc2), without a web view or a UI framework. `src/core` holds the storage side, `src/monitor` the measuring and `src/ui` the screens. `./make-icon.sh <1024px.png>` regenerates the app icon.

## Security & Privacy

- ZyManager works entirely on your Mac. It does **not** collect telemetry, analytics or usage data, and does not send anything to Conaksoft.
- It removes only the folders shown on screen, inside your home folder, your project folders and `/Applications`.
- Process figures come from macOS itself. ZyManager installs no helper with administrator rights; macOS asks for your password when you end or change something that belongs to the system or another user.
- It is not sandboxed, because the folders it manages (`~/.gradle`, `~/Library/Caches`, `~/Library/Developer` and so on) are outside an App Store sandbox.

## Disclaimer

> **Please read carefully before using ZyManager.**

1. **Provided "as is".** ZyManager is provided "AS IS" and "AS AVAILABLE", without warranty of any kind, express or implied. This includes, without limitation, warranties of merchantability, fitness for a particular purpose, accuracy and non-infringement.
2. **Limitation of liability.** To the maximum extent permitted by applicable law, Conaksoft and its contributors are not liable for any direct, indirect, incidental, special, consequential or exemplary damages. This includes loss or corruption of data, loss of profits or service interruption, arising from the use of or inability to use ZyManager, even if advised of the possibility of such damages.
3. **Deletion is your decision.** ZyManager deletes or moves to the Trash only what you select and confirm. Items marked *Caution* (for example Android emulators, system images and Xcode archives) are not recreated automatically. App support files can contain settings, profiles and sessions that are lost if you reinstall the app later. **Review the confirmation screen and keep backups** of anything important.
4. **Ending a process can lose work.** Unsaved changes in an app you end are gone, and ending or stopping parts of macOS can log you out or make it unstable. ZyManager asks before it ends system processes.
5. **Regenerable does not mean free.** Deleted caches and dependencies are downloaded or rebuilt the next time a tool needs them, which takes time and network traffic.
6. **Trademarks.** Apple, macOS, Windows, Xcode, Android, Gradle, Flutter, npm, Visual Studio Code, Chrome and other names are trademarks of their respective owners. ZyManager is not affiliated with, endorsed by or sponsored by any of them.

By installing or using ZyManager you agree to these terms.

## License

ZyManager is **source available** under the [PolyForm Noncommercial License 1.0.0](LICENSE).

- **Free** for personal use, study, research, hobby projects and non-profit organizations.
- **Commercial use requires a license.** This includes using ZyManager at work or inside a company, selling it, or building a product or service on it. Write to [contact@conaksoft.com](mailto:contact@conaksoft.com) for a commercial license.
- The ZyManager name and logo are not covered by the license and may not be used for other products.

## Türkçe Özet

**ZyManager**, [Conaksoft](https://conaksoft.com) tarafından geliştirilen, Windows'taki Görev Yöneticisi'nin benzerini Mac'e getiren ve yazılımcılar için depolama temizliği ekleyen bir macOS uygulamasıdır. Rust ile yazılmıştır.

- **Görev Yöneticisi:** İşlemler (CPU, bellek, disk, ağ, GPU ve güç kullanımı), canlı performans grafikleri, uygulama geçmişi, başlangıç uygulamaları, kullanıcılar, ayrıntılar ve hizmetler. Görevi ya da işlem ağacını sonlandırabilir, askıya alabilir, önceliğini değiştirebilirsiniz.
- **Depolama:** Xcode, Android/Gradle, Flutter, Node.js, Python, PHP ve Homebrew önbelleklerini, projelerdeki `node_modules`, `.dart_tool` ve `build` gibi klasörleri bulur; neyin güvenle silinebileceğini gösterir ve yalnızca onayınızla temizler. Uygulamaları `~/Library` altındaki kalıntı dosyalarıyla birlikte kaldırabilir.
- **Tek izin:** Klasör klasör sormak yerine bir kez Tam Disk Erişimi ister (Sistem Ayarları → Gizlilik ve Güvenlik → Tam Disk Erişimi). İzin vermeden de kullanılabilir; o zaman yalnızca Masaüstü, Belgeler ve harici disklerdeki projeler taranmaz.

Türkçe ve İngilizce desteklenir; dil Ayarlar'dan değiştirilebilir. Uygulama hiçbir kullanım verisi toplamaz.

**Sorumluluk reddi:** ZyManager "olduğu gibi" sunulur ve hiçbir garanti verilmez. Yürürlükteki mevzuatın izin verdiği en geniş ölçüde Conaksoft, uygulamanın kullanımından doğan veri kaybı ve hizmet kesintisi dahil hiçbir doğrudan veya dolaylı zarardan sorumlu değildir. Uygulama yalnızca sizin seçip onayladığınız öğeleri siler; "Dikkat" işaretli öğeler kendiliğinden geri gelmez. Sonlandırılan uygulamalardaki kaydedilmemiş değişiklikler kaybolur; sistem işlemlerini sonlandırmak oturumunuzu kapatabilir. Önemli verilerinizin her zaman yedeğini alın. Uygulamayı kurarak veya kullanarak bu koşulları kabul etmiş sayılırsınız.

**Lisans:** ZyManager'ın kaynak kodu [PolyForm Noncommercial 1.0.0](LICENSE) lisansıyla açıktır. Kişisel, eğitim, araştırma ve kâr amacı gütmeyen kullanım ücretsizdir. İş yerinde kullanım, satış veya ticari bir ürüne dahil etme gibi ticari kullanımlar için [contact@conaksoft.com](mailto:contact@conaksoft.com) adresinden lisans alınması gerekir.

---
<div align="center">
  <p>ZyManager is a product of <a href="https://conaksoft.com">Conaksoft</a>.<br>Copyright © 2026 Conak Soft LLC · <a href="LICENSE">PolyForm Noncommercial 1.0.0</a></p>
</div>
